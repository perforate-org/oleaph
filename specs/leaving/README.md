# `leaving`: moving a space while its owner writes to it

Can a space go from one shared shard to another while its owner keeps writing, and arrive with
every write that was taken?

The giver copies nothing itself. Anyone reads the space's keys off it with a proof and brings
them to the taker, a chunk at a time. What is written meanwhile goes into a trail at the end of
those keys. Writes stop only while the last piece of the trail is brought.

The code is `Residence`, `Leaving` and `Awaited` in
[`crates/replication/bft`](../../crates/replication/bft/src/replica/rules/shared). The model is
[`leaving.qnt`](leaving.qnt).

## How it works

- **The space begins to leave** when the directory asks for it (`leave`). It still takes writes
  (`write`), and the giver also adds each change to the trail, in order.
- **The taker copies the keys in their order, then the trail** (`land`). Each chunk shows what the
  giver held at some moment, and two chunks may show different ones. The trail holds every change
  since the space began to leave, so making them again in order puts that right.
- **The giver lets go** (`letGo`) once a proof shows that the taker has all but a few changes. It
  takes no more writes and ends the trail. The taker holds the space when it reads that end.
- **If the trail gets too long** the giver lets go by itself. Writes then stop for longer, but the
  trail cannot grow for ever.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `oneTakes` | at most one of the two shards takes writes |
| `nothingLost` | the shard that has the space holds what every write that was taken left |
| `endsOnce` | the trail ends exactly when the giver let go, and once |
| `bounded` | the trail stays within its limit |
| `soon` | when the giver lets go on a proof, only a few changes are left to bring |

## What it leaves out

- Whether a move ever ends. If nobody brings the chunks, it does not.
- Who asks for the move, where clients look for the space, and when the giver erases what it
  kept: [`tenants`](../tenants/README.md).
- The number of the move, which keeps the proofs of one move from being used for another.
- What the space pays, and the trail of a height with several writes.
- Replay against the code. A property test in `crates/meta/tests/global/leaving.rs` compares what
  arrives with what was let go, after writes at random moments.

`k3` has three keys, a trail of at most three changes, and seven writes. `k2` is smaller.
