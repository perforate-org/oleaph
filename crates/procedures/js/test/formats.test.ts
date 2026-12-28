// How the values of maps that changed are kept, read and written.

import assert from "node:assert/strict";
import { test } from "node:test";

import { defineMap, t, wholeMap } from "@oleaph/data";
import { isChanged, keptOf } from "../src/formats.ts";
import { change, type Data, define, each, once, settled } from "../src/migrations.ts";
import { procedures } from "../src/procedures.ts";

type UserV1 = { first: string; last: string };
type UserV3 = { name: string };
type User = { name: string; words: number };

const utf8 = new TextEncoder();
const marked = (format: number, text: string) => Uint8Array.from([0xc1, format, ...utf8.encode(text)]);

const users = defineMap("users", t.text, t.json<User>());
const waits = defineMap("waits", t.text, t.u64);
const orders = defineMap("orders", t.u32, t.text);
const plain = defineMap("plain", t.u32, t.bytes);

const toUserV3 = change(users, {
  up: ({ first, last }: UserV1): UserV3 => ({ name: `${first} ${last}` }),
  down: ({ name }): UserV1 => ({ first: name, last: "" }),
});
const waitsInMs = change(waits, { from: t.text, up: (seconds) => BigInt(seconds) * 1000n });
const toUser = change(users, {
  up: ({ name }: UserV3): User => ({ name, words: name.split(" ").length }),
  down: ({ name }): UserV3 => ({ name }),
});

/** What the migrations wrote, by key, and the format that the app is to write. */
const written = new Map<string, Uint8Array>();
let writing = Infinity;
const latin = (key: Uint8Array) => String.fromCharCode(...key);
const defineData = (data: Data) =>
  define(data, { writing: () => writing, put: (key, value) => void written.set(latin(key), value) });

/** What `each` and `once` did. */
const did: unknown[] = [];

test("migrations are numbered from 2 on, without a gap", () => {
  assert.throws(() => defineData({ migrations: { 1: toUser } }), /no migration 2/);
  assert.throws(() => defineData({ migrations: { 2: toUser, 4: toUserV3 } }), /no migration 3/);
  assert.throws(() => defineData({ migrations: { 2: change(wholeMap(t.raw, t.bytes), { up: (all) => all }) } }), /every key/);
  assert.throws(() => defineData({ migrations: { 2: each(users.inPlot(t.u32, 7), () => {}) } }), /in every plot/);
});

test("a value is read in the format that it says, and written in the one asked for", () => {
  defineData({
    migrations: {
      5: toUser,
      2: toUserV3,
      3: settled(orders),
      4: waitsInMs,
      6: each(users, (name, user, place) => {
        if (name === "later") return Promise.resolve() as unknown as void;
        if (name === "bad") throw new Error("a bad user");
        did.push([name, user, place.plot(t.u32)]);
      }),
      7: once(() => did.push("once")),
      8: settled(),
    },
  });
  assert.throws(() => defineData({}), /already/);
  assert.deepEqual([isChanged(users), isChanged(waits), isChanged(orders), isChanged(plain)], [true, true, true, false]);

  const kept = keptOf(users, () => Infinity);
  const ann = { name: "Ann Lee", words: 2 };
  const first = utf8.encode('{"first":"Ann","last":"Lee"}');
  assert.deepEqual(kept.fromBytes(first), ann);
  assert.deepEqual(kept.fromBytes(marked(2, '{"name":"Ann Lee"}')), ann);
  assert.deepEqual(kept.fromBytes(marked(5, '{"name":"Ann Lee","words":2}')), ann);
  for (const unknown of [1, 3, 4, 7]) {
    const bytes = unknown === 1 ? marked(9, "{}") : marked(unknown, "{}");
    assert.throws(() => kept.fromBytes(bytes), /does not know format/);
  }
  assert.deepEqual(keptOf(users.inPlot(t.u32, 7), () => Infinity).fromBytes(first), ann);

  const asked = (format: number) => keptOf(users, () => format).toBytes(ann);
  assert.deepEqual(asked(1), utf8.encode('{"first":"Ann Lee","last":""}'));
  for (const format of [2, 3, 4]) {
    assert.deepEqual(asked(format), marked(2, '{"name":"Ann Lee"}'));
  }
  assert.deepEqual(asked(5), marked(5, '{"name":"Ann Lee","words":2}'));
  for (const format of [6, 7, Infinity]) {
    assert.deepEqual(asked(format), marked(6, '{"name":"Ann Lee","words":2}'));
  }
  assert.deepEqual(kept.fromBytes(marked(6, '{"name":"Ann Lee","words":2}')), ann);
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

const { call, catalog } = procedures({});
const failing = (why: RegExp) => (thrown: unknown) => {
  assert.match(new TextDecoder().decode(thrown as Uint8Array), why);
  return true;
};

test("the app says its formats as the database reads them", () => {
  const said = catalog().find(({ name }) => name === "oleaph:migrations");
  const hex = (name: string) => Buffer.from(name).toString("hex") + "0001";
  const lines = [`map ${hex("orders")} 3`, `map ${hex("users")} 1 2 5 6`, `map ${hex("waits")} 1 4!`, "once 7", "settled 8", ""];
  assert.equal(said?.description, lines.join("\n"));
});

test("the database has values written again, once a migration did with each what it does", () => {
  const old = utf8.encode('{"first":"Ann","last":"Lee"}');
  const rewrite = (...entries: Uint8Array[]) => call("oleaph:migrate", [], entries);
  const inSeven = users.inPlot(t.u32, 7).key("ann");
  const newest = marked(6, '{"name":"Ann Lee","words":2}');

  writing = 5;
  rewrite(users.key("ann"), old);
  assert.deepEqual([...written], [[latin(users.key("ann")), marked(5, '{"name":"Ann Lee","words":2}')]]);
  assert.deepEqual(did, [], "not yet");

  writing = Infinity;
  written.clear();
  rewrite(users.key("ann"), old, inSeven, old, waits.key("tea"), utf8.encode("3"), plain.key(1), old, users.key("bob"), newest);
  assert.deepEqual(new Map(written), new Map([
    [latin(users.key("ann")), newest],
    [latin(inSeven), newest],
    [latin(waits.key("tea")), marked(4, "3000")],
    [latin(users.key("bob")), newest],
  ]));
  const ann = { name: "Ann Lee", words: 2 };
  assert.deepEqual(did, [["ann", ann, undefined], ["ann", ann, 7]], "not again for one that says it is done");
  assert.throws(() => rewrite(users.key("later"), old), failing(/migration 6 is async/));
  assert.throws(() => rewrite(users.key("bad"), old), failing(/a bad user/));
});

test("the database has done once what is done once", () => {
  did.length = 0;
  call("oleaph:once", [], [utf8.encode("7")]);
  assert.deepEqual(did, ["once"]);
  assert.throws(() => call("oleaph:once", [], [utf8.encode("6")]), failing(/no change 6/));
});
