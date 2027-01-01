// An app written in JS that the tests of oleaph-wasm call: a Hono handler
// and the procedures that take what it sends. Built to
// tests/js-guest.wasm by build.sh.

import { randomInt } from "node:crypto";
import { Hono } from "hono";
import { Card, change, db, defineCache, defineCell, defineData, defineJournal, defineLimit, defineMap, defineQueue, defineSet, defineType, defineVolume, every, Failed, fired, GraphError, limitRequests, type NodeId, procedures, Refused, sockets, t, upgrade } from "@oleaph/app";
import { cachedPage, invalidate } from "@oleaph/app/cache";
import { serve } from "@oleaph/app/hono";

/** The count, under the key `count` of the app's area. */
const counts = defineMap("counts", t.text, t.i64);

/** How long each waits, once in seconds and now in milliseconds. */
const waits = defineMap("waits", t.text, t.u64);
/** Pages, each of which begins with one more since the change 3. */
const dump = defineVolume("dump");

/** How many came of each, and since the version 2 of it twice as many. */
const tally = defineType("tally", (scope) => scope.map("of", t.text, t.u64), {
  2: (scope) => change(scope.map("of", t.text, t.u64), { up: (one: bigint) => one * 2n, down: (two) => two / 2n }),
});
const guests = tally("guests");

defineData<{ count: number } | undefined>({
  /** The count begins at the one of the config. */
  setup(config) {
    if (config === undefined) return;
    db.put(counts, "count", BigInt(config.count));
    if (config.count < 0) throw new Failed("a count is not negative");
  },
  migrations: {
    2: change(waits, { up: (seconds: bigint) => seconds * 1000n, down: (ms) => ms / 1000n }),
    3: change(dump, {
      up(volume) {
        // Many pages at once, as to ask for each alone is most of the work.
        const all = volume.read(0, volume.size * 4096);
        for (let at = 0; at < all.length; at += 4096) all[at] = (all[at] ?? 0) + 1;
        volume.write(0, all);
      },
    }),
    4: upgrade(guests, 2),
  },
});

/** Who likes each post, and how often it was seen. */
const likes = defineSet("likes", t.text);
const views = defineCell("views", t.i64);
const volume = defineVolume("volume");
const journal = defineJournal("journal", t.text, { maxLength: 4 });
const queue = defineQueue("queue", t.text);
const limit = defineLimit("limit", { times: 2, per: 1_000 });
limitRequests("POST /limited/:who", { each: "address", times: 100, per: 60_000 });

/** Which call the instance runs, as far as a variable tells. */
let instance = "another";

/** Those who like a post, and which instance found them. */
const fans = defineCache("fans", t.json<unknown>(), (post: string, from: bigint) => [
  instance,
  typeof from,
  likes.of(post).range(),
]);
/** Caches that fail: one asks who called, and one the time in each way there is. */
const callers = defineCache("callers", t.text, () => db.caller().kind);
const times = defineCache("times", t.text, (how: string) =>
  String(how === "Date" ? Date.now() : how === "Math" ? Math.random() : how === "uuid" ? crypto.randomUUID() : db.now()));
const likers = defineCache("likers", t.bool, (post: string) => likes.of(post).add("cid"));
/** Lists whose length is kept, each by itself. */
const lists = defineType("list", (scope) => {
  const items = scope.set("items", t.text);
  return { add: (item: string) => items.add(item), many: scope.cache("many", t.u32, () => items.range().length) };
})("lists");

/** A job that adds the moment it was due to the count, every second. */
const ticking = every("tick", 1_000, ({ at }) => {
  db.add(counts, "count", at);
});

/** A job that always fails. */
const failing = every("fail", 1_000, () => {
  throw new Failed("the job failed");
});

const jobs: Record<string, typeof ticking> = { tick: ticking, fail: failing };

/** A chat room over WebSockets, which counts who is in it. */
const room = sockets({
  open(socket) {
    socket.subscribe("room");
    socket.send(`welcome, ${db.add(counts, "room", 1n)} here`);
  },
  message(socket, said) {
    socket.publish("room", typeof said === "string" ? said.toUpperCase() : said);
  },
  close() {
    db.add(counts, "room", -1n);
  },
});

/** What the host is asked for while the app is built, where there is none. */
const built = [
  () => performance.now(),
  () => Math.random() < 1,
  () => crypto.randomUUID(),
  () => db.get(counts, "count"),
  () => db.gql("RETURN 1 AS one"),
].map((ask) => {
  try {
    return ask();
  } catch (error) {
    return (error as Error).message.split(" ", 1)[0];
  }
});

const app = new Hono();
app.get("/", (c) => c.text("hello"));
// How deep functions call themselves before the engine throws: as they are, and
// through one of the engine's own.
app.get("/deep/:how", (c) => {
  let deep = 0;
  const calls: Record<string, () => void> = {
    plain: () => { deep++; calls.plain!(); },
    mapped: () => { deep++; [0].map(calls.mapped!); },
    sorted: () => { deep++; [1, 0].sort(() => (calls.sorted!(), 0)); },
    written: () => { deep++; JSON.stringify({ toJSON: calls.written }); },
  };
  try {
    calls[c.req.param("how")]!();
  } catch (error) {
    return c.text(`${deep} ${(error as Error).message}`);
  }
  return c.text("endless");
});
app.get("/print", (c) => {
  console.log("out", { of: 1 });
  console.warn("two\nlines");
  console.error("err");
  console.debug("%s has %d", "ann", 5);
  console.log({ user: { id: 5 }, left: 0 });
  return c.text("printed");
});
app.get("/empty", (c) => c.body(null, 204));
app.post("/room", (c) => room(c.req.raw));
app.get("/count", (c) => c.text(String(db.get(counts, "count") ?? 0n)));
app.post("/count", (c) => c.text(String(db.add(counts, "count", 1n))));
app.post("/lend", async (c) => {
  // What the count of what is lent is, before it is lent for the body's time.
  const held = db.get(counts, "lent") ?? 0n;
  const said = await c.req.text();
  try {
    if (said !== "") {
      db.put(counts, "lent", 1n, { expiresIn: Number(said) });
    }
    return c.text(String(held));
  } catch (error) {
    return c.text(String(error));
  }
});
app.post("/list", (c) => {
  for (const [at, name] of ["ann", "bob", "cat"].entries()) {
    db.put(counts, name, BigInt(at));
  }
  const options = c.req.query("reverse") === undefined ? {} : { reverse: true };
  const names = db.range(counts, { ...options, limit: 2 }).map(([name]) => name);
  return c.text(names.join(" "));
});
/** Doubles how long `ann` waits: how long that was before, and is. */
app.post("/waits", (c) => {
  const was = db.put(waits, "ann", (db.get(waits, "ann") ?? 0n) * 2n);
  return c.text(`${was} ${db.range(waits).map(([, is]) => is)}`);
});
/** What changed of what was there: of the dump its ends, and how many came of ann. A post writes it. */
app.on(["GET", "POST"], "/changed", (c) => {
  if (c.req.method === "POST") dump.write(1, Uint8Array.of(1));
  const ends = [dump.read(0, 2), dump.read((dump.size - 1) * 4096, 2)].map((bytes) => [...bytes]);
  return c.text(`${ends.join()} ${db.get(guests, "ann")}`);
});
app.post("/waits/more", (c) => {
  try {
    return c.text(String(db.add(waits, "ann", 1n)));
  } catch (error) {
    return c.text(String(error), 409);
  }
});
app.post("/like/:post/:user", (c) => {
  const [post, user] = [likes.of(c.req.param("post")), c.req.param("user")];
  const seen = views.of(c.req.param("post"));
  return c.json([post.add(user), post.has(user), post.range(), String(seen.add(1n))]);
});
app.delete("/like/:post/:user", (c) => {
  return c.json([likes.of(c.req.param("post")).delete(c.req.param("user"))]);
});
app.post("/volume/:to/:from", async (c) => {
  if (volume.size === 0) volume.grow(2);
  const bytes = new Uint8Array(await c.req.arrayBuffer());
  try {
    volume.write(Number(c.req.param("to")), bytes);
  } catch (error) {
    return c.text(String(error));
  }
  return c.body(volume.read(Number(c.req.param("from")), bytes.length));
});
app.post("/records/:limit", async (c) => {
  const said = (await c.req.json()) as string[];
  const first = journal.appendMany(said);
  queue.pushMany(said);
  return c.json([first, journal.range(), queue.popMany(Number(c.req.param("limit"))), queue.length]);
});
app.post("/limited/:who", (c) => {
  const taken = limit.of(c.req.param("who")).take();
  return c.json(taken, taken.ok ? 200 : 429);
});
app.post("/many", (c) => {
  db.putMany(counts, [["ann", 1n], ["bob", 2n]]);
  db.putMany(counts, [["cat", 3n]], { expiresIn: Number(c.req.query("lives")) });
  return c.json(db.getMany(counts, ["cat", "dan", "ann"]).map(String));
});
app.get("/many", (c) => c.json(db.getMany(counts, ["cat", "bob"]).map(String)));
/** Takes the ends of the counts out, and then all there are but one. */
app.post("/ends", (c) => {
  const seen = [db.first(counts), db.last(counts)].map((entry) => entry?.[0]);
  const popped = [db.popFirst(counts), db.popLast(counts)].map((entry) => entry?.[0]);
  const gone = [db.deleteRange(counts, { limit: 1 }), db.deleteRange(counts, { gt: "b" })];
  return c.json([seen, popped, gone, db.range(counts).map(([name]) => name)]);
});
app.get("/find/:query", (c) => {
  try {
    const hits = db.search(counts, c.req.param("query"), { limit: 2 });
    return c.json(hits.map((hit) => ({ ...hit, score: String(hit.score) })));
  } catch (error) {
    return c.text(String(error), 409);
  }
});
app.get("/add", (c) => {
  try {
    return c.text(String(db.add(counts, "count", 1n)));
  } catch (error) {
    return c.text(String(error), 403);
  }
});
app.get("/caller", (c) => c.json(db.caller()));
app.get("/now", (c) => c.text(`${Date.now()} ${db.now()}`));
app.get("/random", (c) => c.text(String(Math.random())));
app.get("/drawn", (c) => c.text(`${crypto.randomUUID()} ${randomInt(1000, 2000)}`));
app.get("/users/:id", (c) => c.json({ id: c.req.param("id"), q: c.req.query("q") ?? null }));
app.post("/echo", async (c) => c.text(await c.req.text()));
/** A page that says while what it may be kept. */
app.get("/kept", (c) => {
  if (Object.keys(c.req.query()).length === 0) return c.text("page", 200, cachedPage());
  const until = c.req.query("until") === "changed" ? { until: "changed" as const } : {};
  const seconds = (name: string) => c.req.query(name) === undefined ? {} : { [name]: Number(c.req.query(name)) };
  const caching = { ...until, tags: c.req.queries("tag") ?? [], ...seconds("maxAge"), ...seconds("swr") };
  return c.text("page", 200, cachedPage(caching));
});
app.post("/kept", (c) => {
  invalidate(c.req.queries("tag") ?? []);
  return c.text("changed");
});
/** Three chunks of one buffer, each made once the last is taken. */
app.get("/stream", (c) => {
  const text = new TextEncoder().encode("one two three");
  const chunks = [text.subarray(0, 4), text.subarray(4, 8), text.subarray(8)];
  const body = new ReadableStream({
    async pull(controller) {
      await Promise.resolve();
      const chunk = chunks.shift();
      if (chunk === undefined) controller.close();
      else controller.enqueue(chunk);
    },
  });
  return c.body(body);
});
/** Says a price and a moment in the language asked for, or its first. */
app.get("/said", (c) => {
  const language = c.req.query("in");
  const price = new Intl.NumberFormat(language, { style: "currency", currency: "JPY" }).format(1980);
  const day = new Date().toLocaleDateString(language, { dateStyle: "long" });
  return c.text(`${price} ${day} ${(1234.5).toLocaleString(language)}`);
});
app.get("/standard", async (c) => {
  const { later } = await import("./later.ts");
  const set = await new Promise((resolve) => setImmediate(resolve, "set"));
  const normal = "e\u0301".normalize() === "\u00e9";
  return c.json([URL.canParse("/a", "http://b"), URL.canParse("/a"), set, normal, later]);
});
app.get("/built", (c) => c.json([...built, crypto.randomUUID().length]));
app.post("/say", async (c) => {
  db.publish("room", await c.req.text());
  return c.text("said");
});
app.get("/say", (c) => {
  try {
    db.publish("room", "hi");
    return c.text("said");
  } catch (error) {
    return c.text(String(error), 403);
  }
});
app.post("/later", async (c) => {
  db.schedule({ at: BigInt(await c.req.text()), handler: "rang", context: new TextEncoder().encode("later") });
  return c.text("set");
});
app.get("/fetch", async (c) => {
  try {
    return c.text(await (await fetch("https://example.com/")).text());
  } catch (error) {
    return c.text(`refused: ${error}`, 502);
  }
});

app.post("/jobs/:name/:verb", (c) => {
  const job = jobs[c.req.param("name")];
  if (job === undefined) return c.text("no such job", 404);
  if (c.req.param("verb") === "start") job.start();
  else job.stop();
  return c.text(String(job.running()));
});

serve(app, ["/"]);
export { incomingHandler } from "@oleaph/app/hono";

/** `value` in JSON, its bigints as literals are written. */
function shown(value: unknown): string {
  return JSON.stringify(value, (_, held) => (typeof held === "bigint" ? `${held}n` : held));
}

export const { call, catalog } = procedures(
  {
    rang(call) {
      const { context } = fired(call.args);
      const sum = db.add(counts, "count", 10n);
      db.publish("room", new TextEncoder().encode(`rang ${sum}`));
      return `${new TextDecoder().decode(context)} ${sum}`;
    },
    fail() {
      throw new Failed("no");
    },
    /** The rows of the query of the first argument, whose `$name` is the second. */
    ask(call) {
      const { columns, rows } = db.gql(call.text(0), { name: call.text(1), at: 7n });
      return shown({ columns, rows });
    },
    /** What caches come to within a call that writes, which sets a variable. */
    cached() {
      instance = "this";
      likes.of("post").add("ann");
      lists.of(1).add("a");
      const why = (work: () => unknown) => {
        try {
          return work();
        } catch (error) {
          return (error as Error).message.split(": ").pop();
        }
      };
      return shown({
        fans: fans.get("post", 1n),
        lists: [lists.many(), lists.of(1).many()],
        caller: why(() => callers.get()),
        times: ["Date", "Math", "uuid", "now"].map((how) => why(() => times.get(how))),
        writes: why(() => likers.get("post")),
      });
    },
    /** The rows of the query of the first argument, twice, whose answers may be kept, and what SQL counts so. */
    kept(call) {
      const ask = () => db.cached.gql(call.text(0)).rows;
      try {
        return shown([ask(), ask(), db.cached.sql("SELECT count(*) AS n FROM person").rows]);
      } catch (error) {
        return shown((error as GraphError).code);
      }
    },
    /** The same of what the caller may see, and what SQL counts of it. */
    seen(call) {
      const { rows } = db.forCaller.gql(call.text(0), { name: call.text(1) });
      return shown({ rows, count: db.forCaller.sql("SELECT count(*) AS n FROM person").rows });
    },
    /** What SQL makes of a table, a row of which it changes, in turn. */
    tables() {
      db.sql("INSERT INTO shop (name, since) VALUES ($1, $2), ('south', 2020)", ["north", 2019n]);
      db.sql("UPDATE shop SET since = since + 1 WHERE name = $1", ["north"]);
      const { columns, rows } = db.sql("SELECT name, since FROM shop ORDER BY since, name");
      const asked = db.gql("MATCH (s:shop) RETURN count(*) AS many").rows;
      let refused;
      try {
        db.sql("CREATE TABLE more (name TEXT)");
      } catch (error) {
        refused = (error as GraphError).code;
      }
      return shown({ columns, rows, asked, refused });
    },
    /** What the graph's methods make of two nodes, which it adds, in turn. */
    graph() {
      const { graph } = db;
      const moss = graph.addNode({ labels: ["Market"], properties: { name: "Moss" } });
      const ann = graph.addNode({ labels: ["Person"], near: [moss] });
      graph.addEdge(ann, moss, "FOLLOWS", { since: 2026n });
      graph.setProperties(ann, { name: "ann" });
      graph.addLabels(ann, ["Keeper"]);
      graph.removeLabels(ann, ["Person"]);
      const named = (id: NodeId) => graph.getNode(id)?.properties.name;
      const seen = {
        labels: graph.getNode(ann)?.labels,
        follows: graph.neighbors(ann, { label: "FOLLOWS" }).map(named),
        followers: graph.neighbors(moss, { direction: "in" }).map(named),
        edges: graph.edges(ann).map(({ label, properties }) => [label, properties]),
        degree: graph.degree(moss, { direction: "both" }),
        path: graph.shortestPath(ann, moss)?.nodes.map((node) => node.properties.name),
        none: graph.shortestPath(moss, ann) === undefined,
        back: graph.traverse([ann], [{}, { direction: "in" }]).map(named),
        has: [graph.hasEdge(ann, moss, "FOLLOWS"), graph.hasEdge(moss, ann, "FOLLOWS")],
        asked: db.gql("MATCH (k:Keeper)-[:FOLLOWS]->(m) RETURN k.name AS k, m.name AS m").rows,
        merged: [graph.mergeNodes(ann, graph.addNode({ properties: { twin: 1 } })), graph.getNode(ann)?.properties.twin],
        removed: [graph.removeEdges(ann, moss, "FOLLOWS"), graph.removeNode(moss), graph.removeNode(moss)],
        gone: graph.getNodes([moss, ann]).map((node) => node?.properties.name ?? null),
      };
      return shown(seen);
    },
    /** What is found and changed in a part of the graph, whose rest is not there. */
    part() {
      const { graph } = db;
      const named = (name: string, open: boolean) => graph.addNode({ labels: ["Member"], properties: { name, open } });
      const [ann, bob, cid] = [named("ann", true), named("bob", false), named("cid", true)];
      graph.addEdge(ann, bob, "FOLLOWS");
      graph.addEdge(ann, cid, "FOLLOWS");
      graph.addEdge(ann, cid, "BLOCKS");
      const open = graph.subGraph({ nodes: { Member: { open: true } }, edges: ["FOLLOWS"] });
      const fails = (change: () => void) => {
        try {
          return change();
        } catch (error) {
          return error instanceof GraphError && error.code;
        }
      };
      return shown({
        follows: open.neighbors(ann).map((id) => open.getNode(id)?.properties.name),
        blocks: open.hasEdge(ann, cid, "BLOCKS"),
        members: open.gql("MATCH (m:Member) RETURN COUNT(*) AS members").rows,
        inner: open.subGraph({ nodes: { Member: { name: { gt: "ann" } } } }).getNode(ann) === undefined,
        refused: [
          fails(() => open.setProperties(ann, { open: false })),
          fails(() => open.addEdge(ann, cid, "BLOCKS")),
          fails(() => open.addEdge(ann, bob, "FOLLOWS")),
        ],
        removed: [open.removeNode(bob), open.removeNode(cid)],
        left: graph.degree(ann),
      });
    },
    /** How a change to a node that is not there fails, and a query that does not parse. */
    failing() {
      const { graph } = db;
      const gone = graph.addNode();
      graph.removeNode(gone);
      const [outer, inner] = [graph.addNode(), graph.addNode()];
      const within = (a: NodeId, b: NodeId) => graph.addEdge(a, b, "HAS", {}, { acyclic: true });
      within(outer, inner);
      const fails = [
        () => graph.addLabels(gone, ["A"]),
        () => db.gql("MATCH"),
        () => within(inner, outer),
      ];
      const failures = fails.map((fail) => {
        try {
          return fail();
        } catch (error) {
          return error instanceof GraphError ? error.code : `${error}`;
        }
      });
      return shown(failures);
    },
    /** What a bucket's methods make of an object, which it puts, in turn; vouches by the first argument. */
    objects(call) {
      const pictures = db.bucket("pictures");
      const refusal = (ask: () => unknown) => {
        try {
          return ask();
        } catch (error) {
          return error instanceof Refused ? error.refusal : `${error}`;
        }
      };
      const none = refusal(() => pictures.head("a"));
      pictures.create();
      const body = new TextEncoder().encode("hello");
      const put = pictures.put("a", body, { contentType: "text/plain", metadata: { By: "ann" } });
      pictures.put("b", body);
      const listed = (listing?: Parameters<typeof pictures.list>[0]) => pictures.list(listing).map(([key]) => key);
      const seen = {
        none,
        put: { ...put, etag: put.etag.length },
        head: pictures.head("b")?.contentType,
        get: new TextDecoder().decode(pictures.get("a")),
        missing: [pictures.head("c") ?? null, pictures.get("c") ?? null],
        again: refusal(() => pictures.put("a", body, { ifAbsent: true })),
        listed: [listed(), listed({ prefix: "b" }), listed({ after: "a" }), listed({ limit: 1 })],
        short: refusal(() => pictures.vouch(new Uint8Array(31), { prefix: "", access: "read", until: 1n })),
      };
      const until = db.now() + 60_000n;
      pictures.vouch(call.arg(0), { prefix: "a", access: "write", until, holder: Uint8Array.of(1) });
      pictures.vouch(new Uint8Array(32), { prefix: "a", access: "read", until });
      pictures.revoke(new Uint8Array(32));
      pictures.open("a", until);
      pictures.open("b", until);
      pictures.close("b");
      pictures.delete("b");
      return shown(seen);
    },
    /** What a query says of dates and times, by the `Temporal` the build adds. */
    dated() {
      const zoned = Temporal.ZonedDateTime.from("2026-12-25T09:30+09:00[+09:00]");
      const given = { day: Temporal.PlainDate.from("2026-12-31").add({ months: 2 }), zoned };
      const { rows } = db.gql("RETURN $day AS day, $zoned AS zoned", given);
      const refused = [
        () => zoned.withTimeZone("Asia/Tokyo"),
        () => given.day.toLocaleString(),
      ].map((ask) => {
        try {
          return `${ask()}`;
        } catch (error) {
          return (error as Error).name;
        }
      });
      const clock = [Temporal.Now.timeZoneId(), Temporal.Now.instant().epochMilliseconds === Date.now()];
      return JSON.stringify([rows, clock, refused]);
    },
  },
  [Card.update("rang", "Takes a timer's firing: adds ten to the count.").reads(counts)],
);
