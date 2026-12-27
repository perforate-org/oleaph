# `letters`: messages between `bft` shards

Is a message between apps still handled at most once between `bft` shards, when whoever carries the
message lies?

This is [`messages`](../messages/README.md) for two `bft` shards. Neither believes the node that
carries a message. The sending shard proves that the message was sent, and the receiving shard
proves what came of it. The carrier may bring anything in any order, as often as it likes, or
nothing. It cannot forge a proof.

A message may also need keys of further shards. The receiving shard then keeps the message, and its
members run it across those shards as in [`ahead`](../ahead/README.md).

The code is `rules/apps/letters.rs` and `rules/apps/handlers.rs` in `crates/replication/bft`, and
the outcall chore in `crates/node`. The model is [`letters.qnt`](letters.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `atMostOnce` | no message runs twice |
| `ranWasSent` | no message runs that no app sent |
| `toldTruly` | a reply means that the message ran; "late" means that it did not, and never will |

## Two rules that are easy to miss

- **A shard does not give keys away while it remembers a message for them.** The memory does not
  move with the keys, so the new owner could run the message again.
- **A message that is prepared but not decided has not expired**, even if its time has passed. It
  may still commit.

## What it leaves out

- Whether a message arrives. In the code the members take turns to carry it, and repeat until it
  does.
- A shard without the app, which refuses the message.
- Clocks after a move of keys. The model assumes that the clock of the new owner is not behind the
  old one's.

Both instances have two messages. In `w2` the second needs keys of further shards. Runs are not
replayed against the code.
