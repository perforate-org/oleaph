# `move`: from a `cft` shard to `bft` shards

Can keys move from a `cft` shard to `bft` shards without losing a write?

A client reads a range of keys, locks it on the old shard, and prepares an import on each new shard.
When every part is ready, it commits at one of the new shards, the primary, and the rest follow. If
anything fails before that, the primary aborts and the keys stay where they were. If the client
disappears, anybody can finish or cancel the move once the deadline has passed.

The code is `Client::carry` in `crates/access/client`. The model is [`move.qnt`](move.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `kept` | the last value of each key is on the old shard, on the new one, or prepared there |
| `nothingElse` | the old shard has no value that no writer wrote |
| `still` | while the lock holds, the range is as the client read it |
| `whole` | either every part arrives or none does |
| `inTime` | the primary never commits after the deadline |

## What it leaves out

- **A second move.** An import replaces the range on the new side. Moving again into the same range
  can delete what the first move brought, because that is what was asked for.
- **Large ranges**, which the code moves in pieces. Each piece is a move as modelled here.

`w2k2s2` has two writers and two keys that go to two shards. In `w2k2s1` they go to one, which also
allows a plain copy that leaves the old shard as it is. Runs are not replayed against the code.
