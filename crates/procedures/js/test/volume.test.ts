// Volumes, in the database of tests.

import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";

import { split } from "@oleaph/data";
import { db, defineVolume, t, TypedMap, wholeMap } from "../src/index.ts";
import { change, define, settled } from "../src/migrations.ts";
import { forget, trimmed } from "../src/pages.ts";
import { procedures } from "../src/procedures.ts";
import { testDb } from "../src/testing.ts";

const PAGE = 4096;
const volume = defineVolume("v");
/** The volume's pages, as the database keeps them. */
const pages = new TypedMap(volume.prefix, t.u32.key, t.bytes.value, new Uint8Array());

beforeEach(() => testDb.clear());

const bytes = (length: number) => Uint8Array.from({ length }, (_, at) => (at % 250) + 1);

test("a volume grows by pages of zeros", () => {
  assert.equal(volume.size, 0);
  assert.equal(volume.grow(2), 0);
  assert.equal(volume.grow(255), 2);
  assert.equal(volume.size, 257);
  assert.deepEqual(volume.read(256 * PAGE, PAGE), new Uint8Array(PAGE));
  for (const wrong of [-1, 0.5, 2 ** 32]) {
    assert.throws(() => volume.grow(wrong), RangeError);
  }
});

test("what is written is read across pages", () => {
  volume.grow(4);
  const written = bytes(10_000);
  volume.write(PAGE - 5, written);
  assert.deepEqual(volume.read(PAGE - 5, 10_000), written);
  volume.write(PAGE + 10, Uint8Array.of(0, 0));
  written.set([0, 0], 15);
  assert.deepEqual(volume.read(PAGE - 5, 10_000), written);
  assert.deepEqual(volume.read(0, PAGE - 5), new Uint8Array(PAGE - 5));
  const kept = new Map(db.range(pages, { gte: 0 }));
  assert.deepEqual(kept.get(1)?.subarray(0, 12), Uint8Array.from([...written.subarray(5, 17)]));
});

test("a page keeps no zeros it ends in, and a page of zeros is not kept", () => {
  volume.grow(2);
  volume.write(0, bytes(100));
  volume.write(PAGE, new Uint8Array(PAGE));
  assert.deepEqual(db.range(pages, { gte: 0 }), [[0, bytes(100)]]);
  volume.write(0, new Uint8Array(100));
  assert.deepEqual(db.range(pages, { gte: 0 }), []);
  assert.deepEqual(volume.read(0, 3), new Uint8Array(3));
  for (let length = 0; length < 12; length += 1) {
    for (let kept = 0; kept <= length; kept += 1) {
      const page = new Uint8Array(length);
      page.set(bytes(kept));
      assert.deepEqual(trimmed(page), bytes(kept));
    }
  }
});

test("a page is read as it was written, whatever it begins with", () => {
  volume.grow(0xc1);
  // What a value that says its format begins with, in the page and in how many there are.
  volume.write(0, Uint8Array.of(0xc1, 9));
  const kept = db.range(wholeMap(t.raw, t.bytes), { gte: pages.prefix }).map(([, value]) => value);
  assert.deepEqual(kept, [Uint8Array.of(1, 0xc1), Uint8Array.of(0xc1, 1, 0xc1, 9)]);
  assert.deepEqual(volume.read(0, 3), Uint8Array.of(0xc1, 9, 0));
  forget();
  assert.deepEqual(volume.read(0, 3), Uint8Array.of(0xc1, 9, 0));
});

test("a layout of a later version is not read as if it were this one", () => {
  const beside = new TypedMap(volume.prefix, t.empty.key, t.bytes.value, new Uint8Array());
  db.put(beside, true, Uint8Array.of(2, 1));
  assert.throws(() => volume.size, /layout 2/);
  assert.throws(() => volume.grow(1), /layout 2/);
});

test("nothing is read or written out of bounds", () => {
  volume.grow(2);
  assert.equal(volume.read(2 * PAGE, 0).length, 0);
  for (const [offset, length] of [[2 * PAGE - 4, 5], [-1, 2], [0.5, 1], [2 * PAGE + 1, 0]] as const) {
    assert.throws(() => volume.read(offset, length), RangeError);
    assert.throws(() => volume.write(offset, bytes(length)), RangeError);
  }
  assert.throws(() => volume.read(0, -1), RangeError);
  assert.deepEqual(db.range(pages, { gte: 0 }), []);
});

test("pages dropped from the front are gone, and the rest stay", () => {
  volume.grow(3);
  volume.write(0, bytes(3 * PAGE));
  assert.throws(() => volume.dropBefore(4), RangeError);
  volume.dropBefore(2);
  volume.dropBefore(1);
  assert.throws(() => volume.read(2 * PAGE - 1, 2), RangeError);
  assert.deepEqual(volume.read(2 * PAGE, PAGE), bytes(3 * PAGE).slice(2 * PAGE));
  assert.equal(volume.size, 3);
  assert.deepEqual(db.range(pages, { gte: 0 }).map(([page]) => page), [2]);
});

test("volumes of other keys and plots are apart, and more pages are had than remembered", () => {
  volume.of(1).grow(2_000);
  assert.deepEqual([volume.size, volume.of(1n).size, volume.inPlot(t.u8, 1).size], [0, 2_000, 0]);
  const written = bytes(1_500 * PAGE);
  volume.of(1).write(0, written);
  assert.deepEqual(volume.of(1).read(0, written.length), written);
});

const counts = defineVolume("counts");
const broken = defineVolume("broken");
const shorter = defineVolume("shorter");

/** What a volume keeps in each format: its counts are of 4 bytes, then of 8. */
const long = (at: number) => new DataView(counts.of(1).read(at, 8).buffer).getBigUint64(0, true);
const kept = () => db.range(wholeMap(t.raw, t.bytes)).map(([key, value]) => [key as Uint8Array, ...split(value)] as const);

test("a volume is changed as it is read, and kept so once it is written", () => {
  // As the version of the app from before wrote them, which said no change.
  const before = () => {
    testDb.clear();
    for (const [name, pages] of [["counts", 3], ["broken", 1], ["shorter", 2]] as const) {
      const one = new Uint8Array(pages * PAGE).fill(0);
      one[0] = 1;
      one[(pages - 1) * PAGE] = 3;
      const beside = Uint8Array.of(1, pages);
      const { prefix } = defineVolume(name).of(1);
      db.put(new TypedMap(prefix, t.empty.key, t.bytes.value, new Uint8Array()), true, beside);
      const under = new TypedMap(prefix, t.u32.key, t.bytes.value, new Uint8Array());
      for (let page = 0; page < pages; page += 1) {
        const held = trimmed(one.slice(page * PAGE, (page + 1) * PAGE));
        if (held.length > 0) db.put(under, page, held);
      }
    }
  };
  let changes = 0;
  define(
    {
      migrations: {
        2: change(counts, {
          up(volume) {
            changes += 1;
            const old = volume.read(0, volume.size * PAGE);
            volume.grow(volume.size);
            const wide = new Uint8Array(2 * old.length);
            for (let at = 0; at < old.length; at += 4) wide.set(old.subarray(at, at + 4), 2 * at);
            volume.write(0, wide);
          },
        }),
        3: change(broken, {
          up(volume) {
            volume.write(0, Uint8Array.of(9));
            throw new Error("no such thing");
          },
        }),
        4: change(shorter, { up: (volume) => volume.dropBefore(1) }),
        5: settled(defineVolume("old")),
      },
    },
    { writing: () => Infinity, put: () => assert.fail("no page is a value") },
  );
  before();
  const old = kept();
  assert.deepEqual([long(0), long(4 * PAGE), counts.of(1).size, changes], [1n, 3n, 6, 1]);
  assert.deepEqual(kept(), old, "who only reads writes nothing");
  counts.of(1).write(8, Uint8Array.of(7));
  assert.equal(changes, 1, "it is changed once");
  const formats = () => kept().filter(([key]) => counts.prefix.every((byte, at) => at >= 9 || key[at] === byte));
  assert.deepEqual(formats().map(([, format]) => format), [2, 2, 2]);
  forget();
  assert.deepEqual([long(0), long(8), long(4 * PAGE), changes], [1n, 7n, 3n, 1]);

  assert.throws(() => broken.of(1).read(0, 1), /no such thing/);
  assert.throws(() => broken.of(1).read(0, 1), /no such thing/, "nothing is left of it");
  assert.throws(() => shorter.of(1).read(0, 1), RangeError);
  shorter.of(1).write(PAGE + 1, Uint8Array.of(5));
  forget();
  assert.deepEqual(shorter.of(1).read(PAGE, 3), Uint8Array.of(3, 5, 0));
  assert.equal(kept().filter(([, format]) => format === 4).length, 2, "a page that it has no more is gone");

  before();
  const others = kept().filter(([key]) => key[2] !== broken.prefix[2]);
  procedures({}).call("oleaph:migrate", [], others.flatMap(([key, , held]) => [key, held]));
  const [inNew, inOld] = [kept().filter(([, format]) => format > 1), kept().filter(([, format]) => format === 1)];
  assert.deepEqual([inNew.length, inOld.length], [5, 2]);
  assert.deepEqual([long(0), long(4 * PAGE)], [1n, 3n]);

  const grown = defineVolume("old");
  db.put(new TypedMap(grown.prefix, t.empty.key, t.bytes.value, new Uint8Array()), true, Uint8Array.of(1, 1));
  assert.throws(() => grown.size, /does not know format 1/);
  const large = new TypedMap(counts.of(2).prefix, t.empty.key, t.bytes.value, new Uint8Array());
  db.put(large, true, Uint8Array.of(1, 1, 16));
  assert.throws(() => counts.of(2).size, /more than 16 MiB/);
});
