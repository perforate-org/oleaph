# `halves`: the split of a graph

Does every vertex keep its ID when its graph is split, and does no other vertex ever take it?

A shard keeps one graph. When the graph is full, it splits into two halves with new names. Each half
starts as a copy, so every vertex keeps its number. Each half then drops the vertices of the other
side, except those that an edge leads to: they stay as ghosts. The numbers that this frees go to new
vertices.

So two vertices may have the same number, one in each half. Their IDs still differ: an ID holds the
name of the graph that the vertex was added to. To find a vertex by an ID with an old name, one
follows a table that says which half each number went to.

The code is not written yet. The model is [`halves.qnt`](halves.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `found` | the ID of a vertex leads to it, whatever was split, moved, removed or added since |
| `forgotten` | the ID of a removed vertex leads to no vertex |
| `unique` | no two vertices ever had the same ID |
| `once` | a vertex lives in one graph, and has one node in it |
| `whole` | a graph has all the edges of its vertices, and no others |
| `needed` | a ghost is there only for an edge |
| `kept` | while a read of a past moment runs, no number it may ask for goes to another vertex |

Three rules make this work. A graph never gives a number again that was a vertex's of the same graph
name. It gives no freed number away while a read of a past moment runs. A vertex that moves to another
graph by itself leaves an entry that says where it went, and the entry follows the splits of that
graph too.

## What it leaves out

- How an edge between two graphs is added or removed in two parts, which is in
  [`edges`](../edges/README.md). A step here is a whole transaction.
- How a half is copied into less memory while it is written to.
- How the shards of the halves are started, which is in [`convey`](../convey/README.md).

Instance `small` has two graphs at first, up to six in all, and three numbers in each. The model
checker takes `tiny`, one graph of two numbers that splits once. Runs are not replayed against the
code.
