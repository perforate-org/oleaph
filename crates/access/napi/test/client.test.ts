import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { setTimeout } from "node:timers/promises";

import {
  Batch,
  type Cluster,
  connect,
  defineMap,
  DELETE,
  type ErrorCode,
  generateKey,
  publicKey,
  type Space,
  OleaphError,
  t,
  wholeMap,
} from "../ts/index.ts";
import { Node, secretOf } from "./node.ts";

const scores = defineMap("scores", t.tuple(t.text, t.u32), t.i64);
const notes = defineMap("notes", t.text, t.text);
const everything = wholeMap(t.raw, t.bytes);
const utf8 = new TextEncoder();

let node: Node;
let cluster: Cluster;
/** The same over HTTP, whose space is one of its own. */
let remote: Cluster;
/** The same, which checks itself what the node says. */
let checking: Cluster;
/** A crash fault tolerant space split at `m`, and a Byzantine one. */
let plain: Space;
let ledger: Space;
let http: Space;
let letters: Space;

before(async () => {
  node = await Node.start();
  await node.ask("split m", "ok: s1");
  cluster = await connect(node.url, { keyDir: node.client, charters: [node.charter] });
  [plain, ledger] = await Promise.all([cluster.space(), cluster.space("ledger")]);
  remote = await node.web();
  checking = await node.letters();
  http = await remote.space();
  letters = await checking.space();
});

after(async () => {
  cluster?.close();
  remote?.close();
  checking?.close();
  await node?.[Symbol.asyncDispose]();
});

const failing = (code: ErrorCode) => (error: unknown) =>
  error instanceof OleaphError && error.code === code;

for (const kind of ["plain", "ledger", "http", "letters"] as const) {
  const db = () => ({ plain, ledger, http, letters })[kind];

  test(`${kind}: maps read back what a batch wrote`, async () => {
    const batch = new Batch()
      .put(scores, ["alice", 1], 120n)
      .put(scores, ["alice", 2], -5n)
      .put(scores, ["bob", 1], 7n);
    await db().write(batch);
    assert.equal(await db().get(scores, ["alice", 1]), 120n);
    assert.equal(await db().get(scores, ["carol", 1]), undefined);
    const asked: Array<[string, number]> = [["bob", 1], ["carol", 1], ["alice", 2]];
    assert.deepEqual(await db().getMany(scores, asked), [7n, undefined, -5n]);
    const expected = [[["alice", 1], 120n], [["alice", 2], -5n]];
    assert.deepEqual(await db().range(scores, { prefix: ["alice"] }), expected);
    const between = await db().range(scores, { gt: ["alice", 0], lte: ["alice", 2] });
    assert.deepEqual(between, expected);
    assert.deepEqual(await Array.fromAsync(db().scan(scores, { prefix: ["alice"] })), expected);
    assert.deepEqual(await db().range(scores, { reverse: true, limit: 2 }), [
      [["bob", 1], 7n],
      [["alice", 2], -5n],
    ]);
    const first = [[["alice", 1], 120n]];
    assert.deepEqual(await db().range(scores, { prefix: ["alice"], limit: 1 }), first);
    assert.deepEqual(await Array.fromAsync(db().scan(scores, { limit: 1 })), first);
    assert.deepEqual(await db().range(scores, { limit: 0 }), []);
    for (const limit of [-1, 1.5, Number.NaN]) {
      await assert.rejects(db().range(scores, { limit }), RangeError);
    }
    await db().write(new Batch().delete(scores, ["alice", 1]).put(scores, ["alice", 2], 1n));
    assert.deepEqual(await db().getMany(scores, [["alice", 1], ["alice", 2]]), [undefined, 1n]);
  });

  test(`${kind}: one key is written without a batch`, async () => {
    await db().put(notes, "one", "first");
    await db().put(notes, "one", "second");
    assert.equal(await db().get(notes, "one"), "second");
    await assert.rejects(db().insert(notes, "one", "third"), failing("already-exists"));
    await db().delete(notes, "one");
    await db().delete(notes, "one");
    await db().insert(notes, "one", "third");
    assert.equal(await db().get(notes, "one"), "third");
  });

  test(`${kind}: a sum stays where it is told to, and is answered`, async () => {
    const key: [string, number] = ["dave", 1];
    assert.equal(await db().add(scores, key, 10n), 10n);
    assert.equal(await db().add(scores, key, -10n, { min: 0n, max: 100n }), 0n);
    await assert.rejects(db().add(scores, key, -1n, { min: 0n }), failing("out-of-range"));
    assert.equal(await db().add(scores, key, -1n), -1n);
    await assert.rejects(db().add(scores, key, -(1n << 63n)), failing("out-of-range"));
    const visits = defineMap("visits", t.text, t.u8);
    assert.equal(await db().add(visits, "home", 255), 255);
    await assert.rejects(db().add(visits, "home", 1), failing("out-of-range"));
    assert.equal(await db().add(visits, "home", -5), 250);
    await db().put(notes, "word", "no number");
    const words = defineMap("notes", t.text, t.i64);
    await assert.rejects(db().add(words, "word", 1n), failing("not-an-integer"));
  });

  test(`${kind}: a condition that does not hold writes nothing`, async () => {
    const key: [string, number] = ["frank", 1];
    await db().write(new Batch().insert(scores, key, 10n).add(scores, key, 5n));
    assert.equal(await db().get(scores, key), 15n);
    const again = new Batch().put(notes, "frank", "twice").insert(scores, key, 99n);
    await assert.rejects(db().write(again), failing("already-exists"));
    assert.equal(await db().get(notes, "frank"), undefined);
  });

  test(`${kind}: updates made at once all count`, async () => {
    const key: [string, number] = ["erin", 1];
    const raise = () =>
      db().update(scores, key, async (held = 0n) => {
        // Another service may be asked meanwhile.
        await setTimeout(1);
        return held + 1n;
      });
    const raised = await Promise.all(Array.from({ length: 5 }, raise));
    assert.deepEqual(raised.sort(), [1n, 2n, 3n, 4n, 5n]);
    assert.equal(await db().update(scores, key, (held) => held), 5n);
    const forgotten = db().update(scores, key, () => undefined);
    await assert.rejects(forgotten, { name: "TypeError", message: /return the value to keep/ });
    assert.equal(await db().get(scores, key), 5n);
    assert.equal(await db().update(scores, key, () => DELETE), undefined);
    assert.equal(await db().get(scores, key), undefined);
    assert.equal(await db().update(scores, key, (held) => held), undefined);
    assert.equal(await db().update(scores, key, () => DELETE), undefined);
  });

  test(`${kind}: a value that expires is gone, and an update keeps its end`, async () => {
    const codes = defineMap("codes", t.text, t.i64);
    const brief = { expiresIn: 1_999.5 };
    await db().put(codes, "put", 1n, brief);
    await db().insert(codes, "insert", 1n, brief);
    await db().write(new Batch().put(codes, "batch", 1n, brief).add(codes, "batch", 1n));
    await db().put(codes, "lasts", 1n, brief);
    await db().put(codes, "lasts", 2n);
    await db().put(codes, "renewed", 1n, brief);
    await db().update(codes, "renewed", (held) => held, { expiresIn: 60_000 });
    const renewed = await db().getWithExpiry(codes, "renewed");
    const left = renewed?.expiresIn ?? 0;
    assert.ok(renewed?.value === 1n && left > 30_000 && left <= 60_000, `${left} ms are left`);
    assert.deepEqual(await db().getWithExpiry(codes, "lasts"), { value: 2n, expiresIn: undefined });
    assert.equal(await db().getWithExpiry(codes, "none"), undefined);
    await db().put(codes, "updated", 1n, brief);
    assert.equal(await db().update(codes, "updated", (held = 0n) => held + 1n), 2n);
    await db().update(codes, "made", () => 1n);
    const keys = ["put", "insert", "batch", "updated", "lasts", "renewed", "made"];
    assert.deepEqual(await db().getMany(codes, keys), [1n, 1n, 2n, 2n, 2n, 1n, 1n]);
    await node.until(async () => (await db().get(codes, "updated")) === undefined);
    const held = [undefined, undefined, undefined, undefined, 2n, 1n, 1n];
    assert.deepEqual(await db().getMany(codes, keys), held);
    assert.equal(await db().getWithExpiry(codes, "updated"), undefined);
    await db().insert(codes, "insert", 2n);
    for (const expiresIn of [-1, Number.NaN, Number.POSITIVE_INFINITY]) {
      await assert.rejects(db().put(codes, "put", 1n, { expiresIn }), RangeError);
    }
  });

  test(`${kind}: a map holds what JSON can say`, async () => {
    const users = defineMap("users", t.u32, t.json<{ name: string; visits: number }>());
    await db().put(users, 1, { name: "Alice", visits: 0 });
    await db().update(users, 1, (user) => user && { ...user, visits: user.visits + 1 });
    assert.deepEqual(await db().get(users, 1), { name: "Alice", visits: 1 });
  });
}

test("a batch and a range span the shards, one with a condition does not", async () => {
  const [low, high] = [utf8.encode("b-low"), utf8.encode("y-high")];
  await plain.write(
    new Batch().put(everything, low, utf8.encode("1")).put(everything, high, utf8.encode("2")),
  );
  assert.deepEqual(await plain.getMany(everything, [high, low]), [
    utf8.encode("2"),
    utf8.encode("1"),
  ]);
  const between = { gte: low, lte: high };
  const read = await plain.range(everything, between);
  assert.deepEqual(read.at(0), [low, utf8.encode("1")]);
  assert.deepEqual(read.at(-1), [high, utf8.encode("2")]);
  assert.deepEqual(await Array.fromAsync(plain.scan(everything, between)), read);
  const back = await plain.range(everything, { ...between, reverse: true });
  assert.deepEqual(back, read.toReversed());
  const apart = new Batch().delete(everything, low).insert(everything, high, low);
  await assert.rejects(plain.write(apart), failing("cross-shard"));
});

test("a scan comes a page at a time, however many there are", async () => {
  const pages = defineMap("pages", t.u32, t.bytes);
  const body = new Uint8Array(100_000).fill(1);
  for (let first = 0; first < 30; first += 10) {
    const batch = new Batch();
    for (let at = first; at < first + 10; at += 1) batch.put(pages, at, body);
    await plain.write(batch);
  }
  const scanned = async (options: { reverse?: boolean; limit?: number }) => {
    const seen: number[] = [];
    for await (const [at, held] of plain.scan(pages, options)) {
      assert.equal(held.length, body.length);
      seen.push(at);
    }
    return seen;
  };
  const all = Array.from({ length: 30 }, (_, at) => at);
  assert.deepEqual(await scanned({}), all);
  assert.deepEqual(await scanned({ reverse: true }), all.toReversed());
  assert.deepEqual(await scanned({ reverse: true, limit: 25 }), all.toReversed().slice(0, 25));
});

test("a space made after the client joined is found", async () => {
  await node.ask("space later cft", "ok");
  const later = await cluster.space("later");
  await later.put(notes, "first", "here");
  assert.equal(await later.get(notes, "first"), "here");
  assert.equal(await plain.get(notes, "first"), undefined);
});

test("a key may be written over as soon as the call is made", async () => {
  const key = utf8.encode("n-reused");
  const value = utf8.encode("kept");
  const batch = new Batch().put(everything, key, value);
  const written = plain.write(batch);
  // The bytes it was gathered in, which are not the program's to see.
  (batch as unknown as { frame: Uint8Array }).frame.fill(0xff);
  await written;
  const read = await plain.get(everything, utf8.encode("n-reused"));
  assert.deepEqual(read, value);
  assert.equal(read?.constructor, Uint8Array);
});

test("what cannot be reached says why", async () => {
  await assert.rejects(cluster.space("nowhere"), failing("space-not-found"));
  await assert.rejects(cluster.space("no name"), failing("invalid-argument"));
  const { client: keyDir, url, charter } = node;
  const refused = (message: RegExp) => ({ code: "invalid-argument", message });
  await assert.rejects(connect("nobody", { keyDir }), refused(/^the URL of a cluster starts with `oleaph:/));
  await assert.rejects(connect(undefined, { keyDir }), refused(/^no URL was given: .* or set OLEAPH_URL$/));
  await assert.rejects(connect(url), refused(/^the client has no key: .* or set OLEAPH_KEY$/));
  await assert.rejects(connect(url, { key: "mine" }), refused(/`oleaph_sk_`/));
  await assert.rejects(connect(url, { keyDir, charters: ["/none"] }), failing("invalid-argument"));
  // The charter names a node to start from.
  (await connect(undefined, { keyDir, charters: [charter] })).close();
  const brief = await connect(url, { keyDir });
  // The node records the spaces of its charters soon after it starts.
  await node.until(async () => {
    const code = await brief.space("ledger").catch((error: OleaphError) => error.code);
    return code !== "space-not-found";
  });
  await assert.rejects(brief.space("ledger"), failing("missing-charter"));
  const left = await brief.space();
  assert.deepEqual(await left.get(everything, utf8.encode("started")), utf8.encode("yes"));
  const begun = left.get(everything, utf8.encode("started"));
  brief[Symbol.dispose]();
  assert.deepEqual(await begun, utf8.encode("yes"));
  await assert.rejects(left.get(everything, utf8.encode("started")), failing("closed"));
});

test("a node that does not go by the keys given is told from one that is not there", async () => {
  const { client: keyDir, url, charter } = node;
  const { key } = generateKey();
  const turned = { code: "unauthenticated", message: /^the node at .* does not let this client's key in$/ };
  await assert.rejects(connect(url, { key }), turned);
  // A client that starts from a charter hears of it once it reads.
  const chartered = await connect(undefined, { key, charters: [charter] });
  const space = await chartered.space("ledger");
  await assert.rejects(space.get(notes, "one"), turned);
  chartered.close();
  const [, address] = url.split("@");
  await assert.rejects(connect(`oleaph://2vxsx-fae@${address}`, { keyDir }), failing("unauthenticated"));
  await assert.rejects(connect(url.replace(/:\d+$/, ":1"), { keyDir }), failing("unavailable"));
  // One node that is there is enough.
  const [, id] = /^oleaph:\/\/(.*)@/.exec(url) ?? [];
  const either = await connect(`${url.replace(/:\d+$/, ":1")},${id}@${address}`, { keyDir });
  either.close();
});

test("a program goes by its environment", async () => {
  const key = secretOf(node.client);
  assert.equal(publicKey({ key }), publicKey({ keyDir: node.client }));
  process.env["OLEAPH_URL"] = `${node.url}/ledger`;
  process.env["OLEAPH_KEY"] = key;
  try {
    assert.equal(publicKey(), publicKey({ key }));
    const joined = await connect(undefined, { charters: [node.charter] });
    const named = ["ledger", "default"].map((name) => joined.space(name));
    const [usual, same, other] = await Promise.all([joined.space(), ...named]);
    await usual.put(notes, "environment", "the URL's space");
    // Another client may read the space as it was a moment before.
    assert.equal(await same?.get(notes, "environment"), "the URL's space");
    assert.equal(await other?.get(notes, "environment"), undefined);
    joined.close();
  } finally {
    delete process.env["OLEAPH_URL"];
    delete process.env["OLEAPH_KEY"];
  }
});

test("a key made is known by its public half", () => {
  const { key, publicKey: shown } = generateKey();
  assert.match(key, /^oleaph_sk_[0-9a-f]{64}$/);
  assert.equal(publicKey({ key }), shown);
  assert.notEqual(generateKey().key, key);
});
