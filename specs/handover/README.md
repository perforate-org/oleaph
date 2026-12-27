# `handover`: handing keys to another shard

Can one shard hand a range of keys to another while both keep working?

The keys are copied to the new shard piece by piece, while the old shard still accepts writes. When
little is left, the old shard stops writes to the range for a moment, the last changes are copied,
and a transaction across the two shards changes the owner. Reads continue all the time.

The pause is only for speed. It ends by itself, and nothing depends on it: each shard prepares its
part only if the contents are exactly those the transaction names.

The code is `across/handover.rs` in `crates/access/client`. The model is
[`handover.qnt`](handover.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `kept` | at most one shard owns the range, with the last value of every key; between the two commits the new shard has it ready |
| `whole` | the range is taken only if it was given, and the copy is dropped only if it was not |
| `agreed` | another transaction in progress is decided the same way everywhere, whichever shard is asked |
| `inTime` | the old shard never commits after the deadline |

`agreed` matters because the decisions of other transactions move together with the keys.

## What it leaves out

- How soon the new shard finishes its part. Until it does, neither shard serves the range.
- Reads of the new shard at versions from before the handover. The code refuses them.
- A deadline that is extended because copying takes long.
- The registry, which is in [`convey`](../convey/README.md).

Instance `w2k2` has two writers, two keys and one handover. Runs are not replayed against the code.
