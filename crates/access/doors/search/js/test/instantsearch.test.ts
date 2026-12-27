import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { setTimeout } from "node:timers/promises";

import {
  connectHits,
  connectMenu,
  connectPagination,
  connectRange,
  connectRefinementList,
  connectSearchBox,
  connectSortBy,
  connectStats,
  connectToggleRefinement,
  getHighlightedParts,
} from "instantsearch-core";
import { InstantSearch } from "instantsearch-core/internal";

import { Search } from "../src/index.ts";
import { instantSearchClient } from "../src/instantsearch.ts";
import { Server } from "./server.ts";

let server: Server;

const GOODS = [
  { id: 1, name: "linen <b>shirt</b>", brand: "foo", size: { eu: 38 }, price: 98, sale: true },
  { id: 2, name: "cotton shirt", brand: "foo", size: { eu: 40 }, price: 60, sale: false },
  { id: 3, name: "silk shirt", brand: "-bar", size: { eu: 40 }, price: 300, sale: false },
  { id: 4, name: "wool coat", brand: "It's \"baz\"", size: { eu: 40 }, price: 500, sale: true },
];

before(async () => {
  server = await Server.start();
  await new Search(server.url, { key: server.key }).index("goods").put(GOODS);
});

after(() => server[Symbol.asyncDispose]());

/** Every widget as it was last drawn, and how to wait for the next answer. */
function shop() {
  const searchClient = instantSearchClient(server.url, { key: server.key });
  const search = new InstantSearch({ indexName: "goods", searchClient });
  // biome-ignore lint/suspicious/noExplicitAny: a widget's own options
  const drawn: Record<string, any> = {};
  const draw = (name: string) => (options: object) => {
    drawn[name] = options;
  };
  const sizes = { attribute: "size.eu" };
  const orders = ["goods", "goods:price:asc", "goods:price:desc"];
  search.addWidgets([
    connectSearchBox(draw("box"))({}),
    connectHits(draw("hits"))({}),
    connectRefinementList(draw("brands"))({ attribute: "brand" }),
    connectMenu(draw("sizes"))(sizes),
    connectRange(draw("price"))({ attribute: "price" }),
    connectToggleRefinement(draw("sale"))({ attribute: "sale" }),
    connectSortBy(draw("order"))({ items: orders.map((value) => ({ value, label: value })) }),
    connectPagination(draw("pages"))({}),
    connectStats(draw("stats"))({}),
  ]);
  const answered = (act: () => void) =>
    new Promise<void>((resolve, reject) => {
      search.once("error", reject);
      search.on("render", function drawnOnce() {
        // They are drawn before there is an answer, too.
        if (drawn["hits"].results !== undefined && search.status === "idle") {
          search.removeListener("error", reject);
          search.removeListener("render", drawnOnce);
          resolve();
        }
      });
      act();
    });
  const ids = () => drawn["hits"].items.map(({ objectID }: { objectID: string }) => objectID);
  const counts = (name: string) =>
    drawn[name].items.map(({ label, count }: { label: string; count: number }) => [label, count]);
  return { search, drawn, answered, ids, counts };
}

test("InstantSearch's widgets work", async () => {
  const { search, drawn, answered, ids, counts } = shop();
  await answered(() => search.start());
  assert.deepEqual(ids(), ["1", "2", "3", "4"]);
  const brands = [
    ["foo", 2],
    ["-bar", 1],
    ['It\'s "baz"', 1],
  ];
  assert.deepEqual(counts("brands"), brands);
  assert.deepEqual(counts("sizes"), [["38", 1], ["40", 3]]);
  assert.deepEqual(drawn["price"].range, { min: 60, max: 500 });
  assert.equal(drawn["stats"].nbHits, 4);

  await answered(() => drawn["box"].refine("shirt"));
  assert.equal(drawn["stats"].nbHits, 3);
  const linen = drawn["hits"].items.find((hit: { id: number }) => hit.id === 1);
  const parts = [
    { value: "linen <b>", isHighlighted: false },
    { value: "shirt", isHighlighted: true },
    { value: "</b>", isHighlighted: false },
  ];
  assert.deepEqual(getHighlightedParts(linen._highlightResult.name.value), parts);
  assert.deepEqual(linen._highlightResult.name.matchedWords, ["shirt"]);

  // The other brands stay to be chosen beside the one that is.
  const { value } = drawn["brands"].items.find(({ label }: { label: string }) => label === "-bar");
  await answered(() => drawn["brands"].refine(value));
  assert.deepEqual(ids(), ["3"]);
  assert.deepEqual(counts("brands"), [["-bar", 1], ["foo", 2]]);
  await answered(() => drawn["brands"].refine("foo"));
  await answered(() => drawn["order"].refine("goods:price:asc"));
  assert.deepEqual(ids(), ["2", "1", "3"]);
  await answered(() => drawn["price"].refine({ max: 100 }));
  assert.deepEqual(ids(), ["2", "1"]);
  await answered(() => drawn["sizes"].refine("40"));
  assert.deepEqual(ids(), ["2"]);
  await answered(() => drawn["sizes"].refine("40"));
  await answered(() => drawn["sale"].refine({ isRefined: false }));
  assert.deepEqual(ids(), ["1"]);

  // This draws the one widget alone.
  drawn["brands"].searchForItems("FO");
  while (!drawn["brands"].isFromSearch) {
    await setTimeout(5);
  }
  assert.deepEqual(counts("brands"), [["foo", 1]]);
  search.dispose();
});

test("pages end where the server does", async () => {
  const { search } = instantSearchClient(server.url, { key: server.key });
  const ask = async (params: object) => {
    const { results } = await search([{ indexName: "goods", params }]);
    return results[0];
  };
  const second = await ask({ hitsPerPage: 3, page: 1 });
  assert.deepEqual([second.hits.length, second.nbPages, second.page], [1, 2, 1]);
  assert.equal((await ask({ hitsPerPage: 0 })).nbPages, 0);
  assert.equal(second.hits[0].size.eu, 40);
});

test("Algolia's filters are read", async () => {
  const { search } = instantSearchClient(server.url, { key: server.key });
  const found = async (params: object) => {
    const { results } = await search([{ indexName: "goods", params }]);
    return results[0].hits.map(({ objectID }: { objectID: string }) => objectID).join("");
  };
  const cases: [object, string][] = [
    [{ facetFilters: "brand:foo" }, "12"],
    [{ facetFilters: ["brand:-foo"] }, "34"],
    [{ facetFilters: ["brand:\\-bar"] }, "3"],
    [{ facetFilters: [["brand:foo", "brand:It's \"baz\""], "size.eu:40"] }, "24"],
    [{ facetFilters: [[]] }, "1234"],
    [{ facetFilters: ["sale:true"], filters: "price < 90 OR price > 100" }, "4"],
    [{ numericFilters: ["price>=60", "price != 98"] }, "234"],
    [{ numericFilters: ["price:60 TO 98"] }, "12"],
    [{ numericFilters: [["price=60", "price=500"]] }, "24"],
  ];
  for (const [params, expected] of cases) {
    assert.equal(await found(params), expected, JSON.stringify(params));
  }
  for (const params of [
    { facetFilters: ["brand"] },
    { numericFilters: ["price"] },
    { numericFilters: ["price<a"] },
    { facets: ["*"] },
    { tagFilters: "a" },
  ]) {
    await assert.rejects(found(params), TypeError);
  }
});

test("excerpts are as long as asked, and marked as asked", async () => {
  const { search } = instantSearchClient(server.url, { key: server.key });
  const params = {
    query: "linen",
    attributesToSnippet: ["name:1"],
    attributesToHighlight: [],
    highlightPreTag: "[",
    highlightPostTag: "]",
  };
  const { results } = await search([{ indexName: "goods", params }]);
  const [{ _snippetResult, _highlightResult }] = results[0].hits;
  assert.deepEqual(Object.keys(_highlightResult), []);
  assert.match(_snippetResult.name.value, /^\[linen\]….?$|^\[linen\] ?…$/);
});
