// Journals and queues, in the database of tests.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { beforeEach, test } from "node:test";

import { split, TypedMap } from "@oleaph/data";
import { type Changes, stepsOf } from "../src/formats.ts";
import { change, db, defineJournal, defineQueue, t, wholeMap } from "../src/index.ts";
import { define } from "../src/migrations.ts";
import { procedures } from "../src/procedures.ts";
import { testDb } from "../src/testing.ts";

const journal = defineJournal("j", t.bytes);
const queue = defineQueue("q", t.bytes);
const words = defineJournal("words", t.text);
const line = defineQueue("line", t.text);
const every = wholeMap(t.raw, t.bytes);

beforeEach(() => testDb.clear());

const bytes = (length: number, byte = 1) => new Uint8Array(length).fill(byte);
const numbers = <V>(read: Array<[number, V]>) => read.map(([number]) => number);
const keys = () => db.range(every).length;

interface Layout {
  steps: Array<{ after: number; writes?: number; append: number[]; pop: number }>;
  keys: Array<{ key: string; length: number; sum: number; head: string }>;
}

test("records lie as the Rust SDK lays them out", () => {
  const url = new URL("../../guest/src/kept/records/layout.json", import.meta.url);
  const layout = JSON.parse(readFileSync(url, "utf8")) as Layout;
  const up = (once: Uint8Array) => Uint8Array.of(...once, ...once);
  const down = (twice: Uint8Array) => twice.slice(0, twice.length / 2);
  const how = { up, down } as Changes<unknown, unknown>;
  for (const [format, { held }] of [[2, journal], [3, queue]] as const) {
    stepsOf(held as TypedMap<never, unknown>, [{ format, layout: held.value, how }]);
  }
  let each = 0;
  testDb.writing = 1;
  for (const { after, writes, append, pop } of layout.steps) {
    testDb.advance(after);
    if (writes !== undefined) {
      testDb.writing = writes;
      for (const [key] of db.range(every)) {
        const paged = [journal, queue].find(({ prefix }) => prefix.every((byte, at) => key[at] === byte));
        const page = key.subarray(journal.prefix.length);
        paged?.rewrite(page.length === 0 ? undefined : t.u32.key.decode(page), writes);
      }
    }
    const values = append.map((length) => bytes(2 * length, (each += 1)));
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

const thrice: Changes<string, string> = {
  up: (once) => once.repeat(3),
  down: (after) => after.slice(0, after.length / 3),
};
const third: Changes<string, string> = { up: (after) => after.slice(0, after.length / 3), down: (once) => once.repeat(3) };

test("records stay what they are as their format changes", () => {
  const migrations = { 2: change(words, thrice), 3: change(line, thrice), 4: change(words, third), 5: change(line, third) };
  define({ migrations }, { writing: () => writing, put: () => assert.fail("no page is a value") });
  let writing = 1;
  const { call } = procedures({});
  /** Has the app write the format `format`, and the database have `most` values written in it. */
  const migrate = (format: number, most: number) => {
    testDb.writing = writing = format;
    // Each of the two has a change at every other number.
    const entries = db.range(every).filter(([key, kept]) => {
      const first = key[2] === line.prefix[2] ? 1 : 0;
      const at = format <= 1 + first ? 1 : format - ((format - first) % 2);
      return split(kept)[0] !== at;
    });
    call("oleaph:migrate", [], entries.slice(0, most).flat());
    return entries.length;
  };
  // As random as they have to be, and the same each time.
  let seed = 7;
  const random = (below: number) => (seed = (seed * 48_271) % (2 ** 31 - 1)) % below;
  const all: string[] = [];
  const waiting: string[] = [];
  let each = 0;
  for (let turn = 0; turn < 300; turn += 1) {
    const what = random(3);
    if (what === 0) {
      const length = () => (random(20) === 0 ? 1_000 + random(9_000) : random(90));
      const values = Array.from({ length: random(60) }, () => `${(each += 1)}`.padStart(length(), "0"));
      words.appendMany(values);
      line.pushMany(values);
      all.push(...values);
      waiting.push(...values);
    } else if (what === 1) {
      const limit = random(70);
      assert.deepEqual(line.popMany(limit), waiting.splice(0, limit));
    } else {
      migrate(1 + random(5), random(9));
    }
    assert.deepEqual([line.peek(), line.length], [waiting[0], waiting.length]);
    const number = random(all.length + 1);
    assert.equal(words.get(number), all[number]);
  }
  assert.deepEqual(words.range(), [...all.entries()]);
  for (const format of [5, 2, 1]) {
    migrate(format, Infinity);
    assert.equal(migrate(format, 0), 0, "once is enough");
    assert.deepEqual(words.range(), [...all.entries()]);
  }
  assert.deepEqual(line.popMany(waiting.length), waiting);
});

test("no record runs over pages that do not lie together", () => {
  const long = (megabytes: number) => bytes(megabytes * 2 ** 20);
  // The third has no room left before where the first pages end.
  const values = [long(7), long(6), long(5), bytes(1, 2), long(12), bytes(1, 3)];
  testDb.writing = 1;
  const whole = defineJournal("whole", t.bytes);
  const inLine = defineQueue("whole", t.bytes);
  for (const value of values) {
    whole.append(value);
    inLine.push(value);
  }
  const kept = db.range(new TypedMap(whole.prefix, t.u32.key, t.bytes.value, new Uint8Array()), { gte: 0 });
  const pages = new Map(kept.map(([page, held]) => [page, new DataView(held.buffer, held.byteOffset).getUint32(0, true)]));
  assert.deepEqual([pages.get(4095), pages.get(4096), pages.get(8192)], [undefined, 2, 4]);
  for (const [number, value] of values.entries()) {
    assert.equal(Buffer.compare(whole.get(number) as Uint8Array, value), 0);
    assert.equal(Buffer.compare(inLine.pop() as Uint8Array, value), 0);
  }
  assert.throws(() => whole.append(long(16)), /too long/);
});

test("a journal numbers what it is given", () => {
  const said = defineJournal("said", t.text);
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
