import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import { Search, SearchError, filter, narrowKey } from "../src/index.ts";
import { Server } from "./server.ts";

type Good = { id: number; name: string; price: number; shop: string };

let server: Server;
let search: Search;

before(async () => {
  server = await Server.start();
  search = new Search(`${server.url}/`, { key: server.key });
});

after(() => server[Symbol.asyncDispose]());

test("documents are put, read, searched for and removed", async () => {
  const goods = search.index<Good>("goods");
  const shirt = { id: 1, name: "linen shirt", price: 9800, shop: "it's" };
  const coat = { id: 2, name: "wool coat", price: 30000, shop: "b" };
  assert.equal(await goods.put([shirt, coat]), "searchable");
  assert.deepEqual(await goods.get(1), shirt);
  assert.equal(await goods.get(3), undefined);
  assert.deepEqual(await search.indexes(), ["goods"]);

  const condition = filter`shop IN ${["it's", "c"]} AND price < ${10000}`;
  const asked = { filter: condition, facets: ["price"], highlight: ["*"] };
  const { hits, total, facets } = await goods.search({ q: "shirt", ...asked });
  assert.equal(total, 1);
  assert.deepEqual(hits[0]?.document, shirt);
  assert.equal(hits[0]?.highlight?.["name"], "linen <mark>shirt</mark>");
  const price = { values: [{ value: 9800, count: 1 }], distinct: 1, min: 9800, max: 9800 };
  assert.deepEqual(facets, { price });
  const sorted = await goods.search({ sort: ["price:desc"] });
  assert.deepEqual(sorted.hits.map(({ id }) => id), ["2", "1"]);

  const both = await search.search([{ index: "goods", q: "coat" }, { index: "goods", limit: 0 }]);
  assert.deepEqual(both.map(({ hits: { length } }) => length), [1, 0]);

  assert.equal(await goods.delete([1]), "searchable");
  assert.equal((await goods.search()).total, 1);
  assert.equal(await goods.drop(), "searchable");
  assert.deepEqual(await search.indexes(), []);
});

test("what cannot be done is told", async () => {
  const none = search.index("none");
  const isMissing = (error: unknown): boolean =>
    error instanceof SearchError && error.status === 404 && error.message.includes("none");
  await assert.rejects(none.search(), isMissing);
  const barred = new Search(server.url).index("none");
  const isBarred = (error: unknown): boolean => error instanceof SearchError && error.status === 401;
  for (const ask of [() => barred.get(1), () => barred.put([]), () => barred.search()]) {
    await assert.rejects(ask, isBarred);
  }
  const lost = new Search(server.url, { fetch: async () => new Response("no", { status: 502 }) });
  await assert.rejects(lost.indexes(), { status: 502, message: "the server answered 502" });
});

test("keys are made, narrowed and ended", async () => {
  const orders = search.index("orders");
  await orders.put([
    { id: 1, of: "a", to: "x" },
    { id: 2, of: "a", to: "y" },
    { id: 3, of: "b", to: "x" },
  ]);
  const made = await search.keys.make({ name: "page", rights: ["search"], indexes: ["orders"] });
  const listed = await search.keys.list();
  const { key, ...terms } = made;
  assert.deepEqual(listed, [terms]);

  const once = await narrowKey(key, { filter: filter`of = ${"a"}` });
  const twice = await narrowKey(once, { filter: "\"to\" = 'x'", expires: 4e9 });
  const totals = [key, once, twice].map(async (shown) => {
    const found = await new Search(server.url, { key: shown }).index("orders").search();
    return found.total;
  });
  assert.deepEqual(await Promise.all(totals), [3, 2, 1]);

  await search.keys.delete(made.id);
  await assert.rejects(new Search(server.url, { key: twice }).index("orders").search());
  await assert.rejects(narrowKey("none", {}), TypeError);
});

test("a filter's values stay values", () => {
  assert.equal(filter`a = ${"x' OR b = 'y"}`, "a = 'x'' OR b = ''y'");
  assert.equal(filter`a = ${1.5} OR a IN ${[true, null]}`, "a = 1.5 OR a IN (true, null)");
  assert.throws(() => filter`a = ${Number.NaN}`, TypeError);
});
