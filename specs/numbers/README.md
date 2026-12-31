# `numbers`: numbers of new vertices

Does a new vertex on another shard get the number the app was told?

An app may add a vertex that lives on another shard. It learns the number of the vertex while it
runs, before that shard has heard of it, and may already store the number or send it to somebody. So
the vertex must get exactly that number, and nobody else may.

The app takes the next free number. The shard accepts the part only if that number is still the next
one, and then reserves it. On commit the reserved number becomes the vertex. On abort it is given up
and never used again. A vertex that the app removes again before it commits is added and removed with
the commit, if another comes after it in its partition: that has the number it was told, too.

The code is `Apart::grow` and `Partitions` in `crates/disk/graph`, and `Sketch::takes` in
`crates/shard`. The model is [`numbers.qnt`](numbers.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `asTold` | the number a committed call was told is its vertex, or will be once the shard hears of the commit |
| `onlyCommitted` | every vertex belongs to a call that committed |
| `inTurn` | numbers are given in order, and a number given up is not used again |

Instance `three` has one partition and three calls that add one vertex each. How the call itself is
decided is in [`txn`](../txn/README.md) and [`edges`](../edges/README.md).
