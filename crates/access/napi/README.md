# @oleaph/client

Oleaph DB's client for Node, and for [where only HTTP goes](#where-only-http-goes).
In Node it talks to the nodes themselves, over the same Rust client the `oleaph`
commands use, so a read takes one round trip to the
leader that holds the key, and what a Byzantine fault tolerant shard answers
is checked against its committee before it is handed over.

**Warning:** this is an alpha of a database in early development. The API changes
between versions, the database's file formats change without a migration, and
nobody outside the project has audited it. Do not keep data in it that you cannot
lose.

## Start

You need Node 22.18 or later, and a node of Oleaph DB of the same version as
this package: [Getting a node](https://github.com/perforate-org/oleaph/blob/main/docs/install.md)
says where from. With `oleaph` on your `PATH`, make your program a key, and
start a node that lets it in:

```sh
npm install @oleaph/client
CLIENT=$(oleaph key data/client)
oleaph run --id 1 --dir data/node --listen 127.0.0.1:7001 --client "$CLIENT" --found
```

Once it says `ready at oleaph://…`, open another terminal in the same directory. That URL is what a
program connects to, and `--secret` prints the key it goes by:

```sh
export OLEAPH_URL=$(oleaph key data/node --url 127.0.0.1:7001)  # the same URL
export OLEAPH_KEY=$(oleaph key data/client --secret)
```

Then run this, as `hello.mjs`:

```js
import { connect, defineMap, t } from "@oleaph/client";

const greetings = defineMap("greetings", t.text, t.text);

const cluster = await connect();
const db = await cluster.space();
await db.put(greetings, "en", "Hello");
console.log(await db.get(greetings, "en")); // Hello
cluster.close();
```

Larger programs are in [`examples`](https://github.com/perforate-org/oleaph/tree/main/examples).

## Keys and values

```ts
import { Batch, connect, defineMap, DELETE, t } from "@oleaph/client";

type User = { name: string; visits: number };

const users = defineMap("users", t.text, t.json<User>());
const scores = defineMap("scores", t.tuple(t.text, t.u32), t.i64);
const sessions = defineMap("sessions", t.text, t.text);
const orders = defineMap("orders", t.nodeId, t.text);

const cluster = await connect("oleaph://<id>@db.example:7000", { key: secrets.oleaph });
const db = await cluster.space();

await db.put(users, "alice", { name: "Alice", visits: 0 });
await db.get(users, "alice"); // { name: "Alice", visits: 0 }, or undefined
await db.insert(users, "alice", other); // fails: "already-exists"
await db.delete(users, "bob");

// Entries in key order.
await db.range(scores, { prefix: ["alice"] });
await db.range(scores, { gte: ["alice", 1], lt: ["alice", 10] });
await db.range(scores, { prefix: ["alice"], reverse: true, limit: 10 }); // the last ten

// The shard adds, and only if what is left is enough.
await db.add(scores, ["alice", 1], 120n); // 120n
await db.add(scores, ["alice", 1], -20n, { min: 0n }); // 100n

// Read, decided here, and written unless another write came between: then again.
await db.update(users, "alice", (user) => user && { ...user, visits: user.visits + 1 });

await db.update(users, "alice", (user) => (user?.visits === 0 ? DELETE : user));

// A value that is gone half an hour after it is written.
await db.put(sessions, id, "alice", { expiresIn: 30 * 60_000 });

// Several writes, all or none.
await db.write(new Batch().delete(scores, ["alice", 1]).put(scores, ["alice", 2], 100n));

// Reads and writes of any keys, as one: if another write comes between, it runs again.
await db.transact(async (tx) => {
  const [alice, bob] = await tx.getMany(scores, [["alice", 2], ["bob", 2]]);
  if ((alice ?? 0n) < 30n) throw new Error("not enough"); // nothing is written
  tx.put(scores, ["alice", 2], (alice ?? 0n) - 30n);
  tx.put(scores, ["bob", 2], (bob ?? 0n) + 30n);
});

// So are the graph and queries over it: the node and the key come together.
await db.transact(async (tx) => {
  const id = await tx.graph.addNode({ labels: ["Order"], properties: { of: "alice" } });
  const { rows } = await tx.gql("MATCH (o:Order {of: $of}) RETURN count(*) AS n", { of: "alice" });
  if (rows[0]?.["n"] === 11n) throw new Error("ten at most"); // nothing is written
  tx.put(orders, id, "alice");
});

cluster.close();
```

`expiresIn`, in milliseconds, is an option of every `put` and `insert`, and of
`update`. It counts by the clock of the database from the moment the value is
written, which for a transaction is when it commits. A later `put` without it has
the value last. An `update` without it, and an `add`, leave the value its end.
In a Byzantine fault tolerant space that nobody writes to, it may be read for some
seconds longer.

`getWithExpiry` reads a value with how much longer it is there, in one round trip:

```ts
const session = await db.getWithExpiry(sessions, id); // { value: "alice", expiresIn: 1_799_250 }
```

`expiresIn` is `undefined` for a value that lasts. In a Byzantine fault tolerant space
it counts by the clock of your machine.

`t.json<User>()` takes what it reads to be a `User`. Given a schema, it checks:

```ts
import { z } from "zod";

const users = defineMap("users", t.text, t.json(z.object({ name: z.string(), visits: z.int() })));
```

What the schema refuses is not written, and fails as a `DecodeError` when read.
Any library of [Standard Schema](https://standardschema.dev) will do, such as
Zod, Valibot and ArkType. Give a property that you add later a default, for the
values from before to read. One that the schema leaves out goes when an `update`
writes the value back.

## Graph

A space has a graph as well: nodes with labels and properties, and edges
between them, each with a label and properties of its own.

```ts
const graph = db.graph;
const alice = await graph.addNode({ labels: ["Person"], properties: { name: "Alice", age: 31 } });
const bob = await graph.addNode({ labels: ["Person"], near: [alice] });
await graph.setProperties(bob, { name: "Bob", nick: null }); // null takes one away
await graph.addEdge(alice, bob, "FOLLOWS", { since: 2020 });

await graph.getNode(alice); // { id: alice, labels: ["Person"], properties: { ... } }
await graph.neighbors(alice, { label: "FOLLOWS" }); // [bob]
await graph.edges(bob, { direction: "in" }); // [{ label: "FOLLOWS", from: alice, ... }]

// Two hops from Alice.
await graph.traverse([alice], [{ label: "FOLLOWS" }, { label: "FOLLOWS" }]);

// Through whom Alice reaches Bob: { nodes, edges }, or undefined.
await graph.shortestPath(alice, bob, { label: "FOLLOWS" });

// One person signed up twice: Alice gets the edges of the other node, which goes.
await graph.mergeNodes(alice, aliceAgain);

// It fails if Bob, or someone whom Bob mentors, mentors Alice already.
await graph.addEdge(alice, bob, "MENTORS", {}, { acyclic: true });

// A part of the graph, with the same methods: those who are public, and whom they follow.
const open = graph.subGraph({ nodes: { Person: { public: true } }, edges: ["FOLLOWS"] });
await open.neighbors(alice);

// Reads that agree with each other.
const now = graph.snapshot();
await Promise.all([now.getNode(alice), now.degree(alice)]);
```

A node's id is a plain number, so a `Set` of nodes works, and `t.nodeId` makes
it the key of a map: what a program keeps about its nodes.

## Queries

Queries in GQL ask the same graph, by the same names:

```ts
const query = "MATCH (a:Person)-[:FOLLOWS]->(b) WHERE element_id(a) = $a RETURN b, count(b) AS n";
const result = await db.gql(query, { a: alice });
result.rows; // [{ b: { id: 1n, ... }, n: 1n }]
result.as({ b: t.node, n: t.number }); // [{ b: { id: bob, ... }, n: 1 }]
```

`result.rows` holds the values as they came: an integer of 64 bits is a
bigint, so none is rounded. `result.as` checks each against the type it is
given, and types the rows so. A UUID is a `Uuid`, and is given to a query as
one: `Uuid.parse(text)`. So are an `Inet` and a `Cidr`. A JSON document is
what `JSON.parse` makes of it, which `t.json<T>()` types, and is given to a
query as `new Json(value)`.

Dates, times and durations are JavaScript's own `Temporal`, in queries and in
their results. The package exports it, for Node before 26, which has none yet:

```ts
import { Temporal } from "@oleaph/client";

const born = Temporal.PlainDate.from("2000-02-29");
await db.gql("INSERT (:Person {name: $name, born: $born})", { name: "Dave", born });
```

| GQL | JavaScript | column |
| --- | --- | --- |
| `DATE` | `Temporal.PlainDate` | `t.plainDate` |
| `LOCAL TIME` | `Temporal.PlainTime` | `t.plainTime` |
| `LOCAL DATETIME` | `Temporal.PlainDateTime` | `t.plainDateTime` |
| `DATETIME` | `Temporal.Instant` | `t.instant` |
| `ZONED DATETIME` | `Temporal.ZonedDateTime` | `t.zonedDateTime` |
| `DURATION` | `Temporal.Duration` | `t.duration` |
| `TIME`, `ZONED TIME` | `ZonedTime` | `t.zonedTime` |

- `ZonedTime` is this package's, as `Temporal` has no time of day with an
  offset: `ZonedTime.from("09:30:00+09:00")`, or `Z` for a `TIME`.
- A `ZONED DATETIME` keeps its offset from UTC, not the name of its zone.
- A day of a duration is 24 hours, so one comes back in months and hours.
- `Temporal` ends in the year 275760, and its durations have one sign. A value
  it does not hold fails as a `DecodeError`: `CAST(... AS STRING)` in the query
  reads its text.
- A `Date` may be given for a `DATETIME`, and `t.date` reads one as a `Date`.

JavaScript does not tell `5.0` from `5`. A column that SQL declares takes either as
what it is declared to be, whether SQL, GQL or `db.graph` writes it:

```ts
await db.sql("CREATE TABLE cup (ml DOUBLE PRECISION)");
await db.graph.addNode({ labels: ["cup"], properties: { ml: 250 } }); // 250.0
```

Where nothing is declared, a number without a fraction is an integer, and
`new Float(250)` is a float. Both are equal to a query, and `t.number` reads both as
a number. Only a division tells them apart: that of two integers is exact, and a
`Decimal`. A float holds integers up to 2^53 exactly and rounds those beyond, a
bigint too.

Queries change the graph too, each making all of its changes or none:

```ts
await db.gql("INSERT (:Person {name: $name})", { name: "Carol" });
await db.gql("MATCH (a:Person) WHERE a.name = $name SET a.age = 30", { name: "Carol" });
```

The same graph answers SQL, in which each label is a table. The parameters are
`$1`, `$2` and so on:

```ts
await db.sql("INSERT INTO person (name, age) VALUES ($1, $2)", ["Dan", 41]);
const older = await db.sql("SELECT name FROM person WHERE age > $1", [30]);
```

### As one of your users

A client owns the space, so its queries see and change everything. What
`forUser` returns sees and changes only what `GRANT` gave one user:

```ts
import { principalOf } from "@oleaph/client";

// Once: everyone sees the posts that are theirs, and the titles of those.
await db.gql(`GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Post
  FOR (p:Post) WHERE p.owner = MSG_CALLER() TO PUBLIC`);
await db.gql("GRANT READ ON GRAPH CURRENT_GRAPH NODES Post {title} TO PUBLIC");

// For each request:
const owner = principalOf(session.userId);
await db.gql("INSERT (:Post {title: $title, owner: $owner})", { title: "Hello", owner });
const { rows } = await db.forUser(owner).gql("MATCH (p:Post) RETURN p.title AS title");
```

- `principalOf` makes a principal of your own id of a user, the same one each
  time, and `MSG_CALLER()` is that text. A user who signs requests with
  `@oleaph/signer` has a principal already.
- `forUser(null)` is someone who did not sign in.
- It has `gql`, `sql` and `graph`. Maps know no permissions.
- What a user may not see is not there. A change that was not granted fails with
  `"rejected"`, and so does every change to a Byzantine fault tolerant space.
- Until the space grants anything, users see all of the graph and change nothing.

[Permissions](https://github.com/perforate-org/oleaph/blob/main/docs/queries.md#permissions)
says what can be granted.

## Answers of any length

`gql` and `sql` answer with all rows at once, up to about a million of them.
`db.stream` gives them to a loop as they come, however many there are:

```ts
for await (const row of db.stream.gql("MATCH (o:Order) RETURN o.id AS id, o.item AS item")) {
  file.write(`${row.id},${row.item}\n`);
}
```

- It has `gql` and `sql`, for queries that change nothing, and
  `db.forUser(...).stream` has them too.
- `.as({ id: t.number, item: t.text })` checks and types the rows, as it does those
  of a `QueryResult`.
- All rows are of the moment at which the loop began, whatever others change
  meanwhile.
- `break` ends it, and so does a `signal`. The rest is not read then.
- Rows are read ahead, about 16 MiB of them. Shards remember a moment for a while
  only, so a loop that takes much longer than that fails with
  `"snapshot-expired"` if the space changes a lot. Then write the rows down first,
  and work on them after.
- What a query has to gather before its first row, for `ORDER BY`, `DISTINCT` or
  a sum, still has to fit into the [memory of one query](https://github.com/perforate-org/oleaph/blob/main/docs/protection.md).

## Copies of what is read often

`db.cached` reads maps as `db` does, and keeps a copy of what it read in the
program. The next read of the same key takes microseconds, and asks no node:

```ts
const settings = await db.cached.get(tenants, tenantId);
```

- A copy goes as soon as the shard tells that somebody wrote the key, wherever
  they did. Word of that takes about as long as an answer does, so a read in that
  moment may still get the value before. While a shard cannot be reached, its
  copies are good for 20 seconds.
- What your program wrote through the same `cluster`, it reads at once.
- `db.get`, `update` and `transact` never use a copy. Use those where you write by
  what you read.
- The copies of a cluster take up to 16 MiB, or the `cacheBytes` that `connect` is
  given. Past that, those go that are used the least for their size.

It has `get` and `getMany`. Read what changes about as often as it is read with
`db.get`: a copy that is never used only costs.

## Answers that keep up

`db.live` asks the same as the methods of `db`, and gives the answer again
whenever it changes:

```ts
for await (const { rows } of db.live.gql("MATCH (o:Order {open: true}) RETURN o.item AS item")) {
  show(rows); // first as it is now, then each time it is another
}
```

- It has `get`, `getMany`, `range`, `gql` and `sql`, and `db.forUser(...).live`
  has the queries.
- No change is missed, wherever it is made: the shards tell of it, and nothing
  is asked again and again. A loop that takes longer than the changes do goes on
  with the newest answer.
- `break` ends it, and so does a `signal`, also while the loop waits. While no
  node can be reached it waits; a question that has no answer throws.

Ask for the `changes` of a query to hear what became of each row, and not go
through all of them. Name the columns that say which row is which:

```ts
const open = db.live.gql("MATCH (o:Order {open: true}) RETURN o.id AS id, o.item AS item");
for await (const { rows, changes } of open.changes("id")) {
  for (const change of changes) {
    if (change.type === "removed") hide(change.row.id);
    else show(change.row); // "added", or "modified": what it was is `change.before`
  }
}
```

- At first every row is `added`. A loop that is slow hears what became of the rows
  since its last turn, not each step between.
- `rows` is the whole answer still, in its order. A row that did not change is the
  same object as before. Where rows only changed places, `changes` is empty.
- Without a column, a row with another value is one `removed` and one `added`.
- Columns have types after `as`, as in `db.live.gql(query).as({ id: t.text, item:
  t.text }).changes("id")`.
- `db.live.range(map).changes()` tells the same of a map's entries, by their keys:
  each `row` is `[key, value]`.

Only what changed is sent, whether you ask for `changes` or not.

`live.all` follows several questions as one. Their answers are always of the same
moment, so they fit together:

```ts
const room = db.live.get(rooms, id);
const said = db.live.range(messages, { prefix: [id], reverse: true, limit: 50 });
for await (const [name, last] of db.live.all([room, said])) {
  draw(name, last);
}
```

For web pages there is
[`@oleaph/live`](https://github.com/perforate-org/oleaph/blob/main/docs/live.md).

## Where only HTTP goes

Cloudflare Workers, Vercel's Edge Functions and the like open no connections but
HTTP's. `@oleaph/client/http` is this client for them. Only `connect` differs: it
takes the `https://` URL of a node, which may end in the name of a space.

```ts
import { connect, defineMap, t } from "@oleaph/client/http";

const visits = defineMap("visits", t.text, t.u32);

export default {
  async fetch(request: Request, env: { OLEAPH_KEY: string }): Promise<Response> {
    const cluster = await connect("https://db.example.com/shop", { key: env.OLEAPH_KEY });
    const db = await cluster.space();
    return Response.json(await db.add(visits, new URL(request.url).pathname, 1));
  },
};
```

Start the node with `--https` (or `--http` behind a proxy that speaks HTTPS), and
with `--client` as for other clients: [HTTPS](https://github.com/perforate-org/oleaph/blob/main/docs/https.md#programs)
says how.

- The key stays in your program. It signs a pass that is good for that host for an
  hour, and requests carry the pass. Use one `cluster` for many requests, so that
  it signs once.
- `connect` asks nothing, so it may stand outside of what answers a request. A key
  or a space that is wrong shows with the first call.
- `transact` opens a `WebSocket`, and the rest are requests of `fetch`.
- A Byzantine fault tolerant (`bft`) space needs [its charter](#byzantine-fault-tolerant-spaces).
- `db.cached` reads from the node each time: nothing would tell the program that a
  copy is old. `graph.snapshot()` is of the moment of its first query.
- A write whose connection breaks fails with `"unknown-result"`, and is not tried
  again. Reads are.
- Spans have no text of queries.

### Byzantine fault tolerant spaces

Give the text of the charter of a `bft` space, or of the registry that finds it:

```ts
const cluster = await connect("https://db.example.com/ledger", {
  key: env.OLEAPH_KEY,
  charters: [env.OLEAPH_CHARTER],
});
```

Each request is then signed for the members of the committee, and each answer by
the member that gave it. The client checks those itself, so the node behind the
URL need not be trusted: it can hold requests and answers back, and read them, but not
change them. [Byzantine fault tolerant
spaces](https://github.com/perforate-org/oleaph/blob/main/docs/bft.md#over-https)
says what that node has to know.

- Only the spaces that the charters lead to are used. For the others of the
  cluster, `connect` once more without `charters`.
- The client that checks is WebAssembly of 15 MB, or 5 MB compressed, which loads
  with the first `connect` that has `charters`. In a Worker it is part of the
  bundle.
- `transact` needs no `WebSocket` here.

### What a program loads

A page loads 33 KB compressed at once. The rest comes only where it is needed:

| What | Compressed | When it loads |
| --- | --- | --- |
| A polyfill of `Temporal` | 20 KB | with the first query, where the engine has no `Temporal` |
| Signatures in JavaScript | 8 KB | with the first request, where the engine signs no ML-DSA |
| The client that checks committees | 5 MB | with the first `connect` that has `charters` |

A bundler that writes one file, as those for Workers do, puts the first two into it. A
program that imports `Temporal` or `ZonedTime` has the polyfill at once, and one that
calls `generateKey` or `publicKey` the signatures.

### In a web page

`view` shows a page the graph of a space as whoever looks at it may see and change
it, by what `GRANT` gave them, with no server of yours between:

```ts
import { view } from "@oleaph/client/http";
import { recall } from "@oleaph/signer";

const db = view("social", { signer: await recall("me") });

await db.gql("MATCH (p:Post {id: $id}) SET p.text = $text", { id, text });
for await (const { rows } of db.live.gql("MATCH (p:Post) RETURN p.text AS text")) {
  show(rows);
}
```

`db` is what [`forUser`](#as-one-of-your-users) returns, which changes a `bft` space
through an app alone. The page is one of the node's own
origins, and the space one that `--http-gql` names. [GQL and
SQL](https://github.com/perforate-org/oleaph/blob/main/docs/queries.md#in-a-web-page) says what
to see to before you open one.

## What it tells OpenTelemetry

Each call is a span, such as `get users`, and its duration goes to the metric
`db.client.operation.duration`. Both are named as the [conventions for database
clients][semconv] ask, and go where your program sends its own; until it sets an
SDK up, nothing is recorded.

A call that is tried again is one span. So is each run of the function that
`transact` or `update` takes, with what it reads and its commit inside. A query's
text has a `?` for each value that is written in it, and neither keys, values,
parameters nor the messages of errors are told. What `live` follows is no call,
and has no span.

[semconv]: https://opentelemetry.io/docs/specs/semconv/db/database-spans/

## Good to know

- Without a URL, `connect` takes the one in the environment variable
  `OLEAPH_URL`, and without a key the one in `OLEAPH_KEY`. The URL holds nothing
  secret; the key is one.
- The URL is `oleaph://<id>@<host>:<port>`, where `<id>` is of the node's own
  key, so that no other machine can answer in its place. More nodes may follow,
  each after a comma, and are asked too: any one that is up is enough. A space
  may end it, as in `…:7000/games`, which `cluster.space()` is then.
- `generateKey()` makes a client's `key`, and the `publicKey` that a node lets it
  in by (`oleaph run --client <key>`). With `keyDir` in place of `key`, the
  client keeps its key in that directory, made when there is none;
  `publicKey({ keyDir })` is its public half.
  A node that was not given it turns the client away, and `connect` fails with
  `"unauthenticated"`.
- A client talks to nodes of other releases too, as long as they know the
  version of what it says. One of a trial version such as `0.1.0-alpha.1`
  talks only to nodes of the very same. With others, `connect` fails with `"incompatible-release"`.
- `charters` names the charter files of Byzantine fault tolerant spaces. The
  client follows their committees as they change. Only one with a `keyDir`
  remembers that between runs; others start from the charter each time.
- A call that fails rejects with an `OleaphError`, whose `code` says what kind
  of failure it was.
- Every call takes a `signal` last, and rejects with its `reason` when it aborts:
  `db.get(users, "alice", { signal: AbortSignal.timeout(500) })`. A long read is
  stopped. A write given up may still apply, as one that fails with
  `"unknown-result"`, so give up a write only if you can look what became of it.
- `range` reads a whole range at once; `scan` reads it a page at a time.
- A batch with an `insert` or an `add` must keep to one shard. Keys of a map
  `inPlot` always share one.

Maps and their types come from `@oleaph/data`, which lists them. It
lays keys and values out as the Rust crate `oleaph-data` does: Rust and
TypeScript programs read each other's.

## Working on it

Keys and values become bytes in TypeScript, and a call hands the native half
one buffer and takes one back. `../data/js/src/frame.ts` and `driver/src/frame.rs` are the two
sides of those bytes. What is asked of the graph lies as
`../data/js/src/query/ask.ts` and `../gql/src/query/statement/frame.rs` say, and the
values of queries as `leaph-gql` lays them out (`../data/js/src/query/value.ts`).

```sh
npm ci --prefix ../data/js && npm ci --prefix ../http/js && npm ci
cargo build -p oleaph-node
npm run build:debug   # or `npm run build`, for speed
npm run check && npm test
```

The tests start a node of their own from `target/debug/oleaph`, or from
`OLEAPH_BIN`.
