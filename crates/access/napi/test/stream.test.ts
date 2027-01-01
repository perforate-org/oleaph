import assert from "node:assert/strict";
import { after, before, test } from "node:test";

import { type Cluster, connect, OleaphError, principalOf, type Space, t } from "../ts/index.ts";
import { Node } from "./node.ts";

let node: Node;
let cluster: Cluster;
let db: Space;

/** More than come at once. */
const MANY = 5000;

before(async () => {
  node = await Node.start();
  cluster = await connect(node.url, { keyDir: node.client, charters: [node.charter] });
  db = await cluster.space();
  const all = Array.from({ length: MANY }, (_, n) => n);
  await db.gql("FOR n IN $all INSERT (:Item {n: n, name: 'item ' || CAST(n AS STRING)})", { all });
});

after(async () => {
  cluster?.close();
  await node?.[Symbol.asyncDispose]();
});

const failing = (code: string) => (error: unknown) =>
  error instanceof OleaphError && error.code === code;

const SORTED = "MATCH (i:Item) RETURN i.n AS n, i.name AS name ORDER BY n";

test("rows come in the order of the query, all of one moment", async () => {
  const rows: unknown[] = [];
  for await (const row of db.stream.gql(SORTED)) {
    if (rows.length === 0) {
      await db.gql("INSERT (:Item {n: -1, name: 'late'})");
    }
    rows.push(row);
  }
  await db.gql("MATCH (i:Item) WHERE i.n < 0 DELETE i");
  assert.equal(rows.length, MANY);
  assert.deepEqual(rows[0], { n: 0n, name: "item 0" });
  assert.deepEqual(rows.at(-1), { n: BigInt(MANY - 1), name: `item ${MANY - 1}` });
});

test("rows come of a Byzantine fault tolerant space as well", async () => {
  const ledger = await cluster.space("ledger");
  const all = Array.from({ length: 600 }, (_, n) => n);
  await ledger.gql("FOR n IN $all INSERT (:Entry {n: n})", { all });
  const entries = ledger.stream.gql("MATCH (e:Entry) RETURN e.n AS n ORDER BY n");
  const rows = await Array.fromAsync(entries.as({ n: t.number }));
  assert.deepEqual(rows.map(({ n }) => n), all);
});

test("rows come typed, of SQL, and as often as they are asked for", async () => {
  const items = db.stream
    .sql("SELECT n, name FROM item WHERE n < $1 ORDER BY n", [3])
    .as({ n: t.number, name: t.text });
  for (const _ of [1, 2]) {
    const rows = await Array.fromAsync(items);
    const names: string[] = rows.map(({ name }) => name);
    assert.deepEqual(names, ["item 0", "item 1", "item 2"]);
  }
  const wrong = db.stream.gql(SORTED).as({ n: t.text });
  await assert.rejects(Array.fromAsync(wrong), { name: "DecodeError" });
  assert.deepEqual(await Array.fromAsync(db.stream.gql("MATCH (n:Nothing) RETURN n")), []);
});

test("a loop ends early, and by a signal", async () => {
  for await (const { n } of db.stream.gql(SORTED)) {
    if (n === 10n) break;
  }
  const abort = new AbortController();
  const read = async () => {
    for await (const _ of db.stream.gql(SORTED, {}, { signal: abort.signal })) {
      abort.abort();
    }
  };
  await assert.rejects(read(), { name: "AbortError" });
});

test("what cannot be asked fails as the loop begins", async () => {
  const all = (query: string) => Array.fromAsync(db.stream.gql(query));
  await assert.rejects(all("INSERT (:Item)"), failing("invalid-argument"));
  await assert.rejects(all("MATCH"), failing("invalid-argument"));
});

test("a user is told the rows that they may see", async () => {
  await db.gql("INSERT (:Post {title: 'news', open: true}), (:Post {title: 'plans', open: false})");
  await db.gql("GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Post FOR (p:Post) WHERE p.open = true TO PUBLIC");
  await db.gql("GRANT READ ON GRAPH CURRENT_GRAPH NODES Post {title} TO PUBLIC");
  const theirs = db.forUser(principalOf("alice")).stream;
  const rows = await Array.fromAsync(theirs.gql("MATCH (p:Post) RETURN p.title AS title"));
  assert.deepEqual(rows, [{ title: "news" }]);
});
