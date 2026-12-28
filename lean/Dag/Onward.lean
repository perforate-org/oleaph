import Dag.Consent
import Dag.Epochs

/-!
# How a shard goes on from one committee to the next

`Epochs.lean` allows the nodes of a shard to do nothing. Here a run of a shard
has no end, and this file says what is assumed of its nodes, so that each
change of the committee that is wanted completes: `Consent.lean` and
`Live.lean` for the members of an epoch, as long as they all sit in it, and
here what they and the others do at its end
(`crates/replication/bft/src/dag/core/closing.rs`, `handover.rs`).
`changes_complete` in `Theorems.lean` rests on it.
-/

namespace Dag.Shard
variable {Node B Key Change : Type} [DecidableEq Node] [DecidableEq B] (H : Shard Node B)

/-- An endless run of the shard: its state at each moment, and the clock. -/
structure Goes (R : Nat → Course Node B) (clock : Nat → Nat) : Prop where
  start : R 0 = H.start
  moves : ∀ i, R (i + 1) = R i ∨ H.Step (R i) (R (i + 1))
  ticks : ∀ i, clock (i + 1) = clock i ∨ clock (i + 1) = clock i + 1
  passes : ∀ t, ∃ i, t ≤ clock i
  /-- No node has two seats of a committee. -/
  apart : ∀ e v w, H.seat e v = H.seat e w → v = w

variable (R : Nat → Course Node B)

open Classical in
/-- What seat `v` keeps of epoch `e` at moment `i`: what its node does while it
is in the epoch, nothing before, and after that what it left with. -/
noncomputable def kept (e : Epoch B) : Nat → Fin (H.committee e).n → Member B
  | 0, _ => (H.newborn e).member
  | i + 1, v =>
    let node := (R (i + 1)).nodes (H.seat e v)
    if node.epoch = e then node.member else kept e i v

/-- Epoch `e` at each moment, as a committee of its own. -/
noncomputable def within (e : Epoch B) (i : Nat) : State (H.committee e) B where
  made := (R i).made e
  members := H.kept R e i

/-- Whether node `n` came to epoch `e` by moment `i`, whether or not it went on
since. -/
def Reached (e : Epoch B) (i : Nat) (n : Node) : Prop := e <+: ((R i).nodes n).epoch

/-- Whether node `n` went on from epoch `e` by moment `i`. -/
def Past (e : Epoch B) (i : Nat) (n : Node) : Prop :=
  Reached R e i n ∧ e ≠ ((R i).nodes n).epoch

/-- **What the nodes do in epoch `e`**, which is to change its committee: those
that are `up`, which follow the shard and the rules. -/
structure Attends (clock : Nat → Nat) (up : Node → Prop) (e : Epoch B)
    (N : Renewal (H.committee e) B Key Change) : Prop where
  ends : N.ended = H.ended e
  /-- As long as none of its honest members went on, they see to the change. -/
  changes : (∀ i v, H.loose e v = false → ¬ Past R e i (H.seat e v)) →
    ∃ T key has, Changing (H.content e) N (H.loose e) (H.within R e) clock T key has ∧
      Closes (H.content e) N (H.loose e) (H.within R e) clock T
  /-- Each says where the epoch ended, once it did for it. -/
  says : ∀ i v, H.loose e v = false → ((R i).nodes (H.seat e v)).epoch = e →
    H.ended e ((R i).nodes (H.seat e v)).member.subdags = true →
    ∃ j, (R j).said e (H.seat e v) ((R i).nodes (H.seat e v)).member.toLedger
  /-- Once all of them said the same, everyone learns it, and goes on. -/
  learns : ∀ i l, H.ended e l.subdags = true →
    (∀ v, H.loose e v = false → (R i).said e (H.seat e v) l) → ∀ n, up n → ∃ j, Past R e j n
  /-- So does everyone after one of them, which shows by whose word it did. -/
  shows : ∀ i v, H.loose e v = false → Past R e i (H.seat e v) → ∀ n, up n → ∃ j, Past R e j n

end Dag.Shard
