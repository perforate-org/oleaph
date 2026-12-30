// Limits, in the database of tests.

import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";

import { db, defineLimit, t, wholeMap } from "../src/index.ts";
import { testDb } from "../src/testing.ts";

const every = wholeMap(t.raw, t.bytes);
const kept = () => db.range(every).map(([, held]) => Buffer.from(held).toString("hex"));

beforeEach(() => testDb.clear());

test("a take is let through again once it is old enough", () => {
  const limit = defineLimit("l", { times: 3, per: 100 });
  assert.equal(limit.left, 3);
  assert.deepEqual(limit.take(), { ok: true, left: 2 });
  testDb.advance(30);
  assert.deepEqual(limit.take(2), { ok: true, left: 0 });
  const before = kept();
  assert.deepEqual(limit.take(), { ok: false, retryAfter: 70 });
  assert.deepEqual(limit.take(2), { ok: false, retryAfter: 100 });
  assert.deepEqual(kept(), before);
  testDb.advance(69);
  assert.deepEqual(limit.take(), { ok: false, retryAfter: 1 });
  testDb.advance(1);
  assert.equal(limit.left, 1);
  assert.deepEqual(limit.take(), { ok: true, left: 0 });
  limit.clear();
  assert.equal(limit.left, 3);
  limit.take();
  testDb.advance(100);
  assert.deepEqual(kept(), []);
});

test("each key has a limit of its own", () => {
  const limit = defineLimit("l", { times: 1, per: 100 });
  for (const one of [limit, limit.of("ann"), limit.of("bob"), limit.inPlot(t.u8, 1)]) {
    assert.deepEqual(one.take(), { ok: true, left: 0 });
    assert.deepEqual(one.take(), { ok: false, retryAfter: 100 });
  }
});

test("takes lie as the Rust SDK lays them out", () => {
  const limit = defineLimit("l", { times: 1_000, per: 6_401 });
  // Parts lie from the epoch on, in which the clock of tests may stand anywhere.
  const part = 101;
  testDb.advance(part - (Number(db.now()) % part));
  const start = db.now();
  limit.take();
  testDb.advance(100);
  limit.take(299);
  testDb.advance(1);
  limit.take(2);
  const at = (moment: bigint) => Buffer.from(new BigUint64Array([moment]).buffer).toString("hex");
  assert.deepEqual(kept(), [`${at(start + 100n)}2c010000${at(start + 101n)}02000000`]);
});

test("a limit that lets much through stays small and exact enough", () => {
  const [times, per] = [500, 1_000];
  const limit = defineLimit("l", { times, per });
  const taken: number[] = [];
  for (let step = 0; step < 4_000; step += 1) {
    const now = Number(db.now());
    if (limit.take().ok) taken.push(now);
    assert.ok(taken.filter((at) => at > now - per).length <= times);
    if (step % 2 === 0) testDb.advance(1);
  }
  assert.ok(taken.length >= 950, `${taken.length} in two seconds`);
  assert.ok((kept()[0] as string).length <= 65 * 24);
});

test("a rate and a count are whole numbers that make sense", () => {
  for (const [times, per] of [[0, 1], [1.5, 1], [2 ** 32, 1], [1, 0], [1, Number.NaN]] as const) {
    assert.throws(() => defineLimit("l", { times, per }), RangeError);
  }
  const limit = defineLimit("l", { times: 2, per: 1 });
  for (const count of [0, 3, 0.5]) {
    assert.throws(() => limit.take(count), RangeError);
  }
});
