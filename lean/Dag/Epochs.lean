import Dag.Run

/-!
# How one committee follows another

A shard is decided by one committee after another, each for an epoch. An epoch
ends at the first height whose commands hold a change of the committee that is
in order. The members say with their keys of that epoch where it ended, and
the next committee starts there, with a DAG and keys of its own
(`crates/replication/bft/src/dag/core/closing.rs`, `handover.rs`).

Keys of a committee that is gone come into other hands with time
(`specs/tenure`), so a member takes in blocks only while a quorum of its
committee says that it has not gone on.

A node here follows the shard whether its committee holds it or not, and may
be behind by any number of epochs.
-/

namespace Dag
variable {Node B : Type}

/-- An epoch, by what the shard committed before it: the sub-DAGs of each
epoch from the first. The code names it by a hash of the changes, and the
members' word for the end of the one before is for the state there as well. -/
abbrev Epoch (B : Type) := List (List (B → Bool))

/-- What is given of a shard: its committees, the blocks that can be, and
whose keys are in the wrong hands. -/
structure Shard (Node B : Type) where
  /-- Who decides an epoch, with its leaders: what the shard committed before
  says both. -/
  committee : Epoch B → Committee
  content : (e : Epoch B) → Content (committee e) B
  /-- The node in each seat. -/
  seat : (e : Epoch B) → Fin (committee e).n → Node
  /-- Each seat's block of round 0. -/
  first : (e : Epoch B) → Fin (committee e).n → B
  first_author : ∀ e v, (content e).author (first e v) = v
  first_round : ∀ e v, (content e).round (first e v) = 0
  first_refs : ∀ e v, (content e).refs (first e v) = []
  /-- Whether an epoch ends with the last of the sub-DAGs committed in it. -/
  ended : Epoch B → List (B → Bool) → Bool
  /-- The seats whose keys someone else has, or whose nodes lie, while the
  epoch lasts. -/
  loose : (e : Epoch B) → Fin (committee e).n → Bool
  /-- The seats whose nodes keep their key for the epoch after. -/
  carried : (e : Epoch B) → Fin (committee e).n → Bool
  /-- At most `f` are loose in the first committee, -/
  few_first : count (loose []) ≤ (committee []).f
  /-- and in each that a committee hands over to. -/
  few : ∀ e L, ended e L = true → count (loose (e ++ [L])) ≤ (committee (e ++ [L])).f

/-- What a node keeps. -/
structure Follower (B : Type) where
  /-- The epoch it is in. -/
  epoch : Epoch B
  member : Member B
  /-- Whether a quorum said lately that it has not gone on from that. -/
  checked : Prop

/-- All that a node says was committed, from the shard's start. -/
def Follower.ledger (w : Follower B) : List (B → Bool) := w.epoch.flatten ++ w.member.subdags

/-- The state of a shard. -/
structure Course (Node B : Type) where
  /-- The blocks of each epoch, but those signed with keys stolen after it. -/
  made : Epoch B → B → Prop
  nodes : Node → Follower B
  /-- What nodes signed that they hold in an epoch. -/
  said : Epoch B → Node → Ledger B → Prop
  /-- The epochs whose keys may be stolen from every disk they are still on. -/
  plundered : Epoch B → Prop

namespace Shard
variable (H : Shard Node B)

/-- A node that starts in `e`: it holds the blocks of round 0. -/
def newborn (e : Epoch B) : Follower B where
  epoch := e
  member := { dag := (List.finRange (H.committee e).n).map (H.first e) }
  checked := False

/-- The state it starts in: every node knows the first committee. -/
def start : Course Node B where
  made e b := ∃ v, b = H.first e v
  nodes _ := H.newborn []
  said _ _ _ := False
  plundered _ := False

variable (S : Course Node B)

/-- The node of seat `v` went on from `e`, and erased its key. -/
def Gone (e : Epoch B) (v : Fin (H.committee e).n) : Prop :=
  H.loose e v = false ∧ H.carried e v = false ∧
    e <+: (S.nodes (H.seat e v)).epoch ∧ e ≠ (S.nodes (H.seat e v)).epoch

/-- Someone else can sign as seat `v` of `e`. -/
def Forged (e : Epoch B) (v : Fin (H.committee e).n) : Prop :=
  H.loose e v = true ∨ (S.plundered e ∧ ¬ H.Gone S e v)

/-- A quorum of `e` can be had that signs that it holds `l`. -/
def Vouched (e : Epoch B) (l : Ledger B) : Prop :=
  ∃ Q : Fin (H.committee e).n → Bool, (H.committee e).quorum ≤ count Q ∧
    ∀ v, Q v = true → H.Forged S e v ∨ S.said e (H.seat e v) l

/-- A quorum of `e` can be had that signs that it has not gone on. -/
def Stays (e : Epoch B) : Prop :=
  ∃ Q : Fin (H.committee e).n → Bool, (H.committee e).quorum ≤ count Q ∧
    ∀ v, Q v = true → H.Forged S e v ∨ (S.nodes (H.seat e v)).epoch = e

/-- The blocks that `w` may take in: those made, and any that a thief signs. -/
def There (w : Follower B) (b : B) : Prop :=
  w.checked ∧ (S.made w.epoch b ∨
    (S.plundered w.epoch ∧ ¬ H.Gone S w.epoch ((H.content w.epoch).author b)))

variable [DecidableEq Node] [DecidableEq B]

/-- `S` with node `n` as `w`. -/
def _root_.Dag.Course.set (S : Course Node B) (n : Node) (w : Follower B) :
    Course Node B :=
  { S with nodes := fun m => if m = n then w else S.nodes m }

/-- One step of the shard. -/
inductive Step (S : Course Node B) : Course Node B → Prop
  /-- Seat `v` of `e` makes a block. One that is loose makes any. Another does
  while its node is in the epoch, before the end. -/
  | make (e : Epoch B) (b : B)
      (honest : H.loose e ((H.content e).author b) = false →
        (S.nodes (H.seat e ((H.content e).author b))).epoch = e ∧
        H.ended e (S.nodes (H.seat e ((H.content e).author b))).member.subdags = false ∧
        Follows (H.content e) (S.made e) b) :
      Step S { S with made := fun e' b' => (e' = e ∧ b' = b) ∨ S.made e' b' }
  /-- A node goes on in its epoch, before the end. -/
  | act (n : Node) (m : Member B)
      (lasts : H.ended (S.nodes n).epoch (S.nodes n).member.subdags = false)
      (does : Does (H.content (S.nodes n).epoch) (H.There S (S.nodes n)) (S.nodes n).member m) :
      Step S (S.set n { S.nodes n with member := m })
  /-- A node signs what it holds: at the end of the epoch, that it ended so. -/
  | speak (n : Node) :
      Step S { S with said := fun e m l =>
        (e = (S.nodes n).epoch ∧ m = n ∧ l = (S.nodes n).member.toLedger) ∨ S.said e m l }
  /-- A node that is behind takes over the state that a quorum holds. -/
  | leap (n : Node) (l : Ledger B) (vouched : H.Vouched S (S.nodes n).epoch l)
      (behind : (S.nodes n).member.subdags.length < l.subdags.length) :
      Step S (S.set n { S.nodes n with member := { (S.nodes n).member with toLedger := l } })
  /-- A node learns from a quorum how its epoch ended, and goes on to the next
  from there, wherever it was. -/
  | enter (n : Node) (l : Ledger B) (vouched : H.Vouched S (S.nodes n).epoch l)
      (over : H.ended (S.nodes n).epoch l.subdags = true) :
      Step S (S.set n (H.newborn ((S.nodes n).epoch ++ [l.subdags])))
  /-- A quorum tells a node that it has not gone on. -/
  | check (n : Node) (stays : H.Stays S (S.nodes n).epoch) :
      Step S (S.set n { S.nodes n with checked := True })
  /-- That was too long ago. -/
  | lapse (n : Node) : Step S (S.set n { S.nodes n with checked := False })
  /-- More than `f` went on from `e`, so long ago that every check there
  lapsed: a thief may have any key of it that is not erased. -/
  | plunder (e : Epoch B) (Q : Fin (H.committee e).n → Bool)
      (gone : ∀ v, Q v = true → H.Gone S e v) (many : (H.committee e).f < count Q)
      (lapsed : ∀ n, (S.nodes n).epoch = e → ¬ (S.nodes n).checked) :
      Step S { S with plundered := fun e' => e' = e ∨ S.plundered e' }

/-- Any number of steps. -/
inductive Steps : Course Node B → Course Node B → Prop
  | refl (S : Course Node B) : Steps S S
  | step {S T U : Course Node B} : Steps S T → H.Step T U → Steps S U

end Shard
end Dag
