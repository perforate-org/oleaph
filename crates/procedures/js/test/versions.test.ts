// How the data of a type of an app's own is brought to the newest version of the type.

import assert from "node:assert/strict";
import { beforeEach, test } from "node:test";

import { split, t, wholeMap } from "@oleaph/data";
import * as db from "../src/db.ts";
import { type Changes } from "../src/formats.ts";
import { change, define, each, once, settled, upgrade } from "../src/migrations.ts";
import { procedures } from "../src/procedures.ts";
import type { Scope } from "../src/scope.ts";
import { defineType } from "../src/structure.ts";
import { testDb } from "../src/testing.ts";

const times = (by: bigint): Changes<bigint, bigint> => ({ up: (old) => old * by, down: (now) => now / by });

const streak = defineType(
  "streak",
  (scope) => {
    const days = scope.cell("days", t.u64);
    return { set: (to: bigint) => days.set(to), get: () => days.get() };
  },
  { 2: (scope) => change(scope.cell("days", t.u64), times(7n)) },
);

const scoresOf = (scope: Scope) => scope.map("scores", t.text, t.u64);
const orderOf = (scope: Scope) => scope.map("order", t.tuple(t.u64, t.text), t.empty);
const streakOf = (scope: Scope) => streak.over(scope.scope("streak").of("any"));
const logOf = (scope: Scope) => scope.journal("log", t.text);

const ranking = defineType(
  "ranking",
  (scope) => ({
    set(name: string, score: bigint) {
      db.put(scoresOf(scope), name, score);
      logOf(scope).append(`${name}!`);
    },
    score: (name: string) => db.get(scoresOf(scope), name),
    order: () => db.range(orderOf(scope)).map(([key]) => key),
    log: () => logOf(scope).range().map(([, name]) => name),
    streak: (name: string) => streak.over(scope.scope("streak").of(name)),
  }),
  {
    2: (scope) => change(scoresOf(scope), times(10n)),
    3: (scope) => [
      change(scoresOf(scope), times(100n)),
      each(scoresOf(scope), (name, score) => void db.put(orderOf(scope), [score, name], true)),
      upgrade(streakOf(scope), 2),
    ],
    4: (scope) => change(logOf(scope), { up: (name: string) => `${name}!`, down: (name) => name.slice(0, -1) }),
  },
);

const game = ranking("game");
const other = ranking("other");
const plain = defineType("plain", (scope) => ({ one: scope.cell("one", t.u64) }));

const all = wholeMap(t.raw, t.bytes);
let writing = Infinity;
const host = { writing: () => writing, put: (key: Uint8Array, value: Uint8Array) => void db.put(all, key, value) };
const { call, catalog } = procedures({});

/** Has the app write the format `format`. */
const write = (format: number) => {
  testDb.writing = format;
  writing = format;
};

beforeEach(() => testDb.clear());

test("what is said wrong of versions is refused", () => {
  const make = () => ({});
  assert.throws(() => defineType("bad", make, { 3: () => [] }), /bad has no version 2/);
  assert.throws(() => upgrade(plain("x"), 2), /no structure of a type with versions/);
  const wrong = ranking("wrong");
  assert.throws(() => define({ migrations: { 2: upgrade(wrong, 5) } }, host), /goes from version 1 up to 4, and not to 5/);
  const twice = { 2: upgrade(wrong, 4), 3: upgrade(wrong, 4) };
  assert.throws(() => define({ migrations: twice }, host), /goes from version 4 up to 4, and not to 4/);
  const runs = defineType("runs", make, { 2: () => once(() => {}) });
  assert.throws(() => define({ migrations: { 2: upgrade(runs("x"), 2) } }, host), /for the app to say/);
});

test("an app brings its structures to the versions of their types", () => {
  const migrations = { 2: upgrade(game, 2), 3: upgrade(game, 4), 4: upgrade(other, 4), 5: once(() => {}), 6: settled() };
  define({ migrations }, host);
  const lines = catalog().find(({ name }) => name === "oleaph:migrations")?.description.split("\n") ?? [];
  // That of `order` never changed.
  assert.deepEqual(lines.map((line) => line.replace(/ [0-9a-f]{9,}/, "")), [
    "map 1 3",
    "map 1 2 3",
    "map 1 3",
    "map 1 4",
    "map 1 4",
    "map 1 4",
    "once 5",
    "settled 6",
    "",
  ]);
});

test("a structure that the app does not bring to the version of its type is refused", () => {
  assert.throws(() => ranking("third").of("x"), /ranking\("third"\) is of version 4 of its type: add upgrade\(…, 4\)/);
});

test("each part of a structure is written again as the versions say", () => {
  const rooms = [game.of("hall"), game.of("bar"), game.inPlot(t.u32, 7)];
  write(1);
  for (const [at, room] of rooms.entries()) {
    room.set("ann", 1000n * BigInt(at + 1));
    room.streak("ann").set(14n);
  }
  const kept = new Set(db.range(all).map(([, value]) => new TextDecoder().decode(value)));
  assert.ok(kept.has("1") && kept.has("3") && kept.has("2"), "as before the first version");
  write(Infinity);
  const same = () => {
    for (const [at, room] of rooms.entries()) {
      assert.equal(room.score("ann"), 1000n * BigInt(at + 1));
      assert.equal(room.streak("ann").get(), 14n);
      assert.deepEqual(room.log(), ["ann!"]);
    }
  };
  same();
  for (const format of [2, Infinity]) {
    write(format);
    call("oleaph:migrate", [], db.range(all).flat() as Uint8Array[]);
    same();
  }
  // What visits the value of a room wrote to the same room.
  assert.deepEqual(rooms.map((room) => room.order()), [[[1000n, "ann"]], [[2000n, "ann"]], [[3000n, "ann"]]]);
  const orders = db.range(all).filter(([, value]) => split(value)[0] === 1);
  assert.equal(orders.length, 3, "all else is in a new format");
});
