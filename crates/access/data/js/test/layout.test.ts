// The layout of keys and values, against the bytes
// `crates/access/data/tests/layout.json` gives: `oleaph-data` reads the
// same file, so JS and Rust lay out keys and values alike.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { Writer } from "../src/frame.ts";
import type { KeyLayout, PartLayout } from "../src/key.ts";
import { type Bounds, type DataType, DecodeError, defineMap, mark, split, t, type TypedMap, wholeMap } from "../src/index.ts";
import { locate } from "../src/wire.ts";

type Kind = string | string[];
type Said = string | boolean | Said[];
type Entry = { kind: Kind; value: Said; hex: string };

const layout = JSON.parse(
  readFileSync(new URL("../../tests/layout.json", import.meta.url), "utf8"),
) as {
  keys: Entry[];
  values: Entry[];
  maps: { map: { named?: string; plot?: { kind: Kind; value: Said } }; key: { kind: Kind; value: Said }; hex: string }[];
  malformed: { kind: string; hex: string }[];
  formats: { format: number; value: string; hex: string }[];
  marks: string[];
};

const hex = (bytes: Uint8Array) => Buffer.from(bytes).toString("hex");
const unhex = (text: string) => new Uint8Array(Buffer.from(text, "hex"));

const { u8, u16, u32, u64, u128, i8, i16, i32, i64, i128, text, bytes, bool, nodeId } = t;
const types = {
  u8, u16, u32, u64, u128, i8, i16, i32, i64, i128, text, bytes, bool, node: nodeId,
} as unknown as Record<string, DataType<unknown>>;

/** `said` as a value of the type `kind`. */
function value(kind: string, said: Said): unknown {
  if (kind === "bytes") return unhex(said as string);
  if (/^[ui](64|128)$/.test(kind)) return BigInt(said as string);
  return kind === "text" || kind === "bool" ? said : Number(said);
}

/** How keys of the type `kind` lie, and `said` as one. */
function typed(kind: Kind, said: Said): [PartLayout<unknown>, unknown] {
  if (Array.isArray(kind)) {
    const each = kind.map((one, at) => typed(one, (said as Said[])[at] as Said));
    const tuple = t.tuple(...each.map(([key]) => ({ key })));
    return [tuple.key as PartLayout<unknown>, each.map(([, one]) => one)];
  }
  const type = types[kind] ?? assert.fail(`no type ${kind}`);
  return [type.key, value(kind, said)];
}

function encoded(part: KeyLayout<unknown>, value: unknown): Uint8Array {
  const out = new Writer();
  part.encode(value, out);
  return out.frame;
}

test("keys lie as the layout says, and read back", () => {
  for (const each of layout.keys) {
    const [part, value] = typed(each.kind, each.value);
    const bytes = encoded(part, value);
    assert.equal(hex(bytes), each.hex, JSON.stringify(each));
    assert.deepEqual(part.decode(bytes), value);
  }
});

test("values lie as the layout says, and read back", () => {
  for (const each of layout.values) {
    const { value: lies } = types[each.kind as string] ?? assert.fail(`no type ${each.kind}`);
    const held = value(each.kind as string, each.value);
    const laid = lies.toBytes(held);
    assert.equal(hex(laid), each.hex, JSON.stringify(each));
    assert.deepEqual(lies.fromBytes(laid), held);
  }
});

test("maps lie as the layout says", () => {
  for (const each of layout.maps) {
    const named = each.map.named;
    let map = named === undefined
      ? wholeMap(t.raw, t.bytes)
      : defineMap(named, t.raw, t.bytes);
    if (each.map.plot !== undefined) {
      const [part, value] = typed(each.map.plot.kind, each.map.plot.value);
      map = map.inPlot(t.raw, encoded(part, value));
    }
    const [part, value] = typed(each.key.kind, each.key.value);
    const key = encoded(part, value);
    assert.equal(hex(map.key(key)), each.hex, JSON.stringify(each));
    assert.deepEqual(map.readKey(map.key(key)), key);
    if (each.map.named !== undefined) {
      const plot = each.map.plot && encoded(...typed(each.map.plot.kind, each.map.plot.value));
      const outside = defineMap(each.map.named, t.raw, t.bytes).key(key);
      assert.deepEqual(locate(map.key(key)), { plot, parts: [], key: outside });
    }
  }
});

test("malformed keys do not read", () => {
  for (const each of layout.malformed) {
    const { key } = types[each.kind] ?? assert.fail(`no type ${each.kind}`);
    assert.throws(() => key.decode(unhex(each.hex)), DecodeError, JSON.stringify(each));
  }
});

test("what is no value does not read", () => {
  const utf8 = new TextEncoder();
  for (const said of [" 1", "+1", "01", "1_0", "", "-0", "0x1", "9223372036854775808"]) {
    assert.throws(() => i64.value.fromBytes(utf8.encode(said)), DecodeError, said);
  }
  assert.throws(() => u8.value.fromBytes(utf8.encode("256")), DecodeError);
  assert.throws(() => u8.value.toBytes(256), RangeError);
  assert.throws(() => bool.value.fromBytes(utf8.encode("2")), DecodeError);
  assert.throws(() => text.value.fromBytes(Uint8Array.of(0xff)), DecodeError);
  assert.throws(() => t.json().value.fromBytes(utf8.encode("{")), DecodeError);
  assert.throws(() => t.json<unknown>().value.toBytes(undefined), TypeError);
});

test("JSON reads back", () => {
  const { value: lies } = t.json<{ name: string; tags: string[] }>();
  const user = { name: "名前", tags: ["a", "b"] };
  assert.deepEqual(lies.fromBytes(lies.toBytes(user)), user);
});

/** The keys of `asked` that `bounds` cover in `map`. */
function covered<K>(map: TypedMap<K, unknown>, bounds: Bounds<K>, asked: K[]): K[] {
  const span = map.span(bounds);
  if (span === undefined) return [];
  const [start, end] = [hex(span.start), span.end && hex(span.end)];
  return asked.filter((key) => {
    const at = hex(map.key(key));
    return at >= start && (end === undefined || at < end);
  });
}

test("bounds cover the keys between them", () => {
  const map = defineMap("s", u8, i64);
  const every = Array.from({ length: 256 }, (_, at) => at);
  assert.deepEqual(covered(map, {}, every), every);
  assert.deepEqual(covered(map, { gte: 3, lt: 6 }, every), [3, 4, 5]);
  assert.deepEqual(covered(map, { gt: 3, lte: 6 }, every), [4, 5, 6]);
  assert.deepEqual(covered(map, { gte: 6, lt: 6 }, every), []);
  assert.deepEqual(covered(map, { gte: 7, lte: 6 }, every), []);
  assert.deepEqual(covered(map, { gte: 254 }, every), [254, 255]);
  assert.throws(() => map.span({ gt: 1, gte: 1 }), TypeError);
  assert.throws(() => map.span({ prefix: 1, lt: 2 } as unknown as Bounds<number>), TypeError);
  const whole = wholeMap(t.raw, bytes);
  assert.deepEqual(whole.span(), { start: new Uint8Array(), end: undefined });
  assert.equal(whole.span({ lt: new Uint8Array() }), undefined);
});

test("a prefix covers the keys that start with it", () => {
  const scores = defineMap("s", t.tuple(text, u8, bool), i64);
  const keys: Array<[string, number, boolean]> = [
    ["a", 255, true],
    ["a", 255, false],
    ["ab", 0, true],
    ["b", 0, true],
  ];
  assert.deepEqual(covered(scores, { prefix: ["a"] }, keys), keys.slice(0, 2));
  assert.deepEqual(covered(scores, { prefix: ["a", 255] }, keys), keys.slice(0, 2));
  assert.deepEqual(covered(scores, { prefix: ["a", 255, true] }, keys), keys.slice(0, 1));
  assert.deepEqual(covered(scores, { prefix: [] }, keys), keys);
  const names = defineMap("n", text, i64);
  const said = ["a", "a\0", "ab", "b", ""];
  assert.deepEqual(covered(names, { prefix: "a" }, said), ["a", "a\0", "ab"]);
  assert.deepEqual(covered(names, { prefix: "a\0" }, said), ["a\0"]);
  const last = wholeMap(t.raw, bytes).span({ prefix: Uint8Array.of(1, 0xff) });
  assert.deepEqual(last?.end, Uint8Array.of(2));
  assert.throws(() => scores.key(["a"] as unknown as [string, number, boolean]), RangeError);
});

test("values say their formats as the layout says", () => {
  for (const each of layout.formats) {
    const value = unhex(each.value);
    assert.equal(hex(mark(each.format, value)), each.hex);
    assert.deepEqual(split(unhex(each.hex)), [each.format, value]);
  }
  for (const each of layout.marks) {
    assert.throws(() => split(unhex(each)), DecodeError, each);
  }
});

test("a map has one name in every plot", () => {
  const carts = defineMap("carts", t.u32, t.text);
  assert.deepEqual(carts.inPlot(t.u32, 7).name, carts.prefix);
  assert.deepEqual(carts.name, carts.prefix);
});
