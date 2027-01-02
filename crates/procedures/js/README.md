# @oleaph/app

Oleaph Apps in JavaScript: an app's HTTP handler, written with
[Hono](https://hono.dev) or as a Node handler (Express and the like), and
its procedures, built into a Wasm component with
[ComponentizeJS](https://github.com/bytecodealliance/ComponentizeJS).

```ts
import { Hono } from "hono";
import { db, defineMap, fired, procedures, t } from "@oleaph/app";
import { serve } from "@oleaph/app/hono";

const counts = defineMap("counts", t.text, t.i64);

const app = new Hono();
app.get("/count", (c) => c.text(String(db.get(counts, "count") ?? 0n)));
app.post("/count", (c) => c.text(String(db.add(counts, "count", 1n))));
app.post("/later", (c) => {
  db.schedule({ at: db.now() + 60_000n, handler: "rang" });
  return c.text("set");
});

serve(app);
export { incomingHandler } from "@oleaph/app/hono";

export const { call, catalog } = procedures({
  rang(call) {
    fired(call.args);
    return String(db.add(counts, "count", 10n));
  },
});
```

```sh
npx oleaph-js build app.ts app.wasm
```

- Keys and values are `@oleaph/data`, which lays them out as `oleaph-data` does
  (`crates/access/data/tests/layout.json` holds the bytes both check), so
  a JS app, a Rust app and a client read each other's maps. `t` holds the
  types of keys and values, such as `t.json()` for objects.
- The app runs on every replica alike: `Date.now()` reads the call's
  moment and stands still while the app works. A timer, as of `setTimeout`,
  keeps nobody waiting: once the app does nothing else, its clock moves on
  to it. For something to run later, use `db.schedule`.
- No two calls draw the same random values. Draw what nobody may know
  ahead, such as the winner of a lottery or a secret, with `crypto`:
  `crypto.randomUUID()`, `crypto.getRandomValues()`, or `randomInt(6)` of
  `node:crypto` for a whole number below 6. `Math.random()` is for the
  rest: whoever knows the call can work out what it draws. See
  [Oleaph Apps](../../../docs/apps.md#draw-random-values).
- `fetch` calls another server while the app answers a request (see
  [Oleaph Apps](../../../docs/apps.md#await-the-answer)). Elsewhere, send an
  outcall with `db.callOut`, or ask a daemon with `db.callDaemon`.
- While the app is built there is no call and no host to ask:
  `Math.random()` draws from a fixed sequence, `performance.now()` stands at
  0, and `crypto`, timers and `db` throw. Make secrets and ids in a call.
  `fs` reads the files the app was built with.
- A `GET` or `HEAD` is a query: a write refuses.
- None of a call's writes apply when it answers a server error (a status
  of 500 to 599), as Hono does for an error that nothing caught. Any other
  answer keeps them.
- A response may be a stream: it is read to its end within the call, and
  answered whole.
- `defineData({ setup(config) { … } })` says what runs once, before the first
  call, when a space installs the app for the first time (see
  [Oleaph Apps](../../../docs/apps.md#set-an-app-up-once)).
- `defineData({ migrations: { 2: change(…) } })` says how the data changes its
  format from one version to the next, while the app runs, and
  `upgrade(data, version)` does so for a type made with `defineType` (see
  [Oleaph Apps](../../../docs/apps.md#change-the-data-an-app-keeps)).
- `every(name, period, job)` declares a job run every `period`
  milliseconds once `start`ed (from an update), until `stop`ped: what
  `setInterval` or node-cron do on one server. Each run is a call of its
  own, so a job that throws fails that run alone; a run late by more than
  a period skips to the next moment due.
- `sockets(handlers)` answers the events of WebSockets opened to the
  handler (see below).
- `db.gql` asks the space's graph in GQL, `db.sql` in SQL, and `db.graph` reads and
  changes it without (see below).
- The component holds a JS engine, about 12 MB. Apps built with the same
  SDK share its compiled code on a node.

## Languages: `Intl`

The engine has no `Intl`, so the build adds one to an app that uses it, or
says a number or a date with `toLocaleString`. It formats in the languages
the build names, each about 100 kB, as the Node that builds the app does:

```sh
oleaph-js build app.ts app.wasm --locales ja,en
```

The first is the one for a language that none of them is, and for no language
named; English unless given. The app has:

- `NumberFormat`: decimals, percents, currencies (by symbol or code) and
  `notation: "compact"`, with the options for digits, signs and grouping.
- `DateTimeFormat`: `dateStyle` and `timeStyle`, or the fields one by one, of
  the Gregorian calendar in UTC or at an offset such as
  `timeZone: "+09:00"`. Without `timeZone` it is in UTC.
- `PluralRules`.

What it has not (units, names of currencies, time zones by name, eras, other
calendars, `Collator` and the rest) it does not guess: an option throws a
`RangeError` that names it, and a class is not there.

`String.prototype.normalize` is added likewise, about 140 kB, to an app that
calls it.

## Many entries at once

`db.getMany(map, keys)` and `db.putMany(map, entries)` read and write many entries in
one step, faster than a loop.

## Values that expire

`expiresIn`, in milliseconds, says how long a value lives. Then its key holds
nothing, and the database frees what it took, so an app needs no job that
removes old values:

```ts
db.put(sessions, id, user, { expiresIn: 30 * 60_000 }); // half an hour
```

A later `put` without it has the value last. `add` leaves a value the end it had.

## Sets, cells, journals, queues, limits, volumes and types of your own

`defineSet` declares a set, `defineCell` one value, `defineJournal` records
that are only ever added, `defineQueue` values in line, `defineLimit` how
often something may be done, `defineVolume` bytes that an app lays out itself,
`defineCache` what a function comes to, and `defineType` a type that an app makes
of these and maps. `of` gives one for each key:

```ts
const likes = defineSet("likes", t.text);
likes.of(post).add(user); // whether they did not like it before
```

[What an app keeps](../../../docs/app-data.md) shows each, and how to test
them without a node (`@oleaph/app/testing`).

## The graph, in GQL and SQL

`db.gql` asks the graph the space keeps, as `@oleaph/client` does, and
answers within the call: the rows, each an object by the names of its
columns.

```ts
const query = `MATCH (me:Person {name: $name})-[:FOLLOWS]->(m:Market)
  RETURN m.name AS name ORDER BY m.opened DESC LIMIT 20`;

app.get("/following/:name", (c) => {
  const { rows } = db.gql(query, { name: c.req.param("name") });
  return c.json(rows);
});
```

- The space grants the app its graph with `read-graph`, and with
  `write-graph` if it changes it.
- Give what comes from outside as a parameter (`$name`), never as a part of
  the query.
- A query reads, whichever shards hold what it reads, and finds what it can
  by the space's indexes. In a handler that writes it may change the
  graph too (`INSERT`, `SET`, `DELETE`, `MERGE`): the next query sees the
  change, and all of it applies with the call's other writes or not at all.
- A query that has no answer throws a `GraphError`, whose `code` says how it
  failed, as `@oleaph/client`'s errors do, and leaves the graph as it was.
  `CREATE INDEX` and `CREATE CONSTRAINT` are for clients, and so is
  `CREATE TABLE`: what a query leaves keeps to it, or the query has no answer.
- An integer is a `bigint`, which `JSON.stringify` refuses.
  `result.as({ name: t.text, age: t.number })` checks the columns, types
  them, and reads integers as numbers.
- `db.sql` asks the same graph in SQL, in which each label is a table. The
  parameters are `$1`, `$2`, … in order, and all of the above holds for it too:

  ```ts
  db.sql("INSERT INTO person (name, age) VALUES ($1, $2)", ["Dan", 41]);
  const { rows } = db.sql("SELECT name FROM person WHERE age > $1", [30]);
  ```

- `db.forCaller.gql` and `db.forCaller.sql` read and change the same graph as
  whoever made the call may, by what `GRANT` gave them. They are answered as if
  there were nothing else, and a change that was not granted throws a
  `GraphError`, so an app need not ask who may do what:

  ```ts
  const { rows } = db.forCaller.gql("MATCH (p:Post) RETURN p.title AS title");
  db.forCaller.gql("MATCH (p:Post {id: $id}) SET p.title = $title", { id, title });
  ```

  One who proved nothing sees what is granted to `PUBLIC`, and so does a page
  that is `cached`: it is drawn for nobody, and a `REVOKE` does not have it drawn
  again until its tags are invalidated. All of the graph is seen, and
  none of it changed, while the space never granted anything. `db.gql` does
  all that the app itself may.

- `db.cached.gql` and `db.cached.sql` answer from the memory of the node when the
  same query with the same parameters was answered before, and nothing that it
  read has changed since:

  ```ts
  const { rows } = db.cached.gql("MATCH (p:Person) RETURN p.city AS city, COUNT(*) AS people");
  ```

  An answer is never older than that of `db.gql`. Use it where a query looks at
  much more than it answers, as a count or a sum does, and is asked more often
  than that changes. Answers are kept for calls that only read. A query that
  asks the time or draws something at random is made anew each time, and one that
  changes the graph throws a `GraphError`.

- `db.graph` does one thing at a time without a query, to the same graph by the
  same names, with the methods that `@oleaph/client`'s graph has:

  ```ts
  const market = db.graph.addNode({ labels: ["Market"], properties: { name: "Moss" } });
  db.graph.addEdge(me, market, "FOLLOWS", { since: 2026n });
  db.graph.neighbors(me, { label: "FOLLOWS" }); // [market]
  db.graph.shortestPath(me, market)?.nodes.length; // 2
  db.graph.mergeNodes(market, sameMarket); // one of the two, with the edges of both
  db.graph.addEdge(hall, market, "CONTAINS", {}, { acyclic: true }); // no market contains itself

  const open = db.graph.subGraph({ nodes: { Person: {}, Market: { open: true } } });
  open.neighbors(me, { label: "FOLLOWS" }); // the markets that are open
  ```

- Dates, times and durations are JavaScript's own `Temporal`, as
  `@oleaph/client` has them. The engine an app runs in has none, so the build
  adds one to an app that uses it, `db.gql` or `db.sql`, about 60 kB. An app's clock is
  in UTC and it knows no time zone by name: give an offset, as `+09:00`.
- The app carries the engine that answers it, 3 MB, only if it uses
  `db.gql`, `db.sql` or `db.graph`. So every replica runs the same one, and what it does counts
  against the call's fuel.

## Search

Where an operator made the space searchable (`searchable <space>
text`), a `GET` handler or a query searches the values of the app's maps, by
their words, and by their meaning on a node that has a model:

```ts
app.get("/notes", (c) => {
  const hits = db.search(notes, c.req.query("q") ?? "", { prefix: [account], limit: 20 });
  return c.json(hits.map(({ key, text }) => ({ id: key[1], text })));
});
```

It is answered as if the map had no keys but those asked for: an app may
search what one of its users keeps, and neither the hits nor their order tell
anything of the others. The index follows the map a moment behind (about half
a second), so `db.get` a key before showing what must be so now.

A call that may write is refused with `writing`, and one that finds no index
with `unindexed`: the space is not searchable, or its shards are
Byzantine fault tolerant, or the call reaches for more than one shard.

## Objects

`db.bucket` names a bucket of the space's objects (Oleaph Storage),
where pictures and other files lie. The space grants an app its
objects with `write:objects/`, and a bucket the app makes is its own.

```ts
const pictures = db.bucket("pictures");
pictures.create(); // once
pictures.put("hello.txt", new TextEncoder().encode("hello"), { contentType: "text/plain" });
```

An app holds no body longer than 16 KiB. A page puts a longer one itself, by a
voucher, whose secret it makes (`newVoucher` of `@oleaph/signer`) and whose id
the app records:

```ts
// The app says who may put what, and until when.
const { id, key } = await c.req.json();
const caller = db.caller();
if (caller.kind !== "principal" || !mayPut(caller.principal, key)) return c.text("no", 403);
const until = db.now() + 600_000n;
pictures.vouch(Uint8Array.from(id), { prefix: key, access: "write", until, holder: caller.principal });

// The page puts it.
const { id, secret } = newVoucher();
await signer.fetch("/pictures", { method: "POST", body: JSON.stringify({ id: [...id], key }) });
await signer.fetch(`/_objects/pictures/${key}?voucher=${secret}`, { method: "PUT", body: file });
```

- `pictures.open(key, until)` lets anyone read an object at
  `/_objects/pictures/<key>`, until then or until `close`.
- `head` and `get` answer nothing for an object that is not there; what else
  the space refuses is thrown as a `Refused`, whose `refusal` names it.
- A holder of a voucher to write may put any type and size its node takes, and
  put again while it lasts. Look at `head` before showing an object to others.

## Signing people in

An app can [sign people in](../../../docs/apps.md#have-one-app-sign-people-in)
for the apps of other spaces. Once it knows who someone is, it gives its word
that a key of their browser speaks for them:

```ts
const until = db.now() + 60n * 60n * 1000n;
const id = db.giveWord({ audience: "9", person, key, until });
db.withdrawWord(id); // as they sign out, or lose the device
```

- `audience` is the space they sign in to, as `/.well-known/oleaph-place` tells.
  Ask the app's own server whose page sent them: `?host=` and the page's host.
- `person` is 32 random bytes that the app keeps for that person and that space.
- `key` is what the page's `encodedKey` of `@oleaph/signer` gives. Take each key
  once: the page makes another for the next word.
- A word lasts two days at most. What the database refuses, such as a longer one,
  is thrown as a `Refused`.

## Results kept until they change

`defineCache` names a function that reads, and the node keeps what it returns for each of its
arguments, in memory, until something that it read changes:

```ts
import { db, defineCache, t } from "@oleaph/app";

const top = defineCache("top", t.json<Row[]>(), (game: string) =>
  db.range(scores, { prefix: [game], reverse: true, limit: 1000 }).map(toRow),
);

app.get("/top/:game", (c) => c.json(top.get(c.req.param("game"))));
```

There is nothing to invalidate. In a type of your own, `scope.cache("top", type, work)` declares one.
[What an app keeps](../../../docs/app-data.md#cache) says when it pays and what the function may do.

## Pages kept until they change

A node keeps a page and serves it again to all who ask for it, without
running the app, until what it shows changes (ISR). `cachedPage` asks for that:

```ts
import { cachedPage } from "@oleaph/app/cache";

app.get("/items/:id", (c) => {
  return c.html(page(db.get(items, c.req.param("id"))), 200, cachedPage());
});
```

The node has all that the call read watched, and draws the page again once any
of it changed. There is nothing to invalidate. The time and chance are not
data, so a page that shows them needs a `maxAge` too:
`cachedPage({ until: "changed", maxAge: 60 })`.

A page that reads much which it does not show, such as a list that changes all the
time, is better kept by tags. Name what it shows with `cachedPage`, and
`invalidate` that in the call that changes it:

```ts
import { cachedPage, invalidate } from "@oleaph/app/cache";

app.get("/items/:id", (c) => {
  const id = c.req.param("id");
  return c.html(page(db.get(items, id)), 200, cachedPage({ tags: [`item:${id}`] }));
});
app.put("/items/:id", async (c) => {
  const id = c.req.param("id");
  db.put(items, id, await c.req.text());
  invalidate([`item:${id}`]);
  return c.text("changed");
});
```

- Whoever asks after a change was answered gets a page that shows it, on
  every node: a node asks for changes, or looks at the tags, before it serves
  a page. A change and its tags apply in one commit.
- `maxAge` and `swr`, in seconds, also bound how long a page is served, and
  for how long after that it is served as another is drawn.
- A page is drawn to be kept from a request with none of the visitor's
  cookies and headers. One that sets a cookie is not kept.
- The first page of a kind (`/items/…`) is drawn twice, for its visitor and to
  be kept. The next ones are drawn once, to be kept, and shown to whoever asked
  first. If one may not be kept, it is drawn for its visitor after all.
- A new version of the app has every page drawn again.
- A node keeps pages in memory and on its disk, those asked for most, so they
  are still there once it starts again. `--http-pages` says how much of each.
  Those without tags are in memory only.
- A procedure called with key prefixes of its own must declare
  `oleaph.tags` too, to `invalidate`.

## WebSockets

A node keeps each WebSocket opened to an app's handler and asks the
handler about each thing that happens on it: a `POST` of the path it was
opened at, whose body lists the events (`application/websocket-events`,
Pushpin's WebSocket-over-HTTP). `sockets` reads them and answers with what
the handlers said, speaking GRIP: a connection subscribes to the app's
channels, and a message published on one reaches each connection that
listens, on every node.

```ts
import { Hono } from "hono";
import { db, defineMap, sockets, t } from "@oleaph/app";

const counts = defineMap("counts", t.text, t.i64);
const room = sockets({
  open(socket) {
    socket.subscribe("room");
    socket.send(`welcome, ${db.add(counts, "room", 1n)} here`);
  },
  message(socket, said) {
    socket.publish("room", said);
  },
  close() {
    db.add(counts, "room", -1n);
  },
});

const app = new Hono();
app.post("/room", (c) => room(c.req.raw));
```

Each event is an update of its own, run on every replica, so a handler
keeps what a connection needs between events in a map, under
`socket.id`. Only the node tells an app of events: it refuses a client's
request that claims to (`403`), so `socket.id` can be trusted. `open`
refuses a connection by returning `false`. A message is published at most
once, to the connections that listen then; one that falls 32 MiB behind is
closed.

Any update publishes on the same channels with `db.publish(channel,
message)`: a handler's `POST`, a procedure, a job of `every` or the
procedure a timer calls. So a screen hears of each change to the data as
it is made, whoever made it:

```ts
app.post("/notes/:id", async (c) => {
  const id = c.req.param("id");
  db.put(notes, id, await c.req.text());
  db.publish("notes", id);
  return c.body(null, 204);
});
```

The messages go out once the update applies, none if it fails, in the
order the updates of a shard apply. On a Byzantine fault tolerant
space, publish this way from a socket's handler too: a message of
`socket.publish` reaches only the connections at the same node there, as
no other node takes one node's word for what an app said. Messages are
kept nowhere: one can be lost as a shard changes its leader, so a client
that connects again reads what it shows afresh.

A client that signs each message it sends, as a web page does with
`@oleaph/signer` (`crates/access/http/js`; the subprotocol is
`oleaph.signed`, which `oleaph-http`'s documentation gives the form of), is
who `db.caller()` names in `open`, `message` and `close`, and `socket.id`
begins with their principal: on a Byzantine fault tolerant space too,
where the shard's members check each signature themselves. `close` runs
with no caller when the connection drops, or closes without a signed
message. There, anyone who knows a connection's name can say that it
dropped, so take it as a hint: mark who is gone, and delete nothing. On a
connection that signs nothing, `db.caller()` names no one.

## Node handlers: Express and the like

An app written for Node's `http` runs as it is: `listen` opens no socket
but names the handler each call is given to, as an `IncomingMessage` and
a `ServerResponse`.

```ts
import express from "express";
import { procedures } from "@oleaph/app";
import { warm } from "@oleaph/app/node";

const app = express();
app.use(express.json());
app.get("/users/:id", (req, res) => res.json({ id: req.params.id }));

app.listen(3000);
warm(["/users/1"]);
export { incomingHandler } from "@oleaph/app/node";
export const { call, catalog } = procedures({});
```

`oleaph-js build` bundles Node's builtins as an app has them, mostly
[unenv](https://github.com/unjs/unenv)'s, with `node/` in their place
where an app needs more or less:

- `http`: the request and response of a call (`node/http.cjs`); `request`
  and `get` are refused (send an outcall).
- `process`: no arguments or environment, the working directory is `/`,
  `exit` throws.
- `crypto`: `createHash` and `createHmac` (MD5, SHA-1, SHA-2) from
  `@noble/hashes`; `randomBytes`, `randomInt` and `randomUUID` draw what
  Web Crypto does.
- `fs` and `fs/promises`: the files `--files` bundled, and what the app
  writes in its area (below).
- `zlib`: none, so a compressed request body is refused.
- `stream` and `events`: `readable-stream` and `events`, Node's own.
- `iconv-lite`: the encodings `TextDecoder` knows (UTF-8, UTF-16LE,
  Latin-1); `depd` reports no deprecations, as it reads V8's call sites;
  `mime-db` keeps only the types a lookup finds.

Middleware that works on the request and response alone (body parsers,
cookies, CORS, security headers, routers) runs as on Node, and so does
middleware that reads the app's own files (`express.static`, templates).
Middleware that keeps a socket open (use `sockets` for WebSockets) or
connects to a database over TCP does not. A `setInterval` does not
outlive its call: declare an `every` job instead.

### Native addons

An app is Wasm on every replica, so no native addon (a `.node` file built
for one machine) loads, and the engine has no `WebAssembly` either, so
neither does a package that carries Wasm of its own. `oleaph-js build`
puts a module that throws `ERR_OLEAPH_NATIVE_ADDON` in place of each
addon and loader (`bindings`, `node-gyp-build`, `node-pre-gyp`), and names
the packages that asked for one. A package that falls back to JavaScript
when its addon fails to load works as it is;
one that does not fails when it loads. Use a package written in
JavaScript in its place, such as `bcryptjs` for `bcrypt` or
`@noble/hashes` for `argon2` and `scrypt`, keep data in the app's area
instead of a database driver, and write a part that needs native speed as
an app in Rust.

### Files

An app has no disk: the files it reads are bundled into it, and what it
writes lies in its area.

```sh
oleaph-js build app.ts app.wasm --files public --files views
```

bundles every file under `public` and `views`, at its path under the
directory the build runs in, which is the app's working directory `/`:
`express.static("public")` serves `public/css/site.css` at
`/css/site.css`, and `fs.readFileSync("views/index.html")` reads it.

What the app writes (`writeFile`, `appendFile`, `mkdir`, `rm`, `rename`,
`copyFile`, `createWriteStream`, ...) is kept in the map `oleaph.fs` of its
area, a record by path, over what was bundled: a bundled file can be
written over or removed. It is written by the call as its other writes
are, so a call that only reads (a `GET`, a query) fails to write with
`EROFS`. Each call reads and writes these records through `oleaph:db`;
a file is one value, read whole. `fs` answers in callback, promise and
`Sync` forms; there are no descriptors (`open`, `read`), links or `cp`.
A response is at most 4 MiB unless the space says otherwise, and so is a
file served whole.
