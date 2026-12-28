# Lean proof of the consensus

Can two honest members of a `bft` shard ever disagree?

No, whatever the size of the committee and however long it runs. [Lean](https://lean-lang.org)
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

They hold for:

- every committee of `n` members with `n ≥ 3f + 1` and `p ≤ f`
- any number of rounds, of leaders a round, and of rounds a floor lies under a block, with any
  schedule of leaders
- anything `f` liars do, including any number of different blocks for one round
- a network that loses, delays and reorders blocks
- members that delete old blocks, or start again after a pause

## What it takes for granted

- **The hash and the signatures hold.** A block is named by its content, and only an honest member
  makes blocks in its name.
- **An honest member keeps its word over a crash**: one block a round, each after its last, and its
  decisions. The code writes its own block to disk before it sends it.
- **One epoch.** How one committee follows another is not covered, nor is the state copied to a
  member that is far behind.
- **The rules here are the rules of the code.** Nothing proves this. Two replays test it: the rules
  here follow recorded runs of the Quint model ([`Replay.lean`](Replay.lean)), and so does the Rust
  code ([`trace.rs`](../crates/replication/bft/src/dag/trace.rs)).

That the shard makes progress is not proved. The limit on waiting commands and what blocks carry are
left out: they only make a member refuse more blocks.

## What the proof showed

- **`n ≥ 3f + 2p - 1` is not needed for safety.** `n ≥ 3f + 1` and `p ≤ f` are enough. The stronger
  bound is FinWhale's, and `Tolerance::spare` keeps to it. What it serves is then progress, which is
  not studied here: an anchor that cannot tell a lying leader's two blocks apart leaves the slot
  open, and never picks the wrong one.
- **One floor of old blocks is enough for safety.** Members keep two. The second lets them check
  blocks that arrive late.
- **An author's own last block must be there**, even under the floor, until a later leader block has
  committed. Without that rule the proof fails, where the model finds two members that disagree.

## How it goes

| File | What is in it |
| --- | --- |
| [`Dag/Protocol.lean`](Dag/Protocol.lean) | the rules: which blocks a member takes in, and what they decide |
| [`Dag/Run.lean`](Dag/Run.lean) | what members, liars and the network may do |
| [`Dag/Theorems.lean`](Dag/Theorems.lean) | the theorems |
| `Dag/Count.lean` | two quorums share an honest member |
| `Dag/History.lean` | what an anchor reaches |
| `Dag/View.lean` | two sets of blocks that members may hold decide a slot alike |
| `Dag/Held.lean` | what a member holds in a run is such a set |
| `Dag/Sim.lean`, `Dag/Examples.lean` | runs that a computer follows, and one in which a liar makes two blocks and one commits |

To trust the result, read the first three. Lean checks the others.

The heart of it is in `View.lean`. What decides a slot without an anchor (votes, or claims) binds
everybody: an anchor three rounds later refers to blocks of a quorum, one of those is by an honest
member that voted or claimed, and that member's chain of blocks leads down to its vote. If anchors
decide for both members, it is the same first anchor, and it reaches the same blocks for both.

## Why plain Lean

[Veil](https://github.com/verse-lab/veil), a tool for protocols on top of Lean, proves much by
itself when the rules fit first-order logic. These rules count votes and walk chains of blocks of any
length, which do not. So the proof uses Lean alone, with no library, not even Mathlib. It checks in
seconds, and there is less to trust.
[Dugong](https://arxiv.org/abs/2611.27473) proves a family of similar protocols in Lean, for blocks
that refer to a quorum of the round before. Here most blocks refer to two.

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
4. It follows recorded runs of the Quint model. With `quint` on the `PATH` it records new ones first.

## Changing a rule

Change `Protocol.lean` with `dag.qnt` and the code. If the proofs still pass, add a variant to
`check.sh` that breaks the new rule. If they fail, the change may be unsafe: look for a run in which
two members disagree before you repair the proof.
