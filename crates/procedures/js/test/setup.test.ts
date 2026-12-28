// The setup of an app, as the database asks for it.

import assert from "node:assert/strict";
import { test } from "node:test";

import { Card } from "../src/cards.ts";
import { define } from "../src/migrations.ts";
import { procedures } from "../src/procedures.ts";

const utf8 = new TextEncoder();

type Config = { currency: string } | undefined;

test("the database calls the setup with the config, and hears that there is one", () => {
  const told: Config[] = [];
  const table = { stock: () => "3" };
  const cards = [Card.query("stock", "Says the stock.")];
  const { call, catalog } = procedures(table, cards);
  assert.deepEqual(catalog().map(({ name }) => name), ["stock"]);
  const setUp = (config: string) => call("oleaph:setup", [], [utf8.encode(config)]);
  const failing = (why: string) => (thrown: unknown) => {
    assert.match(new TextDecoder().decode(thrown as Uint8Array), new RegExp(why));
    return true;
  };
  assert.throws(() => setUp(""), failing("no such procedure"));

  define<Config>({
    setup(config) {
      told.push(config);
      if (config?.currency === "none") throw new Error("no currency");
      if (config?.currency === "later") return Promise.resolve() as unknown as void;
    },
  }, { writing: assert.fail, put: assert.fail });
  assert.deepEqual(catalog().map(({ name, access }) => [name, access]), [["stock", "query"], ["oleaph:setup", "update"]]);
  assert.deepEqual(setUp('{"currency":"JPY"}'), utf8.encode(""));
  assert.deepEqual(setUp(""), utf8.encode(""));
  assert.deepEqual(told, [{ currency: "JPY" }, undefined]);
  assert.throws(() => setUp('{"currency":"none"}'), failing("no currency"));
  assert.throws(() => setUp('{"currency":"later"}'), failing("async"));
  assert.throws(() => setUp("{"), failing("JSON"));
  assert.deepEqual(call("stock", [], []), utf8.encode("3"));
});
