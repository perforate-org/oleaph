import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, afterEach, before, test } from "node:test";

import { SessionKey, Signer } from "@oleaph/signer";

import { type Cluster, connect, defineMap, type OleaphError, type Space, t, view } from "../ts/http/index.ts";
import { Between } from "./between.ts";
import { Node, secretOf } from "./node.ts";

let node: Node;
let between: Between;
let cluster: Cluster;
/** All of the space, to the program that owns it. */
let db: Space;
let alice: Signer;

const TITLES = "MATCH (p:Post) RETURN p.title AS title ORDER BY title";

before(async () => {
  node = await Node.start();
  between = await Between.to(node.origin);
  cluster = await connect(node.origin, { key: secretOf(node.client) });
  db = await cluster.space();
  alice = Signer.of(await SessionKey.generate());
  await db.gql("INSERT (:Post {title: 'plans', owner: $alice})", { alice: alice.principal });
});

after(async () => {
  cluster?.close();
  between?.close();
  await node?.[Symbol.asyncDispose]();
});

const failing = (code: string, saying = /./) => (error: unknown) => {
  const { code: failed, message } = error as OleaphError;
  assert.equal(failed, code, message);
  assert.match(message, saying);
  return true;
};

const real = { fetch: globalThis.fetch, now: Date.now };
afterEach(() => {
  between.deaf = false;
  globalThis.fetch = real.fetch;
  Date.now = real.now;
});

/** What the page of `signer`, or of nobody, shows. */
const page = (signer?: Signer, url = node.origin) => view("default", { url, ...(signer && { signer }) });

test("a page shows whoever looks at it what they were granted", async () => {
  const bob = Signer.of(await SessionKey.generate());
  const seen = async (signer?: Signer) => (await page(signer).gql(TITLES)).rows.length;
  assert.deepEqual(await Promise.all([seen(alice), seen(bob), seen()]), [1, 1, 1], "nothing is granted yet");
  await assert.rejects(page(alice).gql("INSERT (:Post)"), failing("rejected"));

  for (const granted of [
    "MATCH ON GRAPH CURRENT_GRAPH NODES Post FOR (p:Post) WHERE p.owner = MSG_CALLER()",
    "READ ON GRAPH CURRENT_GRAPH NODES Post {title}",
    "UPDATE ON GRAPH CURRENT_GRAPH NODES Post {title} FOR (p:Post) WHERE p.owner = MSG_CALLER()",
    "MATCH ON GRAPH CURRENT_GRAPH NODES Count",
    "READ ON GRAPH CURRENT_GRAPH NODES Count {n}",
    "UPDATE ON GRAPH CURRENT_GRAPH NODES Count {n}",
  ]) {
    await db.gql(`GRANT ${granted} TO PUBLIC`);
  }
  assert.deepEqual(await Promise.all([seen(alice), seen(bob), seen()]), [1, 0, 0]);
  const mine = page(alice);
  assert.equal((await mine.graph.snapshot().gql(TITLES)).rows.length, 1);
  assert.equal((await Array.fromAsync(mine.stream.gql(TITLES))).length, 1);

  await mine.gql("MATCH (p:Post) SET p.title = 'old plans'");
  assert.deepEqual((await db.gql(TITLES)).rows, [{ title: "old plans" }]);
});

test("a page follows an answer for longer than its grant lasts", async () => {
  // The grant that is signed now ends in a second.
  Date.now = () => real.now() - 239_000;
  const told: unknown[] = [];
  const mine = page(alice, between.origin);
  for await (const { rows } of mine.live.gql(TITLES)) {
    told.push(rows[0]?.["title"]);
    if (told.length === 2) break;
    Date.now = real.now;
    await new Promise((resolve) => setTimeout(resolve, 1500));
    await db.gql("MATCH (p:Post) SET p.title = 'new plans'");
  }
  assert.deepEqual(told, ["old plans", "new plans"], "none twice");
});

test("what a user changes is changed once, though the answer was lost", async () => {
  await db.gql("INSERT (:Count {n: 0})");
  const counts = async () => (await db.gql("MATCH (c:Count) RETURN c.n AS n")).rows;
  const adding = "MATCH (c:Count) SET c.n = c.n + 1 RETURN c.n AS n";
  let tried = 0;
  between.deaf = true;
  globalThis.fetch = (url, init) => {
    tried += 1;
    between.deaf = tried < 3;
    return real.fetch(url, init);
  };
  const { rows } = await page(alice, between.origin).gql(adding);
  assert.equal(tried, 3);
  assert.deepEqual(rows, [{ n: 1n }], "it is answered as at first");
  assert.deepEqual(await counts(), [{ n: 1n }]);

  // As often as it is asked for, though, by calls of their own.
  await page(alice).gql(adding);
  assert.deepEqual(await counts(), [{ n: 2n }]);
});

test("a page is shown no space but those that are open, and nothing but graphs", async () => {
  const other = await node.web();
  const notes = defineMap("notes", t.text, t.text);
  await (await other.space()).put(notes, "secret", "1");
  other.close();
  for (const signer of [alice, undefined]) {
    const shut = view("web", { url: node.origin, ...(signer && { signer }) });
    await assert.rejects(shut.gql("RETURN 1 AS one"), failing("rejected", /--http-gql web/));
    await assert.rejects(Array.fromAsync(shut.live.gql("RETURN 1 AS one")), failing("rejected"));
    await assert.rejects(Array.fromAsync(shut.stream.gql("RETURN 1 AS one")), failing("rejected"));
  }

  // As a page asks that is not made with this package.
  const asked = async (act: string, headers: Record<string, string> = {}) => {
    const init = { method: "POST", headers, body: new Uint8Array(4) };
    return (await fetch(`${node.origin}/_db/default/${act}`, init)).text();
  };
  for (const act of ["get", "values", "range", "page", "write", "look", "rewrite"]) {
    assert.match(await asked(act), /rejected.*maps know no permissions/, act);
  }
  const { principal } = alice;
  assert.match(await asked("query", { "oleaph-user": principal }), /rejected.*for themselves alone/);
});

test("a page reads a Byzantine fault tolerant space, and changes it through apps alone", async () => {
  const charters = [readFileSync(node.charter, "utf8")];
  const checked = await connect(`${node.origin}/ledger`, { key: secretOf(node.client), charters });
  const ledger = await checked.space();
  await ledger.gql("INSERT (:Post {title: 'news', owner: $alice})", { alice: alice.principal });
  await ledger.gql(
    "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Post FOR (p:Post) WHERE p.owner = MSG_CALLER() TO PUBLIC",
  );
  await ledger.gql("GRANT READ ON GRAPH CURRENT_GRAPH NODES Post {title} TO PUBLIC");

  const shown = (signer?: Signer) => view("ledger", { url: node.origin, ...(signer && { signer }) });
  const mine = shown(alice);
  const news = [{ title: "news" }];
  assert.deepEqual((await mine.gql(TITLES)).rows, news);
  assert.deepEqual((await shown().gql(TITLES)).rows, []);
  assert.deepEqual((await mine.graph.snapshot().gql(TITLES)).rows, news);
  assert.deepEqual(await Array.fromAsync(mine.stream.gql(TITLES)), news);
  await assert.rejects(mine.gql("MATCH (p:Post) SET p.title = 'mine'"), failing("rejected"));

  const told: unknown[] = [];
  for await (const { rows } of mine.live.gql(TITLES)) {
    told.push(rows[0]?.["title"]);
    if (told.length === 2) break;
    await ledger.gql("MATCH (p:Post) SET p.title = 'old news'");
  }
  assert.deepEqual(told, ["news", "old news"]);
  checked.close();
});

test("a session that ended asks nothing, and a page needs an origin", async () => {
  const { speaking } = alice;
  const over = page(new Signer({ ...speaking, expires: Date.now() - 1 }));
  await assert.rejects(over.gql(TITLES), failing("unauthenticated", /sign in again/));
  assert.throws(() => view("default"), failing("invalid-argument", /no URL/));
  assert.throws(() => view("a/b", { url: node.origin }), failing("invalid-argument"));
});
