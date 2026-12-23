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
one buffer and takes one back. `ts/frame.ts` and `src/frame.rs` are the two
sides of those bytes.

```sh
npm ci --prefix ../data/js && npm ci
cargo build -p oleaph-node
npm run build:debug   # or `npm run build`, for speed
npm run check && npm test
```

The tests start a node of their own from `target/debug/oleaph`, or from
`OLEAPH_BIN`.
