import assert from "node:assert/strict";
import { test } from "node:test";

import { Batch, Guarded, keys, Map, NodeId, values } from "../ts/index.ts";
import { Reader, Writer } from "../ts/frame.ts";

const bytes = (...held: number[]) => Uint8Array.from(held);
const raw = Map.whole(keys.raw, values.bytes);
const counters = Map.whole(keys.raw, values.i64);

test("bytes lie after their length, however many there are", () => {
  const long = new Uint8Array(1000).fill(7);
  const { frame } = new Writer().bytes(bytes(1, 2)).byte(9).bytes(long);
  assert.deepEqual(frame.subarray(0, 7), bytes(2, 0, 0, 0, 1, 2, 9));
  // Read from the middle of a larger buffer, as Node hands small ones over.
  const apart = Buffer.concat([bytes(5), new Writer().bytes(bytes(1, 2)).bytes(long).frame]);
  const read = new Reader(apart.subarray(1));
  assert.deepEqual(read.bytes(), bytes(1, 2));
  assert.deepEqual(read.bytes(), long);
  assert.equal(read.more, false);
});

test("nothing held differs from nothing in what is held", () => {
  const read = new Reader(bytes(0, 1, 0, 0, 0, 0, 1, 1, 0, 0, 0, 8));
  assert.equal(read.held(), undefined);
  assert.deepEqual(read.held(), bytes());
  assert.deepEqual(read.held(), bytes(8));
});

test("writes lie as `driver/src/frame.rs` reads them", () => {
  const batch = new Batch().put(raw, bytes(1), bytes(2)).remove(raw, bytes(3));
  assert.deepEqual(batch.frame, bytes(0, 1, 0, 0, 0, 1, 1, 0, 0, 0, 2, 1, 1, 0, 0, 0, 3));
  assert.equal(batch.size, 2);
  const guarded = new Guarded()
    .insert(raw, bytes(1), bytes(2))
    .add(counters, bytes(3), -2n)
    .addWithin(counters, bytes(4), 1n, { least: 0n, most: 255n });
  const minusTwo = [0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
  const small = (value: number) => [value, 0, 0, 0, 0, 0, 0, 0];
  assert.deepEqual(
    guarded.frame,
    bytes(
      ...[2, 1, 0, 0, 0, 1, 1, 0, 0, 0, 2],
      ...[3, 1, 0, 0, 0, 3, ...minusTwo],
      ...[4, 1, 0, 0, 0, 4, ...small(1), ...small(0), ...small(255)],
    ),
  );
});

test("what no counter can hold is not sent", () => {
  const key = bytes(1);
  assert.throws(() => new Guarded().add(counters, key, 1n << 63n), RangeError);
  const within = { least: 1n, most: 0n };
  assert.throws(() => new Guarded().addWithin(counters, key, 1n, within), RangeError);
  const unsigned = Map.whole(keys.raw, values.u64);
  assert.equal(new Guarded().add(unsigned, key, 1n).size, 1);
});

test("a node crosses as 64 bits, whichever half is large", () => {
  for (const node of [NodeId.at(0, 0), NodeId.at(7, 42), NodeId.at(2 ** 16 - 1, 2 ** 32 - 1)]) {
    assert.equal(new Reader(new Writer().node(node).frame).node(), node);
  }
  assert.deepEqual(new Writer().node(NodeId.at(7, 42)).frame, bytes(42, 0, 0, 0, 7, 0, 0, 0));
});
