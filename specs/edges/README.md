# `edges`: edges between two shards

Do both ends of an edge between two shards always match?

An edge from a vertex on one shard to a vertex on another is stored at both ends. Adding or removing
it is a transaction across the two shards. Locking the vertices would make busy vertices slow. So a
part of a transaction says what it will do, and waits only for parts that would clash:

- Parts that add an edge do not wait for each other.
- A part that removes an edge waits for every other part about the same kind of edge, and they wait
  for it.
- Removing a vertex waits for every other part about its edges.
- An app's call or a query says what it read. The shard checks that this is still true, and keeps it
  so until the call is decided.

A shard changes its graph only when it hears of the commit, and can no longer say no at that point.
So it promises room for the edge when it prepares.

The code is `EdgeIntent` and `Removal` in `crates/disk/graph`, `Sketch::takes` in `crates/shard`,
and `Across` in `crates/access/client`. The model is [`edges.qnt`](edges.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `neverShort`, `neverShortAsOf` | there is always an edge to remove, now and at every past moment |
| `neverFull` | there is always room for an edge that was promised |
| `bothEnds` | a reader finds as many edges leaving one side as arriving at the other |
| `neverBack` | a removed vertex never gets a new edge |
| `noneLeft` | once a shard has heard of every commit, no edge of a removed vertex is left |
| `foundAsCommitted` | what a call read at both ends is what the commits before it left |
| `truthful` | a removal told "there is no such edge" was told the truth |
| `alone` | an edge that must be the only one of its kind is added only where there is none |

## What it leaves out

- The values and properties of edges, and changes to the vertices themselves. They follow the same
  rules for waiting.
- The steps by which a vertex with very many edges is removed. Each step is a removal as modelled
  here.

Making a part that adds wait for one that removes is stricter than needed. It keeps the rule the
same in both directions.

Each instance has at most two transactions of each kind, one reader, and moments up to 5. The random
tests in [`edges.rs`](../../crates/shard/tests/edges.rs) check the code, and
[`graph.rs`](../../crates/checks/sim/tests/sim/isolation/graph.rs) does so with failures.
