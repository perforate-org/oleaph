# Lean proofs of the consensus

This page is about `bft` shards. [`Raft`](Raft/README.md) has the proof for `cft` shards: a write
that was answered is never lost, also when disks fail.

Can two honest members of a `bft` shard ever disagree? Can liars bring them to a halt, or keep them
from changing their committee?

No, whatever the size of the committee and however long it runs. All but the first answer need a
network that delivers in time, at least from some moment on. [Lean](https://lean-lang.org)
checks the proof here. The consensus ([`specs/dag`](../specs/dag/README.md)) combines three published
designs, Bluestreak, FinWhale and Mysticeti. Their papers prove each alone, and this proves them
together, as Oleaph runs them.

## What is proved

[`Dag/Theorems.lean`](Dag/Theorems.lean) states it:

| Theorem | Meaning | In `dag.qnt` |
| --- | --- | --- |
| `agreement` | of what two members decided, at any two times, one list begins with the other | `agreement` |
| `ordered` | and the same of the sub-DAGs they committed | `ordered` |
| `votes_bind` | once `n - p` members' blocks vote for a leader block, no member decides its slot otherwise | `votesBind` |
| `stands` | a member never takes back what it decided | (not stated there) |

These are about one epoch. Three more are about the shard, whose committees follow one another:

| Theorem | Meaning | In the Quint models |
| --- | --- | --- |
| `one_ledger` | of what two nodes say was committed since the shard began, one list begins with the other, whatever epochs they are in | (not stated there) |
| `ledger_stands` | a node never takes that back, also when it copies the state from others | (not stated there) |
| `one_end` | nobody can be shown two ends of an epoch, whoever has its keys by now | `oneLine` in `tenure.qnt` |

They hold for:

- every committee of `n` members with `n ≥ 3f + 1` and `p ≤ f`
- any number of rounds, of leaders a round, and of rounds a floor lies under a block, with any
  schedule of leaders
- anything `f` liars do, including any number of different blocks for one round
- a network that loses, delays and reorders blocks
- members that delete old blocks, or start again after a pause
- any number of epochs, with other members and another size in each
- members that are any number of epochs behind, and copy the state from others
- a thief who takes every key of an old epoch that is still on a disk

Two more are about progress:

| Theorem | Meaning | In the Quint models |
| --- | --- | --- |
| `commits_never_end` | each honest member goes on to commit leader blocks of later and later rounds | (not stated there) |
| `every_slot_is_decided` | from some moment on, every honest member has decided a given slot, all alike and for good | `soon` in `pace.qnt` |

They too hold for every size of the committee and anything `f` liars do for ever, but need
`n ≥ 3f + 2p - 1` and what the next section lists for progress.

The last two are about the committees of a shard, and need a little more still:

| Theorem | Meaning | In the Quint models |
| --- | --- | --- |
| `changes_complete` | if the committee of an epoch is asked to change, the epoch ends, and every node goes on to the next from the same end | `soon` in `consent.qnt` |
| `changes_never_end` | and so again and again, as often as they are asked | (not stated there) |

They hold for every size of each committee, whatever its `f` liars do, and even if the leaders never
hear from some honest member in time.

## What it takes for granted

- **The hash and the signatures hold.** A block is named by its content, and only an honest member
  makes blocks in its name.
- **An honest member keeps its word over a crash**: one block a round, each after its last, and its
  decisions. The code writes its own block to disk before it sends it.
- **At most `f` seats of a committee are in the wrong hands while it decides.** The others get hold
  of more only once `f + 1` honest members have left the epoch and erased their keys, and so much
  later that no member relies any more on what it was told before. The code allows ten minutes for
  that (`CHECKED_FOR`). [`specs/tenure`](../specs/tenure/README.md) has the clock.
- **An epoch is named by all that was committed before it.** The code names it by a hash of the
  changes, and signs the state it began with.
- **The rules here are the rules of the code.** Nothing proves this. Two replays test it: the rules
  here follow recorded runs of the Quint model ([`Replay.lean`](Replay.lean)), and so does the Rust
  code ([`trace.rs`](../crates/replication/bft/src/dag/trace.rs)).

Progress needs more. [`Dag/Live.lean`](Dag/Live.lean) states each point exactly:

- **The network delivers in time from some moment on.** Nobody needs to know when that moment comes.
  Before it, blocks may be delayed or lost for any time. After it, a block that an honest member made
  or holds reaches every honest member within a fixed time, with all that it refers to.
- **The timer is long enough**: longer than two deliveries and the time to make a block. The code
  doubles its timer while nothing commits, from 200 ms up to 1.6 s.
- **Honest members do not stop.** Each goes on to the next round once it has a quorum's blocks and
  its timer ran out, and each decides what its blocks decide.
- **A member that has committed nothing for long waits its whole timer** in each round, unless a
  quorum already went on (`Core::in_step`).
- **An honest block holds what its author saw**: its votes, its claims and, if its author leads, the
  blocks of the round before.
- **A member is the first leader for three rounds on end**, and more than `f` members take turns
  (`Rota`). `turns_are_honest` proves that this is enough.

A change of the committee needs this besides. [`Dag/Consent.lean`](Dag/Consent.lean) and
[`Dag/Onward.lean`](Dag/Onward.lean) state it:

- **The honest members want the same change** once they have the same keys on record. In the code
  each reads the registry, so this holds once all have read the same version of it.
- **A member offers what it has to say again and again**: its next key, its endorsement, and the
  change itself. A leader block that refers to any of its blocks, but the first after a pause, then
  takes in one with the offer. This needs all open offers to fit in a few blocks. With today's sizes
  they do in committees of up to some 40 members.
- **It hands on to the others what nobody committed for a while**, and they offer it too.
- **An endorsement stays on record** once committed. The code keeps the last few of each member, one
  more for each liar there may be.
- **Members help each other at the end.** One for which the epoch ended still sends its blocks to the
  others. All sign where it ended, and whoever learns that a quorum did goes on, and tells the rest.

[`Dag/Alone.lean`](Dag/Alone.lean) shows that a run can meet all that progress needs, and
[`Dag/Turnover.lean`](Dag/Turnover.lean) all that the changes need, so the theorems do not speak of
nothing. Those runs have one member. `pace.qnt` and `consent.qnt` run larger committees with liars.

Two things about progress are not proved:

- **That every command is committed.** Slots are decided for ever, but the blocks of a member that is
  always much slower than the others can sink below the floor. Its commands are then lost, and the
  client sends them again. What a change of the committee needs is an exception: see above.
- **What happens while the shard rests** because there is nothing to do. The theorems are about
  members that go on. `drains` in `dag.qnt` checks that they do not rest too early.

The limit on waiting commands and what blocks carry are
left out: they only make a member refuse more blocks.

## What the proof showed

- **`n ≥ 3f + 2p - 1` is not needed for safety.** `n ≥ 3f + 1` and `p ≤ f` are enough. The stronger
  bound is FinWhale's, and `Tolerance::spare` keeps to it. It serves progress: with it, an anchor
  that reaches the votes of all honest members can always tell a lying leader's two blocks apart.
  Without it, the anchor may have to leave the slot open, but it never picks the wrong one.
- **Liars could bring a shard to a halt.** Looking for this proof found two ways, one of them with
  four members and one liar. The leaders now take turns of three rounds, and members that commit
  nothing for long wait for each other. [`specs/dag`](../specs/dag/README.md#who-leads-and-when-to-wait)
  describes both.
- **Deciding every slot is not enough.** A slot can also be decided as skipped. So members wait for
  each other when nothing was *committed* for long, not when nothing was decided, and
  `commits_never_end` is a theorem of its own.
- **One floor of old blocks is enough for safety.** Members keep two. The second lets them check
  blocks that arrive late.
- **An author's own last block must be there**, even under the floor, until a later leader block has
  committed. Without that rule the proof fails, where the model finds two members that disagree.
- **A member that lags must ask whether its committee still decides.** It did not, which came to
  light when the rules for many epochs were written down. Once `f + 1` members had gone on to the
  next epoch, a thief with the keys that the others still held could make up votes, and a member
  that was cut off would commit what nobody else did. With four members, its own old key and a
  liar's were enough. Now it takes in blocks only while a quorum says that it has not gone on
  (`Staying` in the code).
- **A change of the committee could wait for ever.** With `f` members silent, it needs the word of
  every other one. If one of those was so far away that no leader ever heard from it in time, its
  word sank below the floor each time. The members now hand on such a word for each other.
- **A liar could take back an honest member's word.** Only the last endorsement of each member
  counted, and anybody could have an old one commit again. Now the last few stay on record.

## How it goes

| File | What is in it |
| --- | --- |
| [`Dag/Protocol.lean`](Dag/Protocol.lean) | the rules: which blocks a member takes in, and what they decide |
| [`Dag/Run.lean`](Dag/Run.lean) | what members, liars and the network may do |
| [`Dag/Epochs.lean`](Dag/Epochs.lean) | how one committee follows another, and what a thief may do |
| [`Dag/Theorems.lean`](Dag/Theorems.lean) | the theorems |
| [`Dag/Live.lean`](Dag/Live.lean) | what progress takes for granted of the network, the timers and the members |
| [`Dag/Consent.lean`](Dag/Consent.lean) | how the members of a committee change it, and what that takes for granted |
| [`Dag/Onward.lean`](Dag/Onward.lean) | the same of how the nodes go on to the next committee |
| `Dag/Count.lean` | two quorums share an honest member |
| `Dag/History.lean` | what an anchor reaches |
| `Dag/View.lean` | two sets of blocks that members may hold decide a slot alike |
| `Dag/Held.lean` | what a member holds in a run is such a set |
| `Dag/Line.lean` | all nodes go through the same epochs |
| `Dag/Settle.lean` | three honest leaders in a row whose blocks commit settle every slot before them |
| `Dag/Progress.lean` | such leaders come again and again |
| `Dag/Turns.lean` | leaders that take turns of three rounds are such leaders |
| `Dag/Ends.lean` | a change that is wanted commits, and all members end the epoch alike |
| `Dag/Handover.lean` | all nodes go on to the next committee |
| `Dag/Alone.lean` | a run that meets everything progress takes for granted |
| `Dag/Turnover.lean` | the same for changes of the committee |
| `Dag/Sim.lean`, `Dag/Examples.lean` | runs that a computer follows: a liar makes two blocks and one commits; a member lags while the others go on and old keys are stolen |

To trust the result, read the first seven. Lean checks the others.

The heart of it is in `View.lean`. What decides a slot without an anchor (votes, or claims) binds
everybody: an anchor three rounds later refers to blocks of a quorum, one of those is by an honest
member that voted or claimed, and that member's chain of blocks leads down to its vote. If anchors
decide for both members, it is the same first anchor, and it reaches the same blocks for both.

For progress, suppose that a member never commits again. Then no honest member does, since the others
would tell it. So all of them wait their whole timers, and after a while each honest block refers to
all honest blocks of the round before. Then honest members lead three rounds on end, everyone votes
for their blocks, and everyone claims them two rounds later. That commits them, which contradicts the
start.

For a change of the committee, suppose that the epoch never ends. Then leader blocks commit for ever.
Each refers to blocks of a quorum of the round before, whose authors had a quorum's blocks of the
round before that. The two quorums share an honest member, which made a block in both rounds. So it
did not pause, and its blocks have the offers above the leader's floor. What all honest members offer
is thus on record after one more commit: first the keys, then the endorsements, and then the change,
which ends the epoch. The others get the blocks they lack and end it at the same place.

## Why plain Lean

[Veil](https://github.com/verse-lab/veil), a tool for protocols on top of Lean, proves much by
itself when the rules fit first-order logic. These rules count votes and walk chains of blocks of any
length, which do not. So the proof uses Lean alone, with no library, not even Mathlib. It checks in
seconds, and there is less to trust.
[Dugong](https://arxiv.org/abs/2611.27473) proves a family of similar protocols in Lean, for blocks
that refer to a quorum of the round before. Here most blocks refer to two.
[lean-dag](https://github.com/gdanezis/lean-dag) proves progress for several, these three designs
among them, each on its own.

## Running it

Install the Lean that [`lean-toolchain`](lean-toolchain) names, with
[elan](https://github.com/leanprover/elan) or from its
[releases](https://github.com/leanprover/lean4/releases), then:

```sh
lean/check.sh
```

It does four things:

1. It checks the proofs.
2. It checks them again with [nanoda](https://github.com/ammkrn/nanoda_lib), a separate checker that
   comes with Lean, and allows no axioms but Lean's own three.
3. It breaks the rules in small ways and requires the proofs to fail each time.
4. It follows recorded runs of the Quint models. With `quint` on the `PATH` it records new ones first.

## Changing a rule

Change `Protocol.lean` with `dag.qnt` and the code, and `Epochs.lean` with `tenure.qnt`. If the
proofs still pass, add a variant to `Dag.variants` that breaks the new rule. A change to when
members wait or who leads changes `Live.lean` and `pace.qnt`, and one to how they consent to a
change of the committee `Consent.lean` and `consent.qnt`. If they fail, the change may be unsafe:
look for a run in which two members disagree before you repair the proof.
