# `levels`: from one release to the next, and back

[`levels.qnt`](levels.qnt) is about `cft` shards, whose registry decides on the level, and
[`epochs.qnt`](epochs.qnt) about `bft` shards, [whose committees do](#bft-shards).

The nodes of a `cft` shard change to a new release of Oleaph one after the other, while the shard
goes on. Do replicas of two releases do each command alike, and can every node go back until the
operator settles the new release?

The model is [`levels.qnt`](levels.qnt). In the code, `oleaph-levels` has the levels and courses, a
replica's machine in `oleaph-raft` takes them, and the registry in `oleaph-meta` decides on them.

## How it works

- **A level** says how commands are read and what they do. It is part of the shard's state, and a
  release knows two: its own and the one before.
- **The registry decides on a course** for all shards (`decide`): a level, whether that is settled,
  and its number among the courses. It raises the level (`raise`) once every node told it a release
  that knows the next one. From then on no node may change to one that does not (`allow`). A node
  that changes its release does not count until it told the new one (`tell`).
- **An entry of the log has the shard take the course** (`Take`), which it says in full, so every
  replica does the same commands by the same level. A replica whose release does not know the level
  stops before the entry, and goes on once its release does.
- **An entry with an earlier course does nothing.** So a shard may miss a course, and a late entry
  cannot raise a shard again that went back.
- **Data that a level writes** the release before its own reads too. Kinds of data that the level
  brought (`Novel`) wait until the level is settled.
- **A command of a later level than the shard's** does nothing, and whoever sent it hears so.
- **Until it is settled** (`settle`) the registry can go back to the level before (`lower`). A node
  goes back to the release before as soon as its disk holds a state from after the entry with that
  course. What was written since stays.
- **The release after** opens a shard only once its level is settled: it could not follow a shard
  that goes back.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `alike` | replicas that applied as much of the log hold the same, whatever releases they are of |
| `goesOn` | if nodes change as the registry allows, each gets through the whole log |
| `settledStays` | no node is of a release before a settled level |
| `catchesUp` | the shard can always take the course that the registry decided on last |

In `orderly` nodes change as the registry allows, in `wild` they start with any release at any time.
`alike` holds in both: a node that changed when it should not stops, and never does a command
otherwise.

## What the design takes from it

- Courses are numbered. Else the entry of a raise that comes late would raise a shard that went back,
  while the registry already lets nodes go back.
- A disk that holds a state of the earlier level is not enough to go back. It may be from before the
  raise, and the log after it still has the raise.

## What it leaves out

- That there is one log, and who leads: [`raft`](../raft/README.md).
- That there are several shards: each takes the courses on its own, and the registry is to raise the
  level only once all took the last one. What they say to each other while their levels differ.
- How long the registry waits before it raises, and that nodes change one at a time so that a
  majority stays up.

## `bft` shards

No registry decides for the committee of a `bft` shard, and some members may lie. Do the honest ones
do each command alike, and is none of them left behind on a level that its release does not know?

The model is [`epochs.qnt`](epochs.qnt). In the code, the change that ends an epoch carries a `Turn`,
the shard's `Terms` in `oleaph-bft` hold the `Heading`, and `Consent` is what a member consents to.

- **The change that ends an epoch moves the level** (`End`). A quorum signed it, and every member
  takes it at the same place in the log. All commands of an epoch are done by one level.
- **Each member says once in an epoch which release it runs** (`Say`), along with its next key. It
  says the one before its own while its operator may still go back.
- **Members consent to raise the level** once all said one that knows the next, or as their operators
  have them. A liar can keep the level from going up by itself, and that is all it can do.
- **A member whose release does not know the level** stops before the next epoch, and takes no state
  of it. Once its release does, it goes on.
- **After `lower` the level is held.** Nobody says then that it knows a later one, and the level does
  not go up by itself. `resume`, or a raise by hand, ends that.
- **A node goes back to the release before** if it did not say a later one since the epoch that its
  disk is in (`mayRun`).

`alike` and `settledStays` mean what they do above. `goesOn` has each honest member get through the
log if operators go by the rules, in `ruled`. In `unruled` they start nodes with any release at any
time, and agree on a raise without one another.

The design takes three things from it:

- Words hold for one epoch. With those of an earlier one, the level would go up over a node that went
  back since.
- Without `held`, the members raise the level again right after they lowered it, as all still know it.
- A node must not go back with a disk from an epoch in which it said that it knows the later level:
  that epoch may end with the raise. Once its disk holds the shard as it is since the level went
  back, it may.

It leaves out that there is one log and that a quorum signed each change ([`dag`](../dag/README.md)),
and that the members change. One that joins said nothing yet, so the level waits for its word.
