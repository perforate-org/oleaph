import assert from "node:assert/strict";
import { test } from "node:test";

// @ts-expect-error: a module that apps are given in place of Node's, without types.
import * as own from "../node/crypto.mjs";

const randomInt = own.randomInt as (...given: unknown[]) => number;

test("randomInt draws each number of its range, and none beside", () => {
  const drawn = new Set(Array.from({ length: 1000 }, () => randomInt(-2, 3)));
  assert.deepEqual([...drawn].sort((a, b) => a - b), [-2, -1, 0, 1, 2]);
  assert.equal(randomInt(1), 0);
  assert.ok(randomInt(2 ** 48 - 1) >= 0);
});

test("randomInt gives its number to a callback", async () => {
  const drawn = await new Promise((done) => randomInt(7, 8, (_: null, value: number) => done(value)));
  assert.equal(drawn, 7);
});

test("randomInt refuses what Node refuses", () => {
  for (const given of [[0], [2, 1], [0, 2 ** 48]]) {
    assert.throws(() => randomInt(...given), { name: "RangeError", code: "ERR_OUT_OF_RANGE" });
  }
  for (const given of [[1.5], ["3"], [undefined, 3]]) {
    assert.throws(() => randomInt(...given), { name: "TypeError", code: "ERR_INVALID_ARG_TYPE" });
  }
});
