import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import {
  Batch,
  Change,
  type Cluster,
  type Code,
  connect,
  Guarded,
  keys,
  Map,
  type Namespace,
  OleaphError,
  values,
} from "../ts/index.ts";
import { Node } from "./node.ts";

const scores = Map.named("scores", keys.tuple(keys.text, keys.u32), values.i64);
const notes = Map.named("notes", keys.text, values.text);
const everything = Map.whole(keys.raw, values.bytes);
const utf8 = new TextEncoder();

let node: Node;
let cluster: Cluster;
/** A crash fault tolerant namespace split at `m`, and a Byzantine one. */
let plain: Namespace;
let ledger: Namespace;

before(async () => {
  node = await Node.start();
  await node.ask("split m", "ok: s1");
  cluster = await connect({ dir: node.client, peers: [node.peer], charters: [node.charter] });
  [plain, ledger] = await Promise.all([cluster.namespace(), cluster.namespace("ledger")]);
});

after(async () => {
  cluster?.close();
  await node?.[Symbol.asyncDispose]();
});

const failing = (code: Code) => (error: unknown) =>
  error instanceof OleaphError && error.code === code;

for (const kind of ["plain", "ledger"] as const) {
  const db = () => (kind === "plain" ? plain : ledger);

  test(`${kind}: maps read back what a batch wrote`, async () => {
    const batch = new Batch()
      .put(scores, ["alice", 1], 120n)
      .put(scores, ["alice", 2], -5n)
      .put(scores, ["bob", 1], 7n);
    await db().write(batch);
    assert.equal(await db().get(scores, ["alice", 1]), 120n);
    assert.equal(await db().get(scores, ["carol", 1]), undefined);
    const asked: Array<[string, number]> = [["bob", 1], ["carol", 1], ["alice", 2]];
    assert.deepEqual(await db().getAll(scores, asked), [7n, undefined, -5n]);
    const alice = {
      from: { key: ["alice", 0] as [string, number], inclusive: true },
      to: { key: ["bob", 0] as [string, number], inclusive: false },
    };
    const expected = [[["alice", 1], 120n], [["alice", 2], -5n]];
    assert.deepEqual(await db().range(scores, alice), expected);
    assert.deepEqual(await Array.fromAsync(db().entries(scores, alice)), expected);
    await db().write(new Batch().remove(scores, ["alice", 1]));
    assert.equal(await db().get(scores, ["alice", 1]), undefined);
  });

  test(`${kind}: a condition that does not hold writes nothing`, async () => {
    const key: [string, number] = ["dave", 1];
    await db().run(new Guarded().insert(scores, key, 10n));
    const again = new Guarded().put(notes, "dave", "twice").insert(scores, key, 99n);
    await assert.rejects(db().run(again), failing("taken"));
    assert.equal(await db().get(notes, "dave"), undefined);
    const within = { least: 0n, most: 100n };
    await db().run(new Guarded().addWithin(scores, key, -10n, within));
    const overspent = new Guarded().addWithin(scores, key, -1n, within);
    await assert.rejects(db().run(overspent), failing("out-of-bounds"));
    await db().run(new Guarded().add(scores, key, 3n));
    assert.equal(await db().get(scores, key), 3n);
    await db().write(new Batch().put(notes, "word", "no number"));
    const words = Map.named("notes", keys.text, values.i64);
    const counted = db().run(new Guarded().add(words, "word", 1n));
    await assert.rejects(counted, failing("not-an-integer"));
  });

  test(`${kind}: changes made at once all count`, async () => {
    const key: [string, number] = ["erin", 1];
    const raise = async () => {
      const next = await db().change(scores, key, async (held = 0n) => {
        // Another service may be asked meanwhile.
        await new Promise((resolve) => setTimeout(resolve, 1));
        return Change.put(held + 1n, held + 1n);
      });
      return next;
    };
    const raised = await Promise.all(Array.from({ length: 5 }, raise));
    assert.deepEqual(raised.sort(), [1n, 2n, 3n, 4n, 5n]);
    assert.equal(await db().change(scores, key, (held) => Change.keep(held)), 5n);
    await db().change(scores, key, () => Change.remove());
    assert.equal(await db().get(scores, key), undefined);
  });
}

test("a batch and a range span the shards, a guarded batch does not", async () => {
  const [low, high] = [utf8.encode("b-low"), utf8.encode("y-high")];
  await plain.write(
    new Batch().put(everything, low, utf8.encode("1")).put(everything, high, utf8.encode("2")),
  );
  assert.deepEqual(await plain.getAll(everything, [high, low]), [
    utf8.encode("2"),
    utf8.encode("1"),
  ]);
  const between = {
    from: { key: low, inclusive: true },
    to: { key: high, inclusive: true },
  };
  const read = await plain.range(everything, between);
  assert.deepEqual(read.at(0), [low, utf8.encode("1")]);
  assert.deepEqual(read.at(-1), [high, utf8.encode("2")]);
  assert.deepEqual(await Array.fromAsync(plain.entries(everything, between)), read);
  const apart = new Guarded().remove(everything, low).remove(everything, high);
  await assert.rejects(plain.run(apart), failing("scattered"));
});

test("entries come a page at a time, however many there are", async () => {
  const pages = Map.named("pages", keys.u32, values.bytes);
  const body = new Uint8Array(100_000).fill(1);
  for (let first = 0; first < 30; first += 10) {
    const batch = new Batch();
    for (let at = first; at < first + 10; at += 1) batch.put(pages, at, body);
    await plain.write(batch);
  }
  const seen: number[] = [];
  for await (const [at, held] of plain.entries(pages)) {
    assert.equal(held.length, body.length);
    seen.push(at);
  }
  assert.deepEqual(seen, Array.from({ length: 30 }, (_, at) => at));
});

test("a namespace made after the client joined is found", async () => {
  await node.ask("namespace later cft", "ok");
  const later = await cluster.namespace("later");
  await later.write(new Batch().put(notes, "first", "here"));
  assert.equal(await later.get(notes, "first"), "here");
  assert.equal(await plain.get(notes, "first"), undefined);
});

test("a key may be written over as soon as the call is made", async () => {
  const key = utf8.encode("n-reused");
  const value = utf8.encode("kept");
  const batch = new Batch().put(everything, key, value);
  const written = plain.write(batch);
  batch.frame.fill(0xff);
  await written;
  const read = await plain.get(everything, utf8.encode("n-reused"));
  assert.deepEqual(read, value);
  assert.equal(read?.constructor, Uint8Array);
});

test("what cannot be reached says why", async () => {
  await assert.rejects(cluster.namespace("nowhere"), failing("no-namespace"));
  await assert.rejects(cluster.namespace("no name"), failing("invalid"));
  const { client: dir, peer } = node;
  await assert.rejects(connect({ dir, peers: ["nobody"] }), failing("invalid"));
  await assert.rejects(connect({ dir, peers: [peer], charters: ["/none"] }), failing("invalid"));
  const brief = await connect({ dir, peers: [peer] });
  // The node records the namespaces of its charters soon after it starts.
  await node.until(async () => {
    const code = await brief.namespace("ledger").catch((error: OleaphError) => error.code);
    return code !== "no-namespace";
  });
  await assert.rejects(brief.namespace("ledger"), failing("unanchored"));
  const left = await brief.namespace();
  assert.deepEqual(await left.get(everything, utf8.encode("started")), utf8.encode("yes"));
  const begun = left.get(everything, utf8.encode("started"));
  brief[Symbol.dispose]();
  assert.deepEqual(await begun, utf8.encode("yes"));
  await assert.rejects(left.get(everything, utf8.encode("started")), failing("closed"));
});
