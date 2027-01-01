import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { setTimeout } from "node:timers/promises";

import {
  Batch,
  type Cluster,
  connect,
  defineMap,
  type Live,
  OleaphError,
  principalOf,
  type Space,
  t,
} from "../ts/index.ts";
import { Node } from "./node.ts";

const scores = defineMap("scores", t.text, t.u32);
const shelves = defineMap("shelves", t.text, t.u32);
const rooms = defineMap("rooms", t.text, t.text);

let node: Node;
let cluster: Cluster;
/** The same over HTTP, whose space is one of its own. */
let remote: Cluster;
/** The same, which checks itself what the node says. */
let checking: Cluster;
const spaces: Partial<Record<"plain" | "ledger" | "http" | "letters", Space>> = {};

before(async () => {
  node = await Node.start();
  await node.ask("split m", "ok: s1");
  cluster = await join();
  [spaces.plain, spaces.ledger] = await Promise.all([cluster.space(), cluster.space("ledger")]);
  remote = await node.web();
  checking = await node.letters();
  spaces.http = await remote.space();
  spaces.letters = await checking.space();
});

after(async () => {
  cluster?.close();
  remote?.close();
  checking?.close();
  await node?.[Symbol.asyncDispose]();
});

const join = () => connect(node.url, { keyDir: node.client, charters: [node.charter] });
const failing = (code: string) => (error: unknown) =>
  error instanceof OleaphError && error.code === code;

/** What `live` tells next. */
function following<T>(live: Live<T>): () => Promise<T> {
  const told = live[Symbol.asyncIterator]();
  return async () => {
    const { done, value } = await told.next();
    assert.ok(!done);
    return value;
  };
}

for (const kind of ["plain", "ledger", "http", "letters"] as const) {
  const db = () => spaces[kind] as Space;

  test(`${kind}: a loop is told each answer that is another`, async () => {
    const told: Array<number | undefined> = [];
    for await (const score of db().live.get(scores, "alice")) {
      told.push(score);
      if (score === 2) break;
      await db().put(scores, "alice", (score ?? 0) + 1);
    }
    assert.deepEqual(told, [undefined, 1, 2]);
  });

  test(`${kind}: answers told together are of one moment`, async () => {
    const both = db().live.all([
      db().live.getMany(rooms, ["a", "z"]),
      db().live.all([db().live.range(rooms, { gte: "b", reverse: true, limit: 2 })]),
    ]);
    const next = following(both);
    assert.deepEqual(await next(), [[undefined, undefined], [[]]]);
    await db().write(new Batch().put(rooms, "a", "attic").put(rooms, "b", "bath").put(rooms, "z", "zoo"));
    const lower = [["z", "zoo"], ["b", "bath"]];
    assert.deepEqual(await next(), [["attic", "zoo"], [lower]]);
  });

  test(`${kind}: a query is followed`, async () => {
    const next = following(db().live.gql("MATCH (o:Order) WHERE o.n > $n RETURN o.n AS n", { n: 1 }));
    assert.deepEqual((await next()).rows, []);
    await db().gql("INSERT (:Order {n: 1}), (:Order {n: 2})");
    assert.deepEqual((await next()).rows, [{ n: 2n }]);
    const table = db().live.sql('SELECT n FROM "Order" WHERE n > $1', [1]);
    assert.deepEqual((await following(table)()).rows, [{ n: 2n }]);
  });

  test(`${kind}: what became of each row is told`, async () => {
    const cups = db().live.gql("MATCH (c:Cup) RETURN c.id AS id, c.n AS n ORDER BY n");
    const next = following(cups.as({ id: t.text, n: t.number }).changes("id"));
    assert.deepEqual(await next(), { rows: [], changes: [] });
    await db().gql("INSERT (:Cup {id: 'a', n: 1}), (:Cup {id: 'b', n: 2}), (:Cup {id: 'c', n: 3})");
    const first = await next();
    const [a, b, c] = [{ id: "a", n: 1 }, { id: "b", n: 2 }, { id: "c", n: 3 }];
    const added = [a, b, c].map((row) => ({ type: "added", row }));
    assert.deepEqual(first, { rows: [a, b, c], changes: added });
    await db().gql("MATCH (c:Cup) WHERE c.id = 'a' SET c.n = 9");
    const second = await next();
    const larger = { id: "a", n: 9 };
    const modified = [{ type: "modified", row: larger, before: a }];
    assert.deepEqual(second, { rows: [b, c, larger], changes: modified });
    assert.equal(second.rows[0], first.rows[1], "a row that is as before is the same object");
    await db().gql("MATCH (c:Cup) WHERE c.id = 'b' DELETE c");
    assert.deepEqual(await next(), { rows: [c, larger], changes: [{ type: "removed", row: b }] });
  });

  test(`${kind}: what became of each entry is told`, async () => {
    const next = following(db().live.range(shelves, { lt: "m" }).changes());
    assert.deepEqual(await next(), { rows: [], changes: [] });
    await db().write(new Batch().put(shelves, "a", 1).put(shelves, "b", 1));
    const added = (["a", "b"] as const).map((key) => ({ type: "added", row: [key, 1] }));
    assert.deepEqual((await next()).changes, added);
    await db().write(new Batch().delete(shelves, "a").put(shelves, "b", 2).put(shelves, "c", 1));
    assert.deepEqual(await next(), {
      rows: [["b", 2], ["c", 1]],
      changes: [
        { type: "removed", row: ["a", 1] },
        { type: "modified", row: ["b", 2], before: ["b", 1] },
        { type: "added", row: ["c", 1] },
      ],
    });
  });
}

test("without a key a row with another value is another row", async () => {
  const db = spaces.plain as Space;
  await db.gql("INSERT (:Jar {n: 1}), (:Jar {n: 2})");
  const jars = db.live.gql("MATCH (j:Jar) RETURN j.n AS n ORDER BY n");
  const next = following(db.live.all([jars.changes(), jars, db.live.get(scores, "jar")]));
  const [, before] = await next();
  await db.put(scores, "jar", 1);
  const [still, same] = await next();
  assert.deepEqual(still.changes, [], "another answer of the three changed");
  assert.equal(same, before);
  await db.gql("MATCH (j:Jar {n: 1}) SET j.n = 3");
  const [{ changes }] = await next();
  const became = [{ type: "removed", row: { n: 1n } }, { type: "added", row: { n: 3n } }];
  assert.deepEqual(changes, became);
});

test("a key that is no column is refused", async () => {
  const jars = (spaces.plain as Space).live.gql("MATCH (j:Jar) RETURN j.n AS n");
  await assert.rejects(following(jars.changes("id"))(), /there is no id/);
});

test("a slow loop is told the newest answer, and none that is the same", async () => {
  const db = spaces.plain as Space;
  await db.put(scores, "bob", 0);
  const next = following(db.live.get(scores, "bob"));
  assert.equal(await next(), 0);
  for (const score of [1, 2, 3]) {
    await db.put(scores, "bob", score);
  }
  await setTimeout(200);
  assert.equal(await next(), 3);
  await db.put(scores, "bob", 3);
  const later = next();
  assert.equal(await Promise.race([later, setTimeout(300, "nothing")]), "nothing");
  await db.put(scores, "bob", 4);
  assert.equal(await later, 4);
});

test("an answer that did not change is the same object as before", async () => {
  const db = spaces.plain as Space;
  const next = following(db.live.all([db.live.range(rooms), db.live.get(scores, "carol")]));
  const [before] = await next();
  await db.put(scores, "carol", 1);
  const [after, score] = await next();
  assert.equal(after, before);
  assert.equal(score, 1);
});

test("a live answer may be followed by several loops, and nothing be asked for", async () => {
  const db = spaces.plain as Space;
  const live = db.live.range(rooms, { gte: "x", lt: "a" });
  assert.deepEqual(await following(live)(), []);
  assert.deepEqual(await following(live)(), []);
});

test("a user follows what they may see, until they may not", async () => {
  const db = spaces.plain as Space;
  const alice = principalOf("alice");
  await db.gql("INSERT (:Post {title: 'news'})");
  await db.gql("GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Post TO PUBLIC");
  const titles = "MATCH (p:Post) RETURN p.title AS title";
  const next = following(db.live.all([db.live.gql(titles), db.forUser(alice).live.gql(titles)]));
  assert.deepEqual((await next()).map(({ rows }) => rows), [[{ title: "news" }], [{ title: null }]]);
  await db.gql("GRANT READ ON GRAPH CURRENT_GRAPH NODES Post {title} TO PUBLIC");
  assert.deepEqual((await next()).map(({ rows }) => rows), [[{ title: "news" }], [{ title: "news" }]]);
});

test("a question that has no answer ends the loop", async () => {
  const db = spaces.plain as Space;
  await assert.rejects(following(db.live.gql("MATCH"))(), (error) => {
    return failing("invalid-argument")(error) && !/changes/.test(String(error));
  });
  await assert.rejects(following(db.live.gql("INSERT (:Order)"))(), failing("invalid-argument"));
  await assert.rejects(following(db.live.sql("SELECT 1 / 0 AS x"))(), failing("query-failed"));
});

test("a signal ends a loop that waits, whichever it was given to", async () => {
  const db = spaces.plain as Space;
  const enough = new Error("enough");
  for (const follow of [
    (signal: AbortSignal): Live<unknown> => db.live.get(rooms, "a", { signal }),
    (signal: AbortSignal): Live<unknown> => db.live.all([db.live.get(rooms, "a", { signal })]),
    (signal: AbortSignal): Live<unknown> => db.live.all([db.live.get(rooms, "a")], { signal }),
  ]) {
    const controller = new AbortController();
    const next = following(follow(controller.signal));
    await next();
    const waits = next();
    controller.abort(enough);
    await assert.rejects(waits, enough);
  }
});

test("closing the cluster ends its loops, and only its own", async () => {
  const other = await join();
  const space = await other.space();
  const next = following(space.live.get(rooms, "nobody"));
  await next();
  const waits = next();
  const mixed = (spaces.plain as Space).live.all([space.live.get(rooms, "a")]);
  await assert.rejects(following(mixed)(), failing("invalid-argument"));
  other.close();
  await assert.rejects(waits, failing("closed"));
});
