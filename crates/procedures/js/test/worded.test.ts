import assert from "node:assert/strict";
import { test } from "node:test";

// @ts-expect-error JavaScript, without types.
const { worded }: { worded(said: unknown[]): string } = await import("../node/worded.mjs");

test("text stands as it is, and values beside it", () => {
  assert.equal(worded(["paid", 5, true, undefined, null, 7n]), "paid 5 true undefined null 7");
  assert.equal(worded([]), "");
  assert.equal(worded([Symbol("s"), function pay() {}]), "Symbol(s) [function pay]");
});

test("an object is worded as JSON, to be searched by what it holds", () => {
  assert.equal(worded([{ user: { id: 5 }, at: new Date(0) }]), '{"user":{"id":5},"at":"1970-01-01T00:00:00.000Z"}');
  assert.equal(worded(["cart", [1, "two"]]), 'cart [1,"two"]');
  const odd = { big: 1n, not: Number.NaN, seen: new Set([1]), by: new Map([["a", { b: 2n }]]), bytes: new Uint8Array([1, 2]) };
  assert.equal(worded([odd]), '{"big":"1","not":"NaN","seen":[1],"by":[["a",{"b":"2"}]],"bytes":[1,2]}');
});

test("what holds itself ends, and what stands twice stands twice", () => {
  const own: Record<string, unknown> = { of: "a" };
  own["self"] = own;
  own["deep"] = { list: [own] };
  assert.equal(worded([own]), '{"of":"a","self":"[circular]","deep":{"list":["[circular]"]}}');
  const shared = { x: 1 };
  assert.equal(worded([{ one: shared, two: shared }]), '{"one":{"x":1},"two":{"x":1}}');
  const loop = new Map<string, unknown>();
  loop.set("me", loop);
  assert.equal(worded([loop]), '[["me","[circular]"]]');
});

test("an error says what happened, where, and why", () => {
  const cause = new Error("no stock");
  const error = new Error("not sold", { cause });
  assert.equal(worded(["oh", error]), `oh ${error.stack}\ncaused by: ${cause.stack}`);
  assert.equal(worded([{ error: cause }]), JSON.stringify({ error: cause.stack }));
  const broken = {
    get x(): never {
      throw new TypeError("no x");
    },
  };
  assert.equal(worded([broken]), "[an object that cannot be shown: TypeError: no x]");
});

test("a format takes what follows it", () => {
  assert.equal(worded(["%s has %d of %i at %f%%", "ann", "5", "7.9", "1.5"]), "ann has 5 of 7 at 1.5%");
  assert.equal(worded(["%c%o left", "color: red", { a: 1 }, "over"]), '{"a":1} left over');
  assert.equal(worded(["%s and %s", "one"]), "one and %s");
  assert.equal(worded(["100%"]), "100%");
});
