import Dag.Protocol

/-!
# Runs of one committee

The members and the network as a transition system. `Epochs.lean` says how one
committee follows another. It allows more than the
model does: a member may do any of these at any time, and a liar may make
any blocks at all. What holds of all these runs holds of those of the model.
-/

namespace Dag
variable {K : Committee} {B : Type} [DecidableEq B] (C : Content K B)

/-- What a member decided, and what that committed. -/
@[ext] structure Ledger (B : Type) where
  /-- Its decisions, slot by slot: it never decides a slot twice. -/
  decided : List (Decision B) := []
  /-- The sub-DAG of each leader block it committed. -/
  subdags : List (B → Bool) := []
  /-- The round of the last leader block it committed. -/
  last : Nat := 0

/-- What a member keeps. -/
structure Member (B : Type) extends Ledger B where
  /-- The blocks it holds. -/
  dag : List B

/-- Whether `x` is in one of `subs`. -/
def taken (subs : List (B → Bool)) (x : B) : Bool := subs.any fun sub => sub x

/-- Whether `b` may be the next block of an honest author, after those
`made`: it is of a later round than all of its others, and refers to the last
of them. Nothing more is asked of it. -/
def Follows (made : B → Prop) (b : B) : Prop :=
  (∀ c, made c → C.author c = C.author b → C.round c < C.round b) ∧
    ∃ q, q ∈ C.refs b ∧ C.author q = C.author b ∧
      ∀ c, made c → C.author c = C.author b → C.round c ≤ C.round q

/-- What a member may do by itself, of the blocks `there` to be had. -/
inductive Does (there : B → Prop) (m : Member B) : Member B → Prop
  /-- It takes in a block. -/
  | take (b : B) (had : there b) (ok : acceptable C m.dag m.last b = true) :
      Does there m { m with dag := b :: m.dag }
  /-- It lets go of blocks of rounds it keeps no more. -/
  | drop (kept : B → Bool)
      (old : ∀ b, b ∈ m.dag → keeps K m.last (C.round b) = true → kept b = true) :
      Does there m { m with dag := m.dag.filter kept }
  /-- It skips its next slot. -/
  | skip (k : Nat) (next : decided C m.dag m.decided.length k = .skip) :
      Does there m { m with decided := m.decided ++ [.skip] }
  /-- It commits a block to its next slot. -/
  | commit (k : Nat) (b : B) (next : decided C m.dag m.decided.length k = .commit b) :
      Does there m
        { m with
          decided := m.decided ++ [.commit b]
          subdags := m.subdags ++ [sweeps C m.dag (taken m.subdags) b]
          last := C.round b }

/-- The state of a committee. -/
structure State (K : Committee) (B : Type) where
  /-- The blocks made so far, by anyone. -/
  made : B → Prop
  members : Fin K.n → Member B

/-- `S` with member `v` in state `m`. -/
def State.set (S : State K B) (v : Fin K.n) (m : Member B) : State K B :=
  { S with members := fun w => if w = v then m else S.members w }

/-- The state a committee starts in: `first v` is the block of round 0 of
member `v`, and each member holds them all. -/
structure Start (first : Fin K.n → B) (S : State K B) : Prop where
  author : ∀ v, C.author (first v) = v
  round : ∀ v, C.round (first v) = 0
  refs : ∀ v, C.refs (first v) = []
  made : ∀ b, S.made b ↔ ∃ v, b = first v
  members : ∀ v, S.members v = { dag := (List.finRange K.n).map first }

/-- One step of the committee, of whose members the `faulty` lie. -/
inductive Step (faulty : Fin K.n → Bool) (S : State K B) : State K B → Prop
  /-- Someone makes a block. A liar makes any. -/
  | make (b : B) (honest : faulty (C.author b) = false → Follows C S.made b) :
      Step faulty S { S with made := fun c => c = b ∨ S.made c }
  /-- A member does something, of the blocks that were made. -/
  | act (v : Fin K.n) (m : Member B) (does : Does C S.made (S.members v) m) :
      Step faulty S (S.set v m)

/-- Any number of steps. -/
inductive Steps (faulty : Fin K.n → Bool) : State K B → State K B → Prop
  | refl (S : State K B) : Steps faulty S S
  | step {S T U : State K B} : Steps faulty S T → Step C faulty T U → Steps faulty S U

/-- A run: a committee that starts with at most `f` liars and comes to `S`. -/
structure Run (faulty : Fin K.n → Bool) (S : State K B) : Prop where
  few : count faulty ≤ K.f
  steps : ∃ first S₀, Start C first S₀ ∧ Steps C faulty S₀ S

end Dag
