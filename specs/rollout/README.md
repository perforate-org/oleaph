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
- `bft` spaces, where each shard decides for itself: [below](#in-a-bft-space).
- When the body of a version may be deleted: [`disuse`](../disuse/README.md). Who may start a
  candidate: [`publish`](../publish/README.md).

Instance `two` has two shards and four people. One of them gets the candidate at the first
stage, and two at the second.

## In a `bft` space

A shard of a `bft` space takes no word of a meta shard. A controller signs the plan once and tells
each shard, and from then on each shard's ledger decides for itself when the next step comes and
whether to stop. [`ledgers.qnt`](ledgers.qnt) asks whether the shards still all come to the same,
though some members lie. In the code, the ledger's part is
[`rollouts.rs`](../../crates/replication/bft/src/replica/rules/apps/versions/rollouts.rs).

| Invariant | Meaning |
| --- | --- |
| `over` | a rollout that a shard stopped does not come back there |
| `grounded` | the liars alone stop none: an honest member saw it fail, or a controller ended it |
| `careful` | a shard takes no step by itself before every other shard had the last one, before its time is over, or while a controller holds it |
| `settled` | once every shard gave the version to everybody, none stops it |
| `told` | a shard that gave it to everybody, while another stopped it, has members who can tell it so |
| `alike` | shards that are as far with a rollout run the same version, unless a controller chose another |
| `lasting` | once a shard writes the new format, everybody has the version in every shard, and none stops it |

- **A ledger acts on what one more member than may lie says**, so an honest one is among them.
- **A member checks the other shards itself**, by what their committees certified. So a shard needs
  no proof from another one, only its own members' word.
- **A certificate may be old.** That another shard had a step, or stopped the rollout, stays true.
- **A stop wins over the end.** One shard may give the version to everybody just as another stops
  it. The first then goes back, unless a controller chose another version since.
- **A rollout names the version that it sets out from.** A controller may begin the next one while
  one shard gave the last one to everybody and another did not. Both then go back to the named
  version first, or on to it. Without the name, each would keep what it had, for good.
- **The next rollout tells how the last one ended.** A shard that has the next one no longer shows
  that it gave up the last one. But the version that the next one set out from says so. The shards
  that the next one did not reach follow it.
- **A plan that comes late takes nothing back.** To begin a rollout, a shard changes the version for
  everybody only if the last rollout left it with another. It keeps one that a controller chose
  since.
- **That it fails counts only until everybody has it.** Otherwise a shard could stop it after the
  members of the others looked for the last time.
- **The new format comes last.** When a shard gave the version to everybody, another may still stop
  it. So the app goes on to a format that the version before cannot read only once `f + 1` members
  say that every other shard gave it to everybody too.
- **A shard that no controller reached holds the others** at their step.
- **A space that shares its shard has no other one.** Its members have nobody to wait for, and the
  ledger acts as it hears the last member that it takes, if the time of the step is over. A report
  that comes before that is not counted, and the member makes it again.

Instance `four` has two shards, whose committees have four members. One of each lies.
