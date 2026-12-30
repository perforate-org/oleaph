# `indexes`: indexes of a graph

Does an index give the same answer as reading every vertex?

The entries of an index may live on other shards than the vertices they describe. Each node also
keeps its own copy of the catalog, which lists the indexes, and that copy may be old. So a writer
may not know about a new index, and a reader may still trust one that is gone.

Each partition that anybody changed therefore keeps a _mark_: the newest catalog version that was
used to change it.

- A transaction that changes a vertex is refused if its catalog is older than the mark.
- The first change to a partition finds no mark, and is refused unless its catalog is the newest.
- A query trusts an index only if a mark is no newer than the query's own catalog, and no older than
  the version that said the index is ready. One mark lies beside no partition, for queries to read.

Whoever builds or drops an index marks only the partitions that have a mark already, as a graph has
room for two million partitions and few of them hold anything.

No clock is needed for this. The code is `Indexes` in `crates/access/gql`, `Indexed` in
`crates/access/client` and `Indexing` in `crates/access/query`. The model is
[`indexes.qnt`](indexes.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `asIfEveryVertexWereRead` | a query that trusts an index finds what it would find by reading every vertex |
| `noneIsLeftBehind` | no writer that did not know about the index leaves a wrong entry |
| `oneEach` | once a unique index is ready, no two vertices share a value |
| `noneIsAhead` | marks and the catalogs of nodes are versions that really existed, and there is a mark wherever there is a vertex |

Instance `many` has two clients and three vertices in two partitions. `one` is the same with a
unique index. `few` is small enough for a random run to reach the end of an index's life. A
transaction is a single step here, which [`txn`](../txn/README.md) and
[`snapshot`](../snapshot/README.md) justify.
