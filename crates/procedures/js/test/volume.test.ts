// Volumes, in the database of tests.

import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";

import { db, defineVolume, t, TypedMap, wholeMap } from "../src/index.ts";
import { trimmed } from "../src/pages.ts";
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

test("a page is kept as its bytes, whatever it begins with", () => {
  volume.grow(0xc1);
  // What a value that says its format begins with, in the page and in how many there are.
  volume.write(0, Uint8Array.of(0xc1, 9));
  const kept = db.range(wholeMap(t.raw, t.bytes), { gte: pages.prefix }).map(([, value]) => value);
  assert.deepEqual(kept, [Uint8Array.of(1, 0xc1), Uint8Array.of(0xc1, 9)]);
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
