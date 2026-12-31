# `snapshot`: reads of a past moment

Does a read of a past moment see one consistent state across shards?

Every transaction commits at a moment, and all its writes carry that moment on every shard. Each
shard knows up to when nothing more can commit: its _closed_ time. A reader picks a moment, and each
shard answers once its closed time has reached it. Such a read takes no locks and cannot fail later.
Restoring a cluster to a moment works the same way.

The code is `Clock` and `KvState::as_of` in `crates/storage`, and `Rewind` in
`crates/replication/raft`. The model is [`snapshot.qnt`](snapshot.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `serialByMoment` | the moments of the commits give an order in which the transactions could have run one at a time |
| `snapshots` | a reader sees exactly the state of that order at its moment, whichever shard it asks and whenever |
| `restores` | a cluster restored to a moment has that state too |

A leader may answer a read a little past its shard's clock, up to a moment that its log holds: its
_pledge_. The next leader does not know what the last one answered, so it commits nothing up to
there. A shard that a split makes has a leader of its own, but need not wait that long. The leader
of the shard before stamps the split as it does a write, past all that it answered, and it answers
nothing later until the split has applied. The new shard writes from that moment on.

## What it leaves out

- Locks, aborts and lying coordinators, which are in [`txn`](../txn/README.md).
- Commits refused because their moment is too far from the shard's clock (`Abort::Skewed`), and
  versions too old to be kept (`Unsettled::Forgotten`).
- Whether the closed time moves on. It waits for transactions that are still undecided, and for a
  shard's clock, which moves only with commands.

Instance `halves` has one shard, which splits into two. Instance `two` has two shards, three keys,
four transactions, two readers and moments up to 5. The random tests in
[`as_of.rs`](../../crates/storage/tests/as_of.rs) and in
[`rewind`](../../crates/replication/raft/src/backup/rewind/tests.rs) check the code.
