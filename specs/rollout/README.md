# `rollout`: new versions of an app, for some people first

Can a new version of an app go to more and more people, and be stopped, while nodes know different
things?

A new version starts as a _candidate_. A few people get it first, then more, _stage_ by stage, until
everybody has it. If too much fails, it is stopped, and everybody gets the version from before.

The meta shard records the version an app runs and at most one candidate beside it. Each shard
takes these records at its own pace. So for a while one shard may still run a candidate that another
has given up.

In the code, the records are [`rollouts.rs`](../../crates/meta/src/apps/rollouts.rs), and a shard
picks the version with [`cohort.rs`](../../crates/procedures/cohort/src/cohort.rs). The model
is [`rollout.qnt`](rollout.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `quiet` | a shard that knows a candidate was stopped runs no call with it |
| `steady` | whoever got a version from a shard gets no older one there, unless it was stopped |
| `over` | a candidate that was stopped does not come back, neither in the records nor in a shard that knew |
| `meant` | an order moves a candidate on only from the stage it is about |
| `careful` | a candidate moves on by itself only when nobody holds it and every shard has its stage |

## Rules behind this

- **The shard picks the version**, as it applies the call. The call only says who makes it. If the
  node picked, a call sent before a stop could still write with the stopped version afterwards.
- **A person has a number, and it stays the same through all stages.** Whoever has a number below
  the share gets the candidate. A larger share only adds people.
- **The next candidate starts with other people.** The number depends on the _turn_ too, which is
  new for each candidate. The shard works it out, because a node may not know the turn yet.
- **The same version started twice is two candidates.** So a late order about the first cannot move
  the second.
- **An order to move on names the stage.** Two people who ask for the next stage at once move it by
  one, not by two.
- **A shard skips records older than what it has.** A leader may log late what it read before.
- **Every shard has to report** that it has the stage before a candidate moves on by itself. The meta
  shard records the reports, so its next leader knows them too. One that comes late, about an earlier
  stage, changes nothing.

## What it leaves out

- How failures are counted, and how many are too many.
- The time a stage lasts.
- Data. Stopping a candidate does not undo what it wrote.
- A person whose calls reach two shards. Until both have the same records, one may run the
  candidate and the other not.
- `bft` spaces, where the ledger takes the place of the meta shard's leader.
- When the body of a version may be deleted: [`disuse`](../disuse/README.md). Who may start a
  candidate: [`publish`](../publish/README.md).

Instance `two` has two shards and four people. One of them gets the candidate at the first
stage, and two at the second.
