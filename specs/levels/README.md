# `levels`: from one release to the next, and back

The nodes of a `cft` shard change to a new release of Oleaph one after the other, while the shard
goes on. Do replicas of two releases do each command alike, and can every node go back until the
operator settles the new release?

The model is [`levels.qnt`](levels.qnt). In the code, `oleaph-release` has the levels and courses, a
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
- `bft` shards, which raise the level at the start of an epoch.
