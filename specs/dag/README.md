# `dag`: the consensus of a `bft` shard

Do the honest members of a `bft` shard agree, though some members lie?

[`dag.qnt`](dag.qnt) models the consensus in `crates/replication/bft/src/dag`. It combines three
published designs: the sparse references of Bluestreak, the fast path of FinWhale, and the commit
rule of Mysticeti. The comment at the top of the file cites them and gives every rule in full.

## The protocol in short

Time runs in rounds, and every member makes one block in each. A block refers to blocks of the round
before. Each round has one or more _slots_, each led by one member. To refer to the leader's block
is to vote for it.

With `n` members of which `f` may lie, and a fast path that can do without `p` votes, a slot is
decided in one of these ways:

1. **Fast**: `n - p` blocks of the next round vote for the leader's block. It commits.
2. **By claims**: every block also states what its author saw about the slots two rounds earlier.
   When a quorum (`n - f`) says that a quorum voted for the block, it commits. When a quorum says
   that a quorum did not vote for it, the slot is skipped.
3. **Later**: a leader block that commits in a later round, the _anchor_, settles the slot by what
   the anchor refers to, directly or through other blocks.

A committed leader block brings along the blocks it refers to, unless an earlier one already did.
Those blocks are its _sub-DAG_. Sub-DAGs that carry commands become the heights of the ledger.

Before a member accepts a block, it checks every claim in it against the blocks it has. So a claim
in a block that an honest member holds is true, even if a liar wrote it.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `agreement` | any two honest members decide the slots alike, as far as both have come |
| `ordered` | they commit the same sub-DAGs in the same order |
| `votesBind` | once `n - p` blocks vote for a leader block, everybody decides for it in the end |
| `proposesOnce` | an honest member makes one well-formed block a round |
| `claimsAgree` | no two blocks held by honest members make conflicting claims |
| `closed` | an honest member holds every block it may still need |
| `certifiedTrue` | a certificate never contradicts the ledger of an honest member |
| `drains` | if no honest member can do anything more, each holds a certificate that covers every command it knows |
| `rationed` | no author has more than `Window` blocks with commands waiting |

`drains` is the one statement here about progress: the members cannot get stuck before their work is
certified.

That every slot is decided in the end is checked apart, in [`pace.qnt`](pace.qnt). No protocol can
promise it while the network may hold blocks back for ever, so `pace.qnt` lets the members do as they
like for some rounds, and then has blocks arrive in time. Liars may still do anything. From then on:

| Invariant | Meaning |
| --- | --- |
| `soon` | the honest members have decided every slot but those of the last `3f + 5` rounds |

## Instances

| Instance | What it is for |
| --- | --- |
| `n4f1`, `n6f1`, `n7f2`, `n9f2` | four to nine members, of which one or two lie |
| `n4f0` | no liars |
| `n4f1k2` | two leaders a round |
| `n4f1v` | a liar that votes twice rather than leads |
| `n4f1p0` | no votes to spare on the fast path, so that slots are decided by claims |
| `n4f1d` | members that stop when there is nothing to do |
| `n4f1w` | at most two blocks with commands may wait for each author |
| `n4f0g`, `n4f1g`, `n4f0p` | members that drop old blocks, or start again after a pause |
| `four`, `three`, `seven` in `pace.qnt` | four members who all lead in turn, four of whom three lead every round, and seven of whom two lie |
| `n4f2`, `n4f1p2` | too many liars, or too few votes on the fast path: here agreement breaks, as it must |

Four members run for up to eight rounds, and more members for three or four. Apalache checks `n4f1`
for one step only, and without `rationed`. Two steps already used up the memory of the CI machine.
So scenarios and random runs do most of the work here.

## Choices worth knowing

The papers leave several things open, or do them differently. These are the places where Oleaph had
to decide.

### A leader that makes two blocks for one slot

One member may commit a block on the fast path while two others see runs they cannot tell apart. So
an anchor that finds two possible blocks picks neither, and leaves the slot to the next anchor. The
scenarios `anEquivocatingLeadersSlotWaitsForTheVotesTest` and
`neitherBlockOfAnEquivocatingLeaderIsPickedTest` show why.

In the same way, two votes for a block and two against it, one of them from a liar that voted both
ways, are not enough to skip the slot (`anEquivocatingVotersSkipEliminatesNothingTest`).

### Who leads, and when to wait

Two kinds of runs left slots undecided for ever, though every block arrived. Neither made members
disagree, but nothing more would have been committed.

- **The same three leaders again and again.** An undecided slot waits for a leader block three rounds
  later. When the number of leaders divided by three, that leader block was always by the same few
  members, and one liar among them could split the votes every time
  (`aLeaderWhoseVotesSplitHoldsUpNothingTest`). So a member is now the first leader for three rounds
  on end. Three such rounds of an honest member settle every slot before them.
- **A slow honest member.** A liar that makes two blocks each time it leads leaves its slots open
  until the votes of all honest members are counted. If the others always go on without the slowest
  of them, its vote always comes too late (`aLeaderThatEquivocatesHoldsUpNothingTest`). So a member
  that has committed no leader block for 16 rounds waits its whole timer in each round, unless a
  quorum already went on (`Core::in_step`). In normal use nothing waits longer than before.

### When members stop

A shard with nothing to do should not keep making blocks. A member stops when it has no commands
left, holds a certificate of its ledger, has stated that ledger in its own last block, and has seen
no block of a later round than its own.

The last two conditions were added after runs got stuck without them:

- A member could stop on the word of a liar whose block the others never received. They then lacked
  one statement for their certificate (`aMemberStopsAfterItAttestsTest`).
- Members could stop in different rounds. The one ahead then received a command, but could not
  propose it, because too few blocks of its round existed. A simulation of the code found this.

### How many commands may wait

Commands use memory until they commit. So each author may have only `Window` blocks with commands
waiting (16 in the code, and at most 16 MiB). Every member must count alike, or some would accept a
block that others refuse. The count therefore uses only what is written in the author's own blocks,
and never what a member has committed itself.

An author that starts a second chain of blocks can evade the limit for a while. The two blocks it
signed for one round prove that it cheated.

### Dropping old blocks

None of the papers says when a member may delete blocks. Oleaph gives every block a _floor_, 64
rounds below it by default (`Depth`):

- A block may refer to other authors' blocks above its floor only. A sub-DAG takes only blocks above
  the floor of its leader block. Every member can work this out from the block alone.
- An author's own earlier block is still needed below the floor, until a later leader block has
  committed. Without it, two members could decide one slot differently
  (`aBlockIsTakenInWithItsAuthorsLastUntilALaterLeaderCommitsTest`).
- A member keeps blocks down to two floors below its last commit. One floor is for the blocks still
  to commit, and one for checking those.
- A command in a block that sank below the floor without being committed is lost. The client sends
  it again.

### Starting again after a pause

In Bluestreak, a member that was away makes each block it missed. Here the others may have deleted
what those blocks would refer to. So the member goes on from the current round, and its first block
carries no commands. For the rounds it passed over, it counts as a member that did not vote. Without
that rule, a slot whose leader made two blocks could wait for its vote for ever.

## What it leaves out

- **Time.** Safety does not depend on it. `pace.qnt` has rounds in place of timers: that a timer
  long enough makes such rounds is proved in Lean.
- **What commands do.** A block either carries commands or not.
- **Changes of the committee.** The model runs one epoch. [`tenure`](../tenure/README.md) covers how
  one committee follows another.
- **Copying the state to a member that is far behind.** [`settle`](../settle/README.md) covers when
  old state may be deleted.
- **Large commands.** One that is too long for a block travels apart from it, and a member accepts
  the block only once it has the command. In the model, that block has simply not arrived.
- **Sending the commands ahead of their block.** A member sends the commands that wait in sections of
  64 KiB, before it makes the block, and the block then only names them. The others put the block
  together again before the protocol sees it. A section on its own promises nothing.
- **The limit in bytes** on waiting commands. The model counts blocks only.

Each paper proves its own protocol, and none proves these together. [`lean`](../../lean/README.md)
does: `agreement`, `ordered` and `votesBind` hold for committees of every size and runs of every
length, and across changes of the committee. It also proves that every slot is decided in the end,
and says what that takes for granted. A change to the rules here changes them there too.

## In the code only

These parts have no counterpart in the model. The simulator in `crates/checks/sim` runs them with
failures.

- **The end of an epoch.** The first change of the committee that a quorum consented to ends the
  epoch at its height. Commands committed after it do not run, and their clients send them again.
- **The first height of an epoch** is made even if there are no commands. Until it exists, nobody
  can show the state the last epoch ended with, so new members could not start.
- **Who may lead.** The leaders are fixed within an epoch. The next epoch takes the `n - f` members
  that voted best in this one, counted from what was committed, so that every member finds the same
  (`Rota::of_the_best`).
- **A member that is far behind** checks how each epoch it missed ended, then takes the newest state
  that a quorum signed for. It checks every piece against the hash of the whole.
- **The time of a height** is taken from the times in the blocks before it, so that a few wrong
  clocks cannot move it (`stamp` in `ledger.rs`).

## Replay against the code

[`trace.rs`](../../crates/replication/bft/src/dag/trace.rs) replays runs of `n4f0`, `n4f0g`,
`n4f0p`, `n4f1`, `n7f2` and `n4f1w` against `Dag`. For each honest member it checks that the code:

- accepts every block the member accepted, and refuses the ones it refused
- makes the same block from the same DAG
- decides the same slots, with the same sub-DAGs

The rules for when to stop, the order within a sub-DAG, and the time of each height are not
replayed. The tests of the crate and the simulator check them.

`cargo test` replays `traces/n4f1-survivor-commit.itf.json`, where a leader makes two blocks and an
anchor commits the only one still possible. [`check.sh`](check.sh) has the command that records it
again.
