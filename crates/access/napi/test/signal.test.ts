import assert from "node:assert/strict";
import { getEventListeners } from "node:events";
import { after, before, test } from "node:test";
import { setTimeout } from "node:timers/promises";

import { Batch, type Cluster, connect, defineMap, type Space, t } from "../ts/index.ts";
import { Node } from "./node.ts";

const notes = defineMap("notes", t.text, t.text);

let node: Node;
let cluster: Cluster;
let db: Space;

before(async () => {
  node = await Node.start();
  cluster = await connect(node.url, { keyDir: node.client });
  db = await cluster.space();
});

after(async () => {
  cluster?.close();
  await node?.[Symbol.asyncDispose]();
});

/** What each kind of call does, given a signal. */
const calls: Record<string, (signal: AbortSignal) => Promise<unknown>> = {
  space: (signal) => cluster.space("default", { signal }),
  get: (signal) => db.get(notes, "a", { signal }),
  getMany: (signal) => db.getMany(notes, ["a"], { signal }),
  range: (signal) => db.range(notes, { limit: 1, signal }),
  scan: (signal) => Array.fromAsync(db.scan(notes, { signal })),
  put: (signal) => db.put(notes, "b", "", { signal }),
  delete: (signal) => db.delete(notes, "b", { signal }),
  write: (signal) => db.write(new Batch().put(notes, "b", ""), { signal }),
  update: (signal) => db.update(notes, "b", () => "", { signal }),
  transact: (signal) => db.transact((tx) => tx.get(notes, "a"), { signal }),
  gql: (signal) => db.gql("MATCH (n) RETURN n", {}, { signal }),
  sql: (signal) => db.sql("SELECT 1 AS one", [], { signal }),
  addNode: (signal) => db.graph.addNode({}, { signal }),
  snapshot: (signal) => db.graph.snapshot().gql("MATCH (n) RETURN n", {}, { signal }),
};

for (const [name, call] of Object.entries(calls)) {
  test(`${name} is given up when its signal aborts`, async () => {
    const enough = new Error("enough");
    await assert.rejects(call(AbortSignal.abort(enough)), enough);

    const controller = new AbortController();
    const called = call(controller.signal);
    controller.abort(enough);
    await assert.rejects(called, enough);

    const { signal } = new AbortController();
    await call(signal);
    assert.equal(getEventListeners(signal, "abort").length, 0, "it listens no more");
  });
}

test("a signal that aborted before a write leaves nothing written", async () => {
  await assert.rejects(db.put(notes, "never", "", { signal: AbortSignal.abort() }), {
    name: "AbortError",
  });
  assert.equal(await db.get(notes, "never"), undefined);
});

test("a transaction out of time writes nothing", async () => {
  const slow = db.transact(
    async (tx) => {
      tx.put(notes, "late", "");
      await setTimeout(50);
      await tx.get(notes, "late");
    },
    { signal: AbortSignal.timeout(10) },
  );
  await assert.rejects(slow, { name: "TimeoutError" });
  await setTimeout(100);
  assert.equal(await db.get(notes, "late"), undefined);
  const unread = db.transact(
    async (tx) => {
      tx.put(notes, "late", "");
      await setTimeout(50);
    },
    { signal: AbortSignal.timeout(10) },
  );
  const began = performance.now();
  await assert.rejects(unread, { name: "TimeoutError" }, "nor without a read");
  assert.ok(performance.now() - began < 40, "it does not wait for the function");
  await setTimeout(100);
  assert.equal(await db.get(notes, "late"), undefined);
});

test("joining is given up in time", async () => {
  // Nothing answers there.
  const nowhere = node.url.replace(/@.*/, "@127.0.0.1:9");
  const began = performance.now();
  const joining = connect(nowhere, { keyDir: node.client, signal: AbortSignal.timeout(50) });
  await assert.rejects(joining, { name: "TimeoutError" });
  assert.ok(performance.now() - began < 1000);
});
