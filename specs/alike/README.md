# `alike`: finding a replica that went wrong

The replicas of a `cft` shard apply one log, and should all come to the same state. Memory, a
processor or another release can make one of them come to something else, without a word. Do the
others find it, and never stop one that is right?

The code is [`likeness.rs`](../../crates/replication/cft/src/node/likeness.rs), and what a shard
makes its footprint of is
[`steps.rs`](../../crates/replication/raft/src/replica/cft/machine/steps.rs). The model is
[`alike.qnt`](alike.qnt).

## How it works

- **Each replica keeps a footprint**, a hash of the footprint before and of what the entry changed
  (`apply`). Two replicas that did the same have the same one at each index. Once one did something
  else, its footprint differs for good. It is part of an image, so a replica that takes one goes on
  from its footprint (`restore`).
- **A leader asks** the others what theirs was at an index (`ask`), about every half second while
  there is something new. Each answers once it has applied that much (`answer`).
- **The leader counts** (`hear`). If a majority of the voters had one footprint, it tells every
  replica that had another. If it is the odd one itself, it stops.
- **A replica that is told** looks at what its own footprint was there, and stops if it is indeed
  another (`heed`). It may have taken an image since.
- **Without a majority** nobody stops, as nobody can tell who is right. The code then says so to the
  operator.

Who stopped takes the state of the others, as one whose disk lost it does.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `rightRuns` | a replica that never went astray does not stop, as long as at most half of the voters did |
| `rightStays` | nor does one that is right again, as it took another's state |
| `outvoted` | whoever stops, a majority of the voters had another footprint at that index |

`outvoted` also holds in `wild`, where any number of replicas go astray.

## What it leaves out

- That there is one log: [`raft`](../raft/README.md).
- Two different histories with the same hash. At 128 bits that is less likely than any failure this
  is for. The hash does not stop anyone who wants to cheat: for that there are `bft` spaces.
- What a replica answered before it was found out. A read may have been answered from a wrong state.
- When a leader asks, and how long it waits for the silent. Unit tests of `likeness.rs` cover both.

`k3` has three voters and a learner, `k2` two voters, `joint` voters that change, and `wild` three
voters that may all go astray.
