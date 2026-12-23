// The layout of keys and values, against the bytes
// `crates/access/data/tests/layout.json` gives: `oleaph-data` reads the
// same file, so JS and Rust lay out keys and values alike.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import * as keys from "../src/key.ts";
import { Map } from "../src/map.ts";
import * as values from "../src/value.ts";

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
};

const hex = (bytes: Uint8Array) => Buffer.from(bytes).toString("hex");
const unhex = (text: string) => new Uint8Array(Buffer.from(text, "hex"));

const parts: Record<string, keys.KeyPart<unknown>> = {
  u8: keys.u8, u16: keys.u16, u32: keys.u32, u64: keys.u64,
  i8: keys.i8, i16: keys.i16, i32: keys.i32, i64: keys.i64,
  text: keys.text, bytes: keys.bytes, bool: keys.bool, node: keys.node,
} as Record<string, keys.KeyPart<unknown>>;

/** The key part `kind`, and `said` as the value it takes. */
function typed(kind: Kind, said: Said): [keys.KeyPart<unknown>, unknown] {
  if (Array.isArray(kind)) {
    const each = kind.map((one, at) => typed(one, (said as Said[])[at] as Said));
    return [keys.tuple(...each.map(([part]) => part)), each.map(([, value]) => value)];
  }
  const part = parts[kind];
  assert.ok(part, `no key kind ${kind}`);
  if (kind === "bytes") return [part, unhex(said as string)];
  if (kind === "u64" || kind === "i64") return [part, BigInt(said as string)];
  if (kind === "text" || kind === "bool") return [part, said];
  return [part, Number(said)];
}

function encoded(part: keys.Key<unknown>, value: unknown): Uint8Array {
  const out: number[] = [];
  part.encode(value, out);
  return Uint8Array.from(out);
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
  const kinds: Record<string, [values.Value<unknown>, (said: Said) => unknown]> = {
    i64: [values.i64 as values.Value<unknown>, (said) => BigInt(said as string)],
    u64: [values.u64 as values.Value<unknown>, (said) => BigInt(said as string)],
    text: [values.text as values.Value<unknown>, (said) => said],
    bool: [values.bool as values.Value<unknown>, (said) => said],
    bytes: [values.bytes as values.Value<unknown>, (said) => unhex(said as string)],
  };
  for (const each of layout.values) {
    const [kind, read] = kinds[each.kind as string] ?? assert.fail(`no value kind ${each.kind}`);
    const value = read(each.value);
    const bytes = kind.toBytes(value);
    assert.equal(hex(bytes), each.hex, JSON.stringify(each));
    assert.deepEqual(kind.fromBytes(bytes), value);
  }
});

test("maps lie as the layout says", () => {
  for (const each of layout.maps) {
    const named = each.map.named;
    let map = named === undefined
      ? Map.whole(keys.raw, values.bytes)
      : Map.named(named, keys.raw, values.bytes);
    if (each.map.plot !== undefined) {
      const [part, value] = typed(each.map.plot.kind, each.map.plot.value);
      map = map.inPlot(keys.raw, encoded(part, value));
    }
    const [part, value] = typed(each.key.kind, each.key.value);
    const key = encoded(part, value);
    assert.equal(hex(map.key(key)), each.hex, JSON.stringify(each));
    assert.deepEqual(map.readKey(map.key(key)), key);
  }
});

test("malformed keys do not read", () => {
  for (const each of layout.malformed) {
    const part = parts[each.kind] ?? assert.fail(`no key kind ${each.kind}`);
    assert.throws(() => part.decode(unhex(each.hex)), JSON.stringify(each));
  }
});
