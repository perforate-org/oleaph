import assert from "node:assert/strict";
import { test } from "node:test";

import { Batch, type SumLimits, t, type TypedMap, wholeMap } from "../ts/index.ts";
import { Answer } from "../ts/frame.ts";

const bytes = (...held: number[]) => Uint8Array.from(held);
const raw = wholeMap(t.raw, t.bytes);
const counters = wholeMap(t.raw, t.i64);

test("nothing held differs from nothing in what is held", () => {
  const read = new Answer(bytes(0, 1, 0, 0, 0, 0, 1, 1, 0, 0, 0, 8));
  assert.equal(read.held(), undefined);
  assert.deepEqual(read.held(), bytes());
  assert.deepEqual(read.held(), bytes(8));
});

test("writes lie as `driver/src/frame.rs` reads them", () => {
  const batch = new Batch()
    .put(raw, bytes(1), bytes(2))
    .delete(raw, bytes(3))
    .insert(raw, bytes(1), bytes(2))
    .add(counters, bytes(3), -2n)
    .add(wholeMap(t.raw, t.u8), bytes(4), 1)
    .insert(raw, bytes(5), bytes(6), { expiresIn: 256 })
    .replace(raw, bytes(7), bytes(8));
  const [ones, small] = [Array(7).fill(0xff), (value: number) => [value, 0, 0, 0, 0, 0, 0, 0]];
  assert.deepEqual(
    batch.frame,
    bytes(
      ...[0, 1, 0, 0, 0, 1, 1, 0, 0, 0, 2, 0],
      ...[1, 1, 0, 0, 0, 3],
      ...[2, 1, 0, 0, 0, 1, 1, 0, 0, 0, 2, 0],
      ...[3, 1, 0, 0, 0, 3, 0xfe, ...ones, ...small(0).slice(1), 0x80, ...ones, 0x7f],
      ...[3, 1, 0, 0, 0, 4, ...small(1), ...small(0), ...small(255)],
      ...[2, 1, 0, 0, 0, 5, 1, 0, 0, 0, 6, 1, 0, 1, 0, 0, 0, 0, 0, 0],
      ...[0, 1, 0, 0, 0, 7, 1, 0, 0, 0, 8, 2],
    ),
  );
  assert.equal(batch.size, 7);
});

test("a sum has limits that a shard can hold it to", () => {
  const key = bytes(1);
  assert.throws(() => new Batch().add(counters, key, 1n << 63n), RangeError);
  assert.throws(() => new Batch().add(counters, key, 1n, { min: 1n, max: 0n }), RangeError);
  assert.throws(() => new Batch().add(wholeMap(t.raw, t.u8), key, 0.5), RangeError);
  assert.throws(() => new Batch().add(wholeMap(t.raw, t.json<number>()), key, 1), TypeError);
  const added = (map: TypedMap<Uint8Array, bigint>, limits?: SumLimits<bigint>) =>
    new Batch().add(map, key, 1n, limits).frame;
  const most = (1n << 63n) - 1n;
  // A counter holds no more, whatever the map's type may.
  assert.deepEqual(added(wholeMap(t.raw, t.u64)), added(counters, { min: 0n, max: most }));
  assert.deepEqual(added(wholeMap(t.raw, t.i128)), added(counters));
});
