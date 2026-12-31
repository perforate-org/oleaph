import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import { type Cluster, connect, OleaphError, principalOf, type Space, t } from "../ts/index.ts";
import { Node } from "./node.ts";

let node: Node;
let cluster: Cluster;
let db: Space;

before(async () => {
  node = await Node.start();
  cluster = await connect(node.url, { keyDir: node.client, charters: [node.charter] });
  db = await cluster.space();
});

after(async () => {
  cluster?.close();
  await node?.[Symbol.asyncDispose]();
});

const failing = (code: string) => (error: unknown) =>
  error instanceof OleaphError && error.code === code;

const TITLES = "MATCH (p:Post) RETURN p.title AS title ORDER BY title";

test("a user goes by the principal that is made of their id", () => {
  const alice = principalOf("alice");
  assert.equal(alice, principalOf("alice"));
  assert.notEqual(alice, principalOf("bob"));
  assert.match(alice, /^([a-z2-7]{5}-){10}[a-z2-7]{3}$/);
  assert.throws(() => db.forUser("alice"), failing("invalid-argument"));
});

test("a user sees and changes what they were granted", async () => {
  const [alice, bob] = [principalOf("alice"), principalOf("bob")];
  for (const [title, owner, open] of [
    ["plans", alice, false],
    ["news", alice, true],
    ["diary", bob, false],
  ] as const) {
    await db.gql("INSERT (:Post {title: $title, owner: $owner, open: $open})", { title, owner, open });
  }
  const titles = async (shown: { gql: Space["gql"] }) =>
    (await shown.gql(TITLES)).rows.map((row) => row["title"]);
  const all = ["diary", "news", "plans"];
  assert.deepEqual(await titles(db.forUser(null)), all, "nothing was granted yet");
  await assert.rejects(db.forUser(alice).gql("INSERT (:Post)"), failing("rejected"));

  for (const granted of [
    "MATCH ON GRAPH CURRENT_GRAPH NODES Post FOR (p:Post) WHERE p.open = true",
    "MATCH ON GRAPH CURRENT_GRAPH NODES Post FOR (p:Post) WHERE p.owner = MSG_CALLER()",
    "READ ON GRAPH CURRENT_GRAPH NODES Post {title}",
    "UPDATE ON GRAPH CURRENT_GRAPH NODES Post {title} FOR (p:Post) WHERE p.owner = MSG_CALLER()",
  ]) {
    await db.gql(`GRANT ${granted} TO PUBLIC`);
  }
  assert.deepEqual(await titles(db), all, "the program sees all");
  assert.deepEqual(await titles(db.forUser(alice)), ["news", "plans"]);
  assert.deepEqual(await titles(db.forUser(bob)), ["diary", "news"]);
  assert.deepEqual(await titles(db.forUser(null)), ["news"]);

  // Every way to ask, and every way to choose a part, keeps to it.
  const { rows } = await db.forUser(alice).sql("SELECT title FROM post ORDER BY title");
  assert.deepEqual(rows, [{ title: "news" }, { title: "plans" }]);
  const { graph } = db.forUser(alice);
  assert.deepEqual(await titles(graph.snapshot()), ["news", "plans"]);
  const closed = graph.subGraph({ nodes: { Post: { open: false } } });
  assert.deepEqual(await titles(closed), ["plans"]);
  assert.deepEqual(await titles(closed.snapshot()), ["plans"]);
  const found = await db.gql("MATCH (p:Post {title: 'diary'}) RETURN p");
  const [diary] = found.as({ p: t.node }).map(({ p }) => p.id);
  assert.equal(await graph.getNode(diary!), undefined);
  assert.notEqual(await db.forUser(bob).graph.getNode(diary!), undefined);

  const renamed = "MATCH (p:Post {title: $from}) SET p.title = $to";
  await db.forUser(alice).gql(renamed, { from: "plans", to: "old plans" });
  await db.forUser(alice).gql(renamed, { from: "diary", to: "mine" });
  await assert.rejects(
    db.forUser(bob).gql(renamed, { from: "news", to: "mine" }),
    failing("rejected"),
  );
  assert.deepEqual(await titles(db), ["diary", "news", "old plans"]);
});

test("users read a Byzantine fault tolerant space, and change it through apps alone", async () => {
  const ledger = await cluster.space("ledger");
  await ledger.gql("INSERT (:Post {title: 'news', owner: $owner})", { owner: principalOf("alice") });
  await ledger.gql(
    "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Post FOR (p:Post) WHERE p.owner = MSG_CALLER() TO PUBLIC",
  );
  await ledger.gql("GRANT READ ON GRAPH CURRENT_GRAPH NODES Post {title} TO PUBLIC");
  const alice = ledger.forUser(principalOf("alice"));
  assert.deepEqual((await alice.gql(TITLES)).rows, [{ title: "news" }]);
  assert.deepEqual((await ledger.forUser(null).gql(TITLES)).rows, []);
  await assert.rejects(alice.gql("INSERT (:Post)"), failing("rejected"));
});
