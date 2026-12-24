# @oleaph/client

OleaphDB's client for Node. It talks to the nodes themselves, over the same
Rust client the `oleaph` commands use, so a read takes one round trip to the
leader that holds the key, and what a Byzantine fault tolerant shard answers
is checked against its committee before it is handed over.

```ts
import { Batch, Change, connect, Guarded, keys, Map, values } from "@oleaph/client";

const scores = Map.named("scores", keys.tuple(keys.text, keys.u32), values.i64);

const cluster = await connect({ dir: "client", peers: ["1=10.0.0.1:7000,<key>"] });
const db = await cluster.namespace("default");

await db.write(new Batch().put(scores, ["alice", 1], 120n));
await db.get(scores, ["alice", 1]); // 120n

// Checked by the shard as it writes: taken only while the score stays positive.
const within = { least: 0n, most: 1_000n };
await db.run(new Guarded().addWithin(scores, ["alice", 1], -20n, within));

// Read, decided here, and written while the value read still stands.
await db.change(scores, ["alice", 1], (held = 0n) => Change.put(held * 2n));

cluster.close();
```

A namespace has a graph as well, of nodes and labeled edges between them:

```ts
import { EdgeLabel, fixed, NodeLabel, Property } from "@oleaph/client";

const PERSON = new NodeLabel(0);
const FOLLOWS = new EdgeLabel(0);
const RATED = new EdgeLabel(1, fixed.f32); // edges that carry a float
const AGE = new Property(0, fixed.u32);

const graph = db.graph();
const alice = await graph.addNode({ labels: [PERSON] });
const bob = await graph.addNode({ labels: [PERSON], near: [alice] });
await graph.addEdge(alice, bob, FOLLOWS);
await graph.addEdgeWithValue(alice, bob, RATED, 4.5);
await graph.setProperty(alice, AGE, 31);
await graph.neighbors(alice, FOLLOWS); // [bob]

// Reads that agree with each other, and a walk of two hops made of them.
const now = graph.snapshot();
const out = { label: FOLLOWS, direction: "outgoing" } as const;
await now.follow([alice], [out, out]);
```

A node is a plain number, so a `Set` of nodes works, and `keys.node` makes it
the key of a `Map`: what a program keeps about its nodes.

Queries in GQL ask the graph by names, so its labels are given some first:

```ts
import { types } from "@oleaph/client";

await graph.nameLabel(PERSON, "Person");
await graph.nameLabel(FOLLOWS, "FOLLOWS");

const query = "MATCH (a:Person)-[:FOLLOWS]->(b) WHERE element_id(a) = $a RETURN b, count(b) AS n";
const answer = await db.gql(query, { a: alice });
answer.columns; // ["b", "n"]
answer.as({ b: types.node, n: types.number }); // [{ b: { id: bob, ... }, n: 1 }]
```

`answer.rows` holds the values as they came: an integer of 64 bits is a
bigint, so none is rounded. `answer.as` checks each against the type it is
given.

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

- `dir` keeps the client's secret, made when there is none. `clientKey(dir)`
  is the public key a node lets it in by (`oleaph run --client <key>`).
- `charters` names the charter files of Byzantine fault tolerant namespaces.
- A call that fails rejects with an `OleaphError`, whose `code` says what kind
  of failure it was.
- `range` reads a whole range at once; `entries` reads it a page at a time.

Maps come from `@oleaph/data`, which lays keys and values out as the Rust
crate `oleaph-data` does: Rust and TypeScript programs read each other's.

## Working on it

Keys and values become bytes in TypeScript, and a call hands the native half
one buffer and takes one back. `ts/frame.ts` and `driver/src/frame.rs` are the two
sides of those bytes. The graph's reads and changes cross as they travel
between nodes, which `ts/graph/wire.ts` and `crates/disk/graph` lay out, and
the values of queries as `leaph-gql` lays them out (`ts/query/value.ts`).

```sh
npm ci --prefix ../data/js && npm ci
cargo build -p oleaph-node
npm run build:debug   # or `npm run build`, for speed
npm run check && npm test
```

The tests start a node of their own from `target/debug/oleaph`, or from
`OLEAPH_BIN`.
