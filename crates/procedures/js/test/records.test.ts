// Journals and queues, in the database of tests.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { beforeEach, test } from "node:test";

import { db, defineJournal, defineQueue, t, wholeMap } from "../src/index.ts";
import { testDb } from "../src/testing.ts";

const journal = defineJournal("j", t.bytes);
const queue = defineQueue("q", t.bytes);
const every = wholeMap(t.raw, t.bytes);

beforeEach(() => testDb.clear());

const bytes = (length: number, byte = 1) => new Uint8Array(length).fill(byte);
const numbers = <V>(read: Array<[number, V]>) => read.map(([number]) => number);
const keys = () => db.range(every).length;

interface Layout {
  steps: Array<{ after: number; append: number[]; pop: number }>;
  keys: Array<{ key: string; length: number; sum: number; head: string }>;
}

test("records lie as the Rust SDK lays them out", () => {
  const url = new URL("../../guest/src/kept/records/layout.json", import.meta.url);
  const layout = JSON.parse(readFileSync(url, "utf8")) as Layout;
  let each = 0;
  for (const { after, append, pop } of layout.steps) {
    testDb.advance(after);
    const values = append.map((length) => bytes(length, (each += 1)));
    journal.appendMany(values);
    queue.pushMany(values);
    queue.popMany(pop);
  }
  const hex = (held: Uint8Array) => Buffer.from(held).toString("hex");
  const kept = db.range(every).map(([key, held]) => ({
    key: hex(key as Uint8Array),
    length: held.length,
    sum: held.reduce((sum, byte) => sum + byte, 0),
    head: hex(held.subarray(0, 64)),
  }));
  assert.deepEqual(kept, layout.keys);
});

test("a journal numbers what it is given", () => {
  const said = defineJournal("j", t.text);
  assert.equal(said.append("a"), 0);
  assert.equal(said.appendMany(["b", "", "d"]), 1);
  assert.equal(said.appendMany([]), 4);
  assert.deepEqual([said.get(2), said.get(4)], ["", undefined]);
  assert.deepEqual(said.last(2), [[2, ""], [3, "d"]]);
  assert.deepEqual(numbers(said.range({ gt: 0, limit: 2 })), [1, 2]);
  assert.deepEqual(numbers(said.range({ gte: 1, lt: 3 })), [1, 2]);
  assert.deepEqual(numbers(said.range({ lte: 2 })), [0, 1, 2]);
  assert.deepEqual(numbers(said.range({ lt: 3, limit: 2, reverse: true })), [2, 1]);
  assert.deepEqual(said.range({ limit: 0 }), []);
  assert.deepEqual(said.of("r").range(), []);
  assert.deepEqual(said.inPlot(t.u8, 1).range(), []);
  said.clear();
  assert.deepEqual(said.range(), []);
  assert.equal(said.append("e"), 4);
  said.delete();
  assert.equal(keys(), 0);
  assert.equal(said.append("f"), 0);
});

test("a record is found by its number wherever it lies", () => {
  const long = (at: number) => (at % 1_000 >= 500 && at % 1_000 < 510 ? 9_000 : at % 7);
  const values = Array.from({ length: 3_000 }, (_, at) => bytes(long(at), at % 256));
  for (let at = 0; at < values.length; at += 700) {
    journal.appendMany(values.slice(at, at + 700));
  }
  values.forEach((value, number) => assert.deepEqual(journal.get(number), value));
  assert.deepEqual(
    journal.range().map(([, value]) => value),
    values,
  );
});

test("a journal keeps as many as it is told", () => {
  const short = defineJournal("j", t.bytes, { maxLength: 50 });
  for (let times = 0; times < 100; times += 1) {
    short.appendMany(Array.from({ length: 20 }, () => bytes(100)));
  }
  assert.deepEqual(numbers(short.range()), Array.from({ length: 50 }, (_, at) => 1_950 + at));
  assert.equal(short.get(1_949), undefined);
  assert.ok(keys() <= 4);
});

test("a journal keeps each as long as it is told", () => {
  const aged = defineJournal("j", t.bytes, { maxAge: 100 });
  aged.append(bytes(5));
  testDb.advance(60);
  aged.append(bytes(9_000));
  testDb.advance(39);
  assert.deepEqual(numbers(aged.range()), [0, 1]);
  testDb.advance(1);
  assert.deepEqual(numbers(aged.range()), [1]);
  testDb.advance(60);
  assert.deepEqual(aged.range(), []);
  assert.equal(aged.append(bytes(5)), 2);
  assert.deepEqual(aged.range(), [[2, bytes(5)]]);
});

test("a queue gives back in order", () => {
  const lengths = [0, 7, 59, 3_999, 8_500, 12];
  const model: Uint8Array[] = [];
  assert.equal(queue.pop(), undefined);
  assert.equal(keys(), 0);
  for (let step = 0; step < 300; step += 1) {
    const values = Array.from({ length: (step * 7) % 23 }, (_, at) =>
      bytes(lengths[(step + at) % lengths.length] as number, step % 256),
    );
    queue.pushMany(values);
    model.push(...values);
    const limit = (step * 5) % 29;
    assert.deepEqual(queue.popMany(limit), model.splice(0, limit));
    assert.equal(queue.length, model.length);
    assert.deepEqual(queue.peek(), model[0]);
  }
  assert.deepEqual([queue.of(1).length, queue.inPlot(t.u8, 1).length], [0, 0]);
  queue.push(bytes(1));
  queue.clear();
  assert.equal(queue.pop(), undefined);
  assert.equal(keys(), 0, "an empty one takes no space");
  assert.throws(() => queue.popMany(-1), RangeError);
});
