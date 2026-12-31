# `raft`: the log of a `cft` shard

Do the replicas of a `cft` shard agree on one log, and never lose a committed write?

[`raft.qnt`](raft.qnt) models the Raft that Oleaph wrote for itself: `Core` in
`crates/replication/cft`. It differs from the textbook in one way that matters most here. A leader
sends an entry to its followers before its own disk has it, and every replica writes to disk in the
background. So the model keeps two logs for each replica, one in memory and one on disk, and a crash
loses whatever is only in memory.

The model covers elections with a pre-vote, leases for reads, changes of members, learners,
snapshots, handing the lead to another replica, and starting a shard from one replica. It also
covers spaces kept in memory, where a write counts once a majority has it in memory, and disks that
lose what they held: a part of the log (`damage`), all of it (`wipe`), or what the replica noted
last of its own state (`relapse`).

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

- **A replica whose disk lost records says so with everything it sends.** It may have acknowledged
  what it no longer holds. So it neither votes nor stands, and what it acknowledges counts only once
  its disk holds the log of a leader. The leader has to have heard from this very incarnation first,
  so that no old message makes the replica whole.
- **A replica starts its new incarnation two after the last one.** A leader may have named the next
  one, as it let the replica go, and the replica never heard.
- **Whoever asks for votes says in which incarnation, and the answers repeat it.** A candidate that
  lost its disk and stands again would count votes that it was given before. A vote is for one
  incarnation of the candidate too, or it could lead one term twice.
- **An empty disk may be a lost one.** Nothing on it tells whether the replica ever voted. So an
  empty replica votes for one candidate alone: the one that founds the shard, which names the
  incarnation the replica is in. Otherwise it is as one that lost records. It takes its incarnation
  from the clock, and when a leader names a later one, it goes on in the one after that.
- **An empty replica may have voted for a candidate that is yet to win.** That candidate would lead
  without what the replica helps to commit. So when a leader first hears from an empty replica, it
  appends an entry of its own, and brings the replica back only once others hold that entry: one at
  least in every majority. None of those votes for the candidate then, as its log ends earlier. An
  earlier design was content when enough others had heard from the leader since. That lost a write
  with five replicas, which 10,500 random runs did not find.
- **A replica remembers where a log ended that a snapshot took the place of.** The snapshot may end
  in an earlier term than that log, which the replica may have acknowledged.
- **A replica takes no append that differs from what it knows is committed.** One whose disk lost its
  term may hear an earlier leader again, that a later one followed, and that leader may lack an entry
  that is committed since. The replica takes nothing of such an append, and answers nothing.
- **The replica that founds a shard sends nothing until its disk holds the first entry of its term.**
  Until then nobody has acknowledged anything, so it does not matter that the others are empty.
- **When every voter has to answer for a revival**, a majority of them must have disks that lost
  nothing. Otherwise the shard waits for one that is gone rather than go on without a write.
- **A revival names the incarnation each voter was in when it was asked.** A voter in a later one may
  have acknowledged writes since, so it refuses.
- **A revival makes nobody whole.** A leader whose disk lost records is whole once its disk holds its
  log. One that was empty needs others to hold an entry of its own first, as any empty replica does.
  Until then it does not count itself, and holds no lease.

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

## Proof for any number of replicas

Random runs look for a mistake, with few replicas and few terms. That no write is ever lost, and that
no two replicas disagree, is also [proved in Lean](../../lean/Raft/README.md), for any number of
them. `lean/check.sh` follows recorded runs of this model with the rules of the proof, so a change
to one that the other lacks shows. Time, leases and pre-votes are in this model alone.

## Replay against the code

[`trace.rs`](../../crates/replication/cft/src/core/trace.rs) hands each step of a recorded run to
`Core`, and compares term, vote, role, log, disk, commit position and more after each one.
`cargo test` replays the runs in `traces/`:

| Run | What happens in it | Witness |
| --- | --- | --- |
| `m4-later-term` | a leader commits an entry of an earlier term with one of its own | `committedInALaterTerm` |
| `n3-installed-snapshot` | a follower takes the leader's snapshot in place of its log | `installedSnapshot` |
| `m4-changed-voters` | a change of voters commits | `changedVoters` |
| `m4-handed` | a leader hands the lead to another voter | `ledByHandover` |
| `m4-took-back` | a leader takes back a voter it had removed | `tookBackAVoter` |
| `m4-dropped` | a removed replica drops its log, and takes part again | `droppedAndCameBack` |
| `m4-untold` | a removed replica that nobody told comes back, and drops its old log first | `cameBackUntold` |
| `n3-refilled` | a replica whose disk lost everything takes the log again, and counts | `refilledADisk` |

If a change to the model makes one of them impossible, record it again from this directory. Each run
is the one that `check.sh` reaches its witness by, so the seed is there:

```sh
quint run --backend typescript --main n3 --step progress --invariant installedSnapshot --mbt \
  --seed 0x97e9d81d31b9f --max-samples 1 --max-steps 80 \
  --out-itf traces/n3-installed-snapshot.itf.json raft.qnt
```

For another run, change the witness, the seed and the file. The runs of `m4` also need
`--main m4 --init ledInit` (`m4-dropped` and `m4-untold` need `leftInit`), and `m4-later-term` needs
`--max-steps 160`.
