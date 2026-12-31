# `txn`: transactions across shards

Do transactions across shards commit everywhere or nowhere, as if run one at a time?

A transaction that touches several shards commits in two phases. Every shard _prepares_ its part and
locks the keys. One of them, the primary, then decides. The others follow its decision. The
coordinator that carries the messages is a client, and may stop at any point for good. Anybody who
later meets a lock it left can ask the primary and finish the work.

On `bft` shards the coordinator may also lie. Such a shard follows a decision only with a proof that
the other shard really made it.

[`txn.qnt`](txn.qnt) also covers transactions on one shard, scripts, `WATCH` and `EXEC`, and values
that expire. The code is `KvState` in `crates/storage`, `across` and `resolve` in
`crates/access/client`, and `grounds` in `crates/replication/bft`.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `serializable` | every committed transaction read what it would have read if they had run one at a time, in the order they committed |
| `atomic` | no shard commits what another aborts |
| `primaryDecides` | a shard commits only what the primary committed, and no client hears of a commit before that |
| `wholeOrNone` | when the primary commits, every part is prepared or already committed |
| `final` | a client told that its transaction did not commit was told the truth, so it may run it again |
| `endable` | no shard holds a lock for a transaction whose outcome it could never be shown |

`atomic` has one exception. A lying coordinator may give two shards different lists of who takes
part. Those are then two transactions, and `atomic` does not compare them.

## Instances

| Instance | What it is about |
| --- | --- |
| `two` | four transactions that write and one that only reads, on two shards |
| `one` | transactions, single commands and scripts on one shard, beside transactions across two |
| `byzantine` | two `bft` shards and a lying coordinator |
| `strangers` | two `bft` shards that do not accept each other's proofs |
| `mixed` | a `cft` and a `bft` shard |
| `expiry` | values that expire |

`mixed` does not check `safety`. A `bft` shard that agreed to work with a `cft` space believes
the coordinator, because a `cft` shard can prove nothing. The scenario `onWordTest` shows what the
operators accept with that agreement: a lie gets through.

## What it leaves out

- **Time limits.** The model has no clock for them and treats every deadline as already passed.
  Acting too early can only abort a transaction.
- **Forgetting decisions**, which is [`collect`](../collect/README.md), and **moments of commit**,
  which are [`snapshot`](../snapshot/README.md).
- Splits, and reads of a range of keys.

A `bft` shard asks for proofs only once its committee has turned that on (`Setting::Prove`). Until
then it believes the coordinator, as a `cft` shard does.

## Replay against the code

[`trace.rs`](../../crates/storage/tests/trace.rs) plays the coordinators and the network, and runs
each recorded step on one `KvState` for each shard. After every step it compares locks, decisions,
values and what each coordinator heard. The checks that need proofs (`grounds::check`) and the
client's own code are not part of the replay.

`check.sh` adds runs that random ones seldom reach: a lying coordinator that makes one shard commit
and the other abort, and a transaction that reads a value about to expire, and commits before it does
or aborts as it is too late.

The runs in `traces/` were chosen so that `cargo test` alone notices the likely mistakes in
`KvState`, such as a late `Prepare` that locks again, or a script that ignores a lock.

## A bug this model covers

Transactions that only read used to commit without a last check. If a coordinator stopped just after
the primary committed, such a transaction could see one half of the other's writes. Random runs of
the model show this within a few dozen tries. The simulator of the real code did not find it in 500
seeds, until that stop was added to it as a failure of its own (`Stranded` in `crates/checks/sim`).
