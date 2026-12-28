// How the values of maps that changed are kept, read and written.

import assert from "node:assert/strict";
import { test } from "node:test";

import { defineMap, t, wholeMap } from "@oleaph/data";
import { defineCell } from "../src/cell.ts";
import * as db from "../src/db.ts";
import { change, defineData, isChanged, keptOf, settled } from "../src/formats.ts";
import { Scope } from "../src/scope.ts";
import { testDb } from "../src/testing.ts";

type UserV1 = { first: string; last: string };
type UserV3 = { name: string };
type User = { name: string; words: number };

const utf8 = new TextEncoder();
const marked = (format: number, text: string) => Uint8Array.from([0xc1, format, ...utf8.encode(text)]);

const users = defineMap("users", t.text, t.json<User>());
const waits = defineMap("waits", t.text, t.u64);
const orders = defineMap("orders", t.u32, t.text);
const plain = defineMap("plain", t.u32, t.bytes);
const rooms = defineCell("rooms", t.u64);
const game = Scope.named("game");
const scores = (room: string) => game.of(room).map("scores", t.text, t.u64);

const toUserV3 = change(users, {
  up: ({ first, last }: UserV1): UserV3 => ({ name: `${first} ${last}` }),
  down: ({ name }): UserV1 => ({ first: name, last: "" }),
});
const waitsInMs = change(waits, { from: t.text, up: (seconds) => BigInt(seconds) * 1000n });
const doubled = <K>(map: Parameters<typeof change<K, bigint, bigint>>[0]) =>
  change(map, { up: (one: bigint) => one * 2n, down: (two) => two / 2n });
const toUser = change(users, {
  up: ({ name }: UserV3): User => ({ name, words: name.split(" ").length }),
  down: ({ name }): UserV3 => ({ name }),
});

test("migrations are numbered from 2 on, without a gap", () => {
  assert.throws(() => defineData({ migrations: { 1: toUser } }), /no migration 2/);
  assert.throws(() => defineData({ migrations: { 2: toUser, 4: toUserV3 } }), /no migration 3/);
  assert.throws(() => defineData({ migrations: { 2: change(wholeMap(t.raw, t.bytes), { up: (all) => all }) } }), /every key/);
});

test("a value is read in the format that it says, and written in the one asked for", () => {
  defineData({ migrations: { 5: toUser, 2: toUserV3, 3: settled(orders), 4: waitsInMs, 6: doubled(rooms), 7: doubled(scores("any")) } });
  assert.throws(() => defineData({}), /already/);
  assert.deepEqual([isChanged(users), isChanged(waits), isChanged(orders), isChanged(plain)], [true, true, true, false]);

  const kept = keptOf(users, () => Infinity);
  const ann = { name: "Ann Lee", words: 2 };
  const first = utf8.encode('{"first":"Ann","last":"Lee"}');
  assert.deepEqual(kept.fromBytes(first), ann);
  assert.deepEqual(kept.fromBytes(marked(2, '{"name":"Ann Lee"}')), ann);
  assert.deepEqual(kept.fromBytes(marked(5, '{"name":"Ann Lee","words":2}')), ann);
  for (const unknown of [1, 3, 4, 6]) {
    const bytes = unknown === 1 ? marked(9, "{}") : marked(unknown, "{}");
    assert.throws(() => kept.fromBytes(bytes), /does not know format/);
  }
  assert.deepEqual(keptOf(users.inPlot(t.u32, 7), () => Infinity).fromBytes(first), ann);

  const written = (format: number) => keptOf(users, () => format).toBytes(ann);
  assert.deepEqual(written(1), utf8.encode('{"first":"Ann Lee","last":""}'));
  for (const format of [2, 3, 4]) {
    assert.deepEqual(written(format), marked(2, '{"name":"Ann Lee"}'));
  }
  for (const format of [5, 6, Infinity]) {
    assert.deepEqual(written(format), marked(5, '{"name":"Ann Lee","words":2}'));
  }
});

test("a change may give a map another type, and have no way back", () => {
  const kept = keptOf(waits, () => 4);
  assert.equal(kept.fromBytes(utf8.encode("3")), 3000n);
  assert.equal(kept.fromBytes(marked(4, "3000")), 3000n);
  assert.deepEqual(kept.toBytes(3000n), marked(4, "3000"));
  assert.throws(() => keptOf(waits, () => 3).toBytes(3000n), /no way back/);
});

test("a settled map reads nothing from before", () => {
  const kept = keptOf(orders, () => 3);
  assert.equal(kept.fromBytes(marked(3, "tea")), "tea");
  assert.throws(() => kept.fromBytes(utf8.encode("tea")), /does not know format 1/);
  assert.deepEqual(kept.toBytes("tea"), marked(3, "tea"));
});

test("a map without changes keeps its bytes as they are, but those that would say a format", () => {
  const kept = keptOf(plain, assert.fail);
  assert.deepEqual(kept.toBytes(Uint8Array.of(1, 2)), Uint8Array.of(1, 2));
  const like = Uint8Array.of(0xc1, 2);
  assert.deepEqual(kept.toBytes(like), Uint8Array.of(0xc1, 1, 0xc1, 2));
  assert.deepEqual(kept.fromBytes(kept.toBytes(like)), like);
  assert.throws(() => kept.fromBytes(like), /does not know format 2/);
  assert.deepEqual(keptOf(wholeMap(t.raw, t.bytes), assert.fail).fromBytes(like), like, "every key");
});

test("a change is of every cell and map that a key or a plot tells apart", () => {
  testDb.clear();
  assert.deepEqual([isChanged(rooms.of("a", 7).inPlot(t.u8, 1).held), isChanged(scores("b"))], [true, true]);
  assert.equal(isChanged(game.map("others", t.text, t.u64)), false);
  const lobby = rooms.of("lobby");
  assert.equal(lobby.set(8n), undefined);
  assert.equal(lobby.get(), 8n);
  assert.throws(() => lobby.add(1n), /integer/);
});

test("many values at once are each in the format that they say", () => {
  testDb.clear();
  const board = scores("lobby");
  const { host } = testDb;
  (host["keys"] as { put: (key: Uint8Array, value: Uint8Array) => void }).put(board.key("ann"), utf8.encode("5"));
  db.putMany(board, [["bob", 7n]]);
  assert.deepEqual(db.getMany(board, ["bob", "cat", "ann"]), [7n, undefined, 10n]);
  assert.deepEqual(db.range(board), [["ann", 10n], ["bob", 7n]]);
  assert.deepEqual(db.first(board), ["ann", 10n]);
  assert.deepEqual(db.popLast(board), ["bob", 7n]);
  assert.equal(db.put(board, "ann", 1n), 10n);
});
