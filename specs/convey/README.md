# `convey`: handovers and the registry

Do handovers and splits of `bft` shards stay in step with the registry?

The registry records which `bft` shard owns which keys. A split starts in the registry, and the
shard follows. A [handover](../handover/README.md) starts between two shards. If both could happen
freely, a shard could give away keys that the registry had just told it to split.

So a handover is recorded in the registry first. Until it is settled, the registry accepts no split
of either shard and no other handover of them. To settle it, the registry needs only a proof of the
state of the shard that gives:

- Its range has changed, so it gave the keys away.
- Or the time limit has passed, its range has not changed, and it holds nothing prepared. Then it
  never will.

The code is `global/conveying.rs` in `crates/meta`, and `chores/committees/convey.rs` in
`crates/node`. The model is [`convey.qnt`](convey.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `held` | every key is owned by one shard, or was given and is ready to be taken |
| `tiled` | the registry gives every key to exactly one shard |
| `inStep` | a shard that follows the newest version, with nothing pending, owns what the registry says |

## What it leaves out

- The consent of the committees, which the model takes as given, and the proofs, which are in
  [`registry`](../registry/README.md) and [`attest`](../attest/README.md).

Instance `k5b3` has five keys, and at most three splits and three handovers. Runs are not replayed
against the code.
