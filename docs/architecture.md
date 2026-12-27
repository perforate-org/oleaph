# Architecture

How Oleaph DB works, what it guarantees, how that is checked, and where the code is.

## Overview

- **Shards.** The keys of a [namespace](cluster.md#namespaces) are cut into ranges, and each range
  is a shard with its own replicas and its own consensus. A shard's state is a set of versioned
  keys and a part of the graph.
- **The meta shard**, `s0`, gives out ids and records where every shard is. A client that asks the
  wrong shard is told which range it now has, and looks again. It plays the part that PD has in
  TiKV and the registry has in the Internet Computer.
- **Doors.** The Redis, PostgreSQL, HTTP and S3 servers and the native clients all go through the
  same client library, so they share its routing and its guarantees.

## Consensus

Both kinds sit behind one interface, so the layers above do not know which they run on.

**`cft`** is Raft. The leader sends an entry while its own disk still writes it, and commits once a
majority of the disks hold it. New nodes catch up as learners before they vote. With the durability
`fast`, a superquorum of the voters records a write as the leader appends it, and the client has
its answer after one round trip (after CURP).

**`bft`** orders writes on a DAG of blocks. Every member makes a block each round that refers to
earlier ones, and which blocks commit follows from those references. With `3f + 1` members, `f` may
do anything. Members sign what their state holds, so a client can check an answer against `f + 1`
signatures. Vote keys change every epoch and the old ones are deleted.

Signatures carry the name of their algorithm, and nodes sign with post-quantum ones (ML-DSA-65 with
Ed25519, unless told otherwise). Nodes talk over QUIC with TLS 1.3, know each other by their public
keys, and exchange keys with X25519MLKEM768 only.

## Splitting

A split is an entry in the shard's log. When it applies, every replica cuts the state at the same
key, and the right half becomes a new shard with the same members, which holds its own elections
from then on. A node that missed the split opens an empty replica when it hears from the new shard,
and gets its state from the leader. A replica moves to another node by joining as a learner,
catching up, voting, and only then replacing the old one.

## Transactions

Each key keeps its recent versions. A transaction reads one version, notes the keys and the ranges
it read, and hands in its writes. When a shard applies them, it checks whether anything read was
written since, and commits or aborts. Every replica decides alike.

Across shards the client coordinates a two-phase commit, after Percolator:

1. Each shard checks what was read there, keeps the writes back and locks the keys (`Prepare`).
2. The shard of the first key written, the primary, records the decision (`Decide`). This is the
   moment the transaction commits.
3. The other shards learn the decision.

Locks carry a deadline. Whoever meets one past its deadline asks the primary for the outcome, and
has it abort the transaction if there is none, so a client that dies blocks nobody for long. Shards
never read a clock for this. Clocks that differ make it happen sooner or later, and change no
result.

A decision is forgotten in two steps. First all shards raise a fence: from then on they refuse to
prepare any transaction with a deadline before it. Once every shard has, they delete the decisions
behind it, and nothing that arrives late can bring a lock back.

## Isolation

Committed transactions are **serializable**. Transactions that only read pass the same checks as
those that write.

Not guaranteed:

- **Real-time order.** A transaction that starts after another one committed may read a version
  from before it (that would be strict serializability).
- **What an aborted transaction read.** Across shards, reads come from different versions and may
  not fit together. The transaction then aborts when it tries to commit.
- **The `bft` guarantee across kinds.** A transaction over a `cft` and a `bft` namespace is only as
  safe as the `cft` operator is honest.

## How it is checked

| Method | What it covers |
| --- | --- |
| Deterministic simulation ([`crates/checks/sim`](../crates/checks/sim)) | clusters under delay, loss, duplicates, partitions, crashes, power loss, and members that lie; a failure repeats from its seed |
| History checking ([`crates/checks/history`](../crates/checks/history)) | what the simulated transactions read and wrote, for anomalies, as Elle does |
| Breaking real nodes ([`outside`](../outside/README.md)) | the `oleaph` binary under kills, pauses, cut networks and lying members, judged by Porcupine and a port of Elle |
| Models in Quint ([`specs`](../specs)) | consensus, transactions across shards, membership and more, by simulation and model checking; some traces are replayed against the code |
| Proofs in Verus ([`verus`](../verus/README.md)) and Kani | small functions, such as counting quorums, for all inputs or for bounded ones |
| Property tests and mutation tests | codecs and the database against a model; every pull request is tested with mutated code |

This is evidence, not a proof that the whole is right. The history checks do not cover real-time
order, anomalies of range reads, or transactions across namespaces. Nobody outside the project has
audited Oleaph.

The simulation runs 12 seeds by default:

```sh
OLEAPH_SIM_SEEDS=500 cargo test -p oleaph-sim --release   # more seeds
OLEAPH_SIM_SEED=<seed> cargo test -p oleaph-sim           # one again
```

## Where the code is

| Directory | What is there |
| --- | --- |
| `crates/node` | the `oleaph` binary: a node, its console, and the other commands |
| `crates/net` | the QUIC transport between nodes |
| `crates/meta` | the meta shard |
| `crates/shard`, `crates/storage` | the state of a shard, splits, versions, transactions |
| `crates/consensus` | the interface of a replicated shard |
| `crates/crypto`, `crates/codec` | keys and signatures; the binary encoding of files and messages |

`crates/replication`:

| Crate | What it does |
| --- | --- |
| `cft`, `raft` | the Raft core as a state machine without clock or I/O; replicas on top of it |
| `bft` | the DAG consensus, its ledger, committees and checkpoints |
| `keeper` | [copies](copies.md) of buckets and archives outside the cluster |

`crates/disk`:

| Crate | What it does |
| --- | --- |
| `wal` | the write-ahead log, checksummed or signed |
| `pages`, `tree` | 4 KiB pages with immutable checkpoint files, and a B+ tree on them |
| `field` | the state tree of a `bft` shard on disk, values and hashes together |
| `graph` | the graph of a shard, on [LARA](https://github.com/perforate-org/lara) |
| `pieces` | the Reed–Solomon code of [Oleaph Storage](storage.md) |
| `seal`, `vault`, `filecoin` | encrypted files, and places to keep whole files |

`crates/access`, the ways in:

| Crate | What it does |
| --- | --- |
| `client`, `join`, `charter` | the Rust client and the coordinator of transactions; how a client joins and whom it believes |
| `data`, `sdk` | how typed keys and values lie; typed maps and the typed graph |
| `driver`, `napi`, `python` | the clients for TypeScript and Python, and what they share |
| `gql`, `query`, `system` | GQL and SQL, their execution across shards, and `pg_catalog`; parsing and planning come from [leaph](https://github.com/perforate-org/leaph) |
| `doors/resp`, `doors/postgres`, `http`, `objects` | the Redis, PostgreSQL, HTTP and S3 servers |
| `mcp` | an MCP server over one namespace, for AI assistants |
| `lenticel` | the state of [daemons](daemons.md) |

`crates/procedures`, what runs inside a shard:

| Crate | What it does |
| --- | --- |
| `wasm`, `web`, `lua` | running [apps](apps.md), telling which call an HTTP request is, and Lua scripts |
| `guest`, `js`, `engine` | writing apps in Rust and JavaScript, and the GQL engine that a JavaScript app carries |

`crates/search` holds the [search](search.md) index and its models, and `crates/host` what a
process needs: threads, metrics, outgoing HTTP.
