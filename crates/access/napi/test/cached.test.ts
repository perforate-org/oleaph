import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { setTimeout } from "node:timers/promises";

import { type Cluster, connect, type ConnectOptions, defineMap, OleaphError, type Space, t } from "../ts/index.ts";
import { Node } from "./node.ts";

const users = defineMap("cached-users", t.text, t.text);
const counts = defineMap("cached-counts", t.text, t.u32);

let node: Node;
let mine: Cluster;
let other: Cluster;

before(async () => {
  node = await Node.start();
  await node.ask("split m", "ok: s1");
  [mine, other] = await Promise.all([join(), join()]);
});

after(async () => {
  mine?.close();
  other?.close();
  await node?.[Symbol.asyncDispose]();
});

const join = (options: Pick<ConnectOptions, "cacheBytes"> = {}) =>
  connect(node.url, { keyDir: node.client, charters: [node.charter], ...options });

/** Waits until `read` comes to `value`: how long that took, in milliseconds. */
async function until<T>(read: () => Promise<T>, value: T): Promise<number> {
  const began = performance.now();
  while ((await read()) !== value) {
    assert.ok(performance.now() - began < 5000, "it never came");
    await setTimeout(1);
  }
  return performance.now() - began;
}

/** How many of `count` reads by `read` a node was not asked for. */
async function copies(read: () => Promise<unknown>, count = 50): Promise<number> {
  let quick = 0;
  for (let at = 0; at < count; at++) {
    // A copy is there within the turn of the event loop that asks for it.
    let isThere = false;
    const asked = read().then(() => (isThere = true));
    await new Promise(setImmediate);
    quick += isThere ? 1 : 0;
    await asked;
  }
  return quick;
}

/**
 * Waits until there is a copy of what `read` reads. What was written just before may be read and
 * not copied: its write may not have settled yet.
 */
const copied = (read: () => Promise<unknown>) => until(() => copies(read, 1), 1);

for (const name of ["default", "ledger"]) {
  const both = async (): Promise<[Space, Space]> =>
    Promise.all([mine.space(name), other.space(name)]);

  test(`${name}: a copy is there until somebody else writes the key`, async () => {
    const [db, elsewhere] = await both();
    await elsewhere.put(users, "alice", "a");
    assert.equal(await db.cached.get(users, "alice"), "a");
    assert.equal(await db.cached.get(users, "zoe"), undefined);
    await copied(() => db.cached.get(users, "alice"));
    assert.equal(await copies(() => db.cached.get(users, "alice")), 50);
    assert.equal(await copies(() => db.cached.get(users, "zoe")), 50);
    await elsewhere.put(users, "alice", "b");
    await until(() => db.cached.get(users, "alice"), "b");
    await elsewhere.put(users, "zoe", "z");
    await until(() => db.cached.get(users, "zoe"), "z");
    assert.deepEqual(await db.cached.getMany(users, ["zoe", "alice", "none"]), ["z", "b", undefined]);
  });

  test(`${name}: a program reads what it wrote at once`, async () => {
    const [db] = await both();
    for (let count = 1; count <= 20; count++) {
      await db.put(counts, "n", count);
      assert.equal(await db.cached.get(counts, "n"), count);
      await db.update(counts, "n", (held = 0) => held + 100);
      assert.equal(await db.cached.get(counts, "n"), count + 100);
      await db.transact(async (tx) => {
        await tx.get(counts, "n");
        tx.put(counts, "n", count + 200);
      });
      assert.equal(await db.cached.get(counts, "n"), count + 200);
    }
  });
}

test("copies that do not have room go", async () => {
  const small = await join({ cacheBytes: 8 * 1024 });
  const db = await small.space();
  const keys = Array.from({ length: 20 }, (_, at) => `room-${at}`);
  await db.cached.getMany(users, keys);
  let there = 0;
  // One at a time: of many at once, some are answered by the node within the turn.
  for (const key of keys) there += await copies(() => db.cached.get(users, key), 1);
  assert.ok(there <= 8, `${there} copies had room`);
  await db.cached.get(users, "often");
  assert.equal(await copies(() => db.cached.get(users, "often")), 50);
  small.close();
});

test("nothing is read once the cluster is closed, or the call given up", async () => {
  const cluster = await join();
  const db = await cluster.space();
  await db.cached.get(users, "alice");
  await assert.rejects(
    db.cached.get(users, "alice", { signal: AbortSignal.abort() }),
    { name: "AbortError" },
  );
  cluster.close();
  await assert.rejects(
    db.cached.get(users, "alice"),
    (error) => error instanceof OleaphError && error.code === "closed",
  );
});
