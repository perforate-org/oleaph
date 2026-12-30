# `halves`: the split of a graph

Does every vertex keep its ID when its graph is split, and does no other vertex ever take it?

A shard keeps the vertices of all its partitions in one graph. Its nodes are these vertices, a ghost
for each vertex of another graph that an edge leads to, and a marker for each partition. When the
shard splits, or hands partitions over, the graph is cut between two partitions:

1. Each half goes on at once with the graph as it was.
2. Beside it, the half writes a new graph of its own vertices, a few at a time.
3. When all are written, the new graph takes over.

Numbers have no gaps in the new graph, so it takes no more memory than its vertices and edges need.
A vertex therefore gets another number at each split. What does not change is its ID: its partition,
and how many were added to the partition before it. The graph looks up the number by the ID.

The model is [`halves.qnt`](halves.qnt). The code that writes the new graph is
[`afresh.rs`](../../crates/disk/graph/src/partitions/tract/afresh.rs).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `found` | the ID of a vertex leads to it, whatever was split, removed or added since |
| `forgotten` | the ID of a removed vertex leads to no vertex |
| `unique` | no two vertices ever had the same ID |
| `once` | a vertex lives in one graph, and has one node in it |
| `whole` | a graph has all the edges of its vertices, and no others |
| `needed` | a ghost is there only for an edge |
| `beside` | what is kept under the number of a vertex, such as its properties, is that vertex's own |
| `counted` | the marker of a partition says more than any number given in an ID there |
| `faithful` | the new graph has all that was copied, as it is now, and nothing else |

Three rules make this work:

- The marker of a partition counts the vertices added to it, and no count is ever given twice. The
  new graph has the marker as soon as it has a vertex of the partition.
- What changes while the new graph is written changes in both, as far as the new one got: an edge
  once both its ends were copied, or added since.
- The graph that is still in use gives none of the numbers of the other half's vertices away.

## What it leaves out

- How an edge between two graphs is added or removed in two parts, which is in
  [`edges`](../edges/README.md). A step here is a whole transaction, or one entry of a shard's log.
- How the shards of the halves are started, which is in [`convey`](../convey/README.md).
- Reads of a past moment. They are told what changed since by IDs, never by numbers.

Instance `small` is for the scenarios and the random runs. The model checker takes `tiny`, which has
one graph of two partitions and splits it once: it looks at every state that any run reaches. Runs are not replayed against the code.
