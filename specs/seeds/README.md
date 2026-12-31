# `seeds`: a new shard that answers at once

Can a new shard answer before its first state is on disk, and still lose nothing in a crash?

When a shard splits, each of its nodes gets a replica of the right half. The first state of that
replica is written to a file, its seed, which takes as long as the state is large. The replica does
not wait for it. It opens on the state in memory.

A crash then leaves a replica with a log, but without the state that the log starts after. The node
still has the log of the shard that split, so it applies the split again and has the state back.
Three rules make this work:

1. The replica opens only once its node's own disk holds the split. It notes the split as it opens.
2. A node that finds such a note but no state applies the log through the split as it starts. It
   does not wait for a leader: the others may no longer have that part of the log.
3. The split stays in the log until the seed is written. This holds for an image that the node takes
   itself, and for one that a leader sends.

The model is [`seeds.qnt`](seeds.qnt). The code is in
[`nursery.rs`](../../crates/replication/raft/src/replica/cft/machine/nursery.rs) and
[`layout.rs`](../../crates/replication/raft/src/layout.rs).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `comesBack` | a replica of the right half always has a state, or has it back as its node starts |
| `repeats` | while that state is in memory alone, this node's disk holds the split that makes it |
| `sound` | no node applies what did not commit, also as it starts |

## What it leaves out

- How the nodes agree on the log, which is in [`raft`](../raft/README.md). Here an entry commits
  once a majority of the disks hold it.
- What the replica of the right half does with its own log.
- Splits of `bft` shards. Their new shards start from a copy that is on disk already.
- How the state is written. A shard that keeps its keys in files writes a checkpoint of them instead
  of a seed, under the same three rules.

The model checker looks at every state that any run of three nodes reaches, with a log of three
entries. Runs are not replayed against the code. The simulation in
[`crates/checks/sim`](../../crates/checks/sim) crashes nodes of the real code in the same places.
