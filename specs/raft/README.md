# `raft`: the log of a `cft` shard

Do the replicas of a `cft` shard agree on one log, and never lose a committed write?

[`raft.qnt`](raft.qnt) models the Raft that Oleaph wrote for itself: `Core` in
`crates/replication/cft`. It differs from the textbook in one way that matters most here. A leader
sends an entry to its followers before its own disk has it, and every replica writes to disk in the
background. So the model keeps two logs for each replica, one in memory and one on disk, and a crash
loses whatever is only in memory.

The model covers elections with a pre-vote, leases for reads, changes of members, learners,
snapshots, handing the lead to another replica, and starting a shard from one replica. It also
covers spaces kept in memory, where a write counts once a majority has it in memory.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `electionSafety` | a term has at most one leader |
| `logMatching` | two logs with the same entry at one position are the same up to there |
| `stateMachineSafety` | no position is committed with two different entries |
| `leaderCompleteness` | a leader has every entry committed before its term |
| `durability` | a majority has every committed entry on disk, or in memory where the space allows that |
| `snapshotted` | a snapshot holds only committed entries and is on disk |
| `leaseSafety` | while a leader holds its lease, no other replica leads a later term |

## Choices worth knowing

- **Only one replica starts a shard** (`found`). The others start empty and know no members, so they
  cannot stand for election. In an earlier design every replica was told the first voters in its
  configuration, so a wrong configuration could break safety.
- **A follower that still hears from its leader votes for nobody.** So a replica with a bad
  connection, or one that does not know it was removed, cannot depose a healthy leader.
- **A refused pre-vote carries the term of the replica that refused.** Without it, a replica with a
  newer log could ask for the same old term for ever and never win. A random test of `Core` found
  this.
- **A replica may stand under the last change of members it knows is committed**, as well as under
  the newest one in its log. Otherwise a replica that is being removed could block every election
  without being able to stand itself.
- **A replica that starts again knows committed what its state holds** (`crashApplied`), and not its
  snapshot alone. Otherwise one that leads could not compact what it applied since. If all the
  others lacked entries it no longer has, they would wait for a snapshot that never comes, and
  nothing would commit again. The simulation of whole clusters found this.
- **A leader forgets a replica once it is removed.** If that replica comes back, the leader starts
  over with it.
- **A removed replica asks before it drops its log, and the leader answers.** The leader lets it go
  only once the change that removed it is committed. A replica cannot tell that by itself: the
  change it sees in its own log may never commit.
- **It keeps its term, its vote and where its log ended.** With no log at all it would vote for any
  candidate, and an old member that never heard of the change could win with its vote and lose
  committed writes. So it refuses every candidate whose log ends before its own did, and does not
  stand itself until it holds that much again.
- **It comes back in a new incarnation**, which the leader named as it let it go. An
  acknowledgement from before it dropped its log then counts for nothing.
- **A removed replica that never heard, and is taken back, drops its old log all the same.** Its log
  and snapshot would do for the consensus, but not for what they refer to outside the log. While it
  was no member, nobody asked what it still needed: the body of an app that its snapshot names may
  be gone (see [`specs/disuse`](../disuse/README.md)). It sees both changes in what the leader
  sends, and starts over before it writes or acknowledges any of it. It keeps the index of the
  change that removed it, so that the same change in the leader's whole log does not make it start
  over again. For the same reason a removed replica never compacts that change away.

## What it leaves out

- Clocks that run at different speeds. The model has one exact clock. The code shortens the lease by
  a heartbeat and an eighth instead.
- A leader that steps down because it lost its lease. That is always safe.
- How a snapshot travels. The code sends it in chunks, and the model in one step.

## Simulation

Plain random runs rarely get as far as a commit. So the simulations use `progress`, a part of `step`
in which crashes, timeouts and proposals are rare. Instance `m4`, about changes of members, starts
from `ledInit`, where a leader has already committed its first entry, and also from `leftInit`,
where a change has just removed two replicas and one of them has not heard of it.

Some witnesses take minutes to find at random. `check.sh` therefore tries a seed that is known to
reach each one. If a change to the model makes a seed useless, the check searches at random and
prints the new seed to put into `check.sh`.

## Replay against the code

[`trace.rs`](../../crates/replication/cft/src/core/trace.rs) hands each step of a recorded run to
`Core`, and compares term, vote, role, log, disk, commit position and more after each one.
`cargo test` replays the runs in `traces/`:

| Run | What happens in it | Witness |
| --- | --- | --- |
| `n3-later-term` | a leader commits an entry of an earlier term with one of its own | `committedInALaterTerm` |
| `n3-installed-snapshot` | a follower takes the leader's snapshot in place of its log | `installedSnapshot` |
| `m4-changed-voters` | a change of voters commits | `changedVoters` |
| `m4-handed` | a leader hands the lead to another voter | `ledByHandover` |
| `m4-took-back` | a leader takes back a voter it had removed | `tookBackAVoter` |
| `m4-dropped` | a removed replica drops its log, and takes part again | `droppedAndCameBack` |
| `m4-untold` | a removed replica that nobody told comes back, and drops its old log first | `cameBackUntold` |

If a change to the model makes one of them impossible, record it again from this directory:

```sh
quint run --backend typescript --main n3 --step progress --invariant committedInALaterTerm \
  --mbt --max-samples 2000 --max-steps 80 --out-itf traces/n3-later-term.itf.json raft.qnt
```

For another run, change the witness and the file. The runs of `m4` also need
`--main m4 --init ledInit` (`m4-dropped` and `m4-untold` need `leftInit`), and `m4-took-back` needs
`--max-samples 50000`.
