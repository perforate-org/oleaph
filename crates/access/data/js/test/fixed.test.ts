// The bytes of fixed-width values, against those
// `crates/disk/graph/tests/layout.json` gives: `oleaph-graph` reads the same
// file, so JS and Rust lay them out alike.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { fixed, NodeId, type Fixed } from "../src/index.ts";

const file = new URL("../../../../disk/graph/tests/layout.json", import.meta.url);
const layout = JSON.parse(readFileSync(file, "utf8")) as {
  values: { type: string; value: string; edge: string; node: string }[];
};

const hex = (bytes: Uint8Array) => Buffer.from(bytes).toString("hex");
const unhex = (text: string) => new Uint8Array(Buffer.from(text, "hex"));

const { u8, u16, u32, u64, u128, i8, i16, i32, i64, i128, f32, f64, bool } = fixed;
const types: Record<string, [Fixed<unknown>, (said: string) => unknown]> = {
  ...Object.fromEntries(
    Object.entries({ u8, u16, u32, i8, i16, i32, f32, f64 }).map(([name, type]) => [
      name,
      [type, Number],
    ]),
  ),
  ...Object.fromEntries(
    Object.entries({ u64, u128, i64, i128 }).map(([name, type]) => [name, [type, BigInt]]),
  ),
  bool: [bool, (said) => said === "true"],
  raw3: [fixed.bytes(3), unhex],
};

test("values lie as the layout says, and read back", () => {
  for (const each of layout.values) {
    const [type, read] = types[each.type] ?? assert.fail(`no type ${each.type}`);
    const value = read(each.value);
    assert.equal(hex(type.toBytes(value)), each.edge, JSON.stringify(each));
    assert.equal(hex(type.toSortable(value)), each.node, JSON.stringify(each));
    assert.deepEqual(type.fromBytes(unhex(each.edge)), value);
    assert.deepEqual(type.fromSortable(unhex(each.node)), value);
  }
});

test("floats sort at a node as numbers do", () => {
  const ascending = [-Infinity, -2.5, -1e-9, -0, 0, 1e-9, 2.5, Infinity];
  for (const type of [f32, f64]) {
    const laid = ascending.map((value) => hex(type.toSortable(value)));
    assert.deepEqual(laid.toSorted(), laid);
  }
});

test("what does not fit is refused", () => {
  assert.throws(() => u8.toBytes(256), RangeError);
  assert.throws(() => i8.toSortable(-129), RangeError);
  assert.throws(() => u32.toBytes(1.5), RangeError);
  assert.throws(() => fixed.bytes(2).toBytes(Uint8Array.of(1)), RangeError);
  assert.throws(() => bool.fromBytes(Uint8Array.of(2)));
});

test("a node is its partition and its number", () => {
  const node = NodeId.at(7, 42);
  assert.deepEqual([NodeId.partition(node), NodeId.index(node)], [7, 42]);
  const last = NodeId.at(2 ** 16 - 1, 2 ** 32 - 1);
  assert.ok(Number.isSafeInteger(last) && last > node);
  assert.deepEqual([NodeId.partition(last), NodeId.index(last)], [2 ** 16 - 1, 2 ** 32 - 1]);
  assert.throws(() => NodeId.at(2 ** 16, 0), RangeError);
  assert.throws(() => NodeId.at(0, -1), RangeError);
});
