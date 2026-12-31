# `changes`: what a space changes, told in order

Is one who follows a space told all that changes in it, though its shards split and hold
transactions back?

Each shard keeps what it changed. A follower asks all of them, and tells of what changed up to the
moment that every one of them told all of. It can start with a copy of what the space holds, which it
makes in parts while others go on changing it.

A shard's part is the crate [`feed`](../../crates/shard/feed/src/lib.rs), and the follower's is
[`trail`](../../crates/access/client/trail/src/lib.rs). The model is [`changes.qnt`](changes.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `noneMissed` | all that changed up to the moment told was told, each transaction whole |
| `noneMadeUp` | nothing else was, so nobody is told later of what came before |
| `copyIsTrue` | what the copy has read so far is as it was at that moment |

## What it leaves out

- The order of changes that share a moment, which no reader can see.
- What a replica that lies may say. The members of a `bft` shard agree on what it changed before the
  follower sees that: `Traced` in `crates/access/client` says how, and its tests try what a liar can
  say.
- A shard that dropped old changes. The follower is then told so and starts again.
