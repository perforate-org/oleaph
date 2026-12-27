# `early`: answers with durability `leader`

When may a leader answer a write before a majority has it?

A `cft` namespace with durability `leader` answers a write as soon as the leader has it in its log.
The leader must already know that the write will succeed. Something in the log that is not yet
applied could still stop it: a transaction that locks the key, or a split that takes the key away.

So the leader answers early only if two things are true. The state it checked includes the first
entry of its own term, and nothing that locks or splits came after that state. Otherwise the write
waits until it is applied. The code is `Replica::write` in `crates/replication/raft` and
`Handle::append` in `crates/replication/cft`. The model is [`early.qnt`](early.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `earlyApplies` | a write answered early succeeds, if it is not lost |
| `readsSeeEarly` | a read sees every write the same leader answered early before it |

## What it does not promise

A write answered early can be lost if the leader fails before a majority has it. That is what
durability `leader` means, and the scenario `aWriteAnsweredEarlyMayBeLostTest` shows it.

Instance `w2k1` has two writers, one key, a log of five entries and two terms.
