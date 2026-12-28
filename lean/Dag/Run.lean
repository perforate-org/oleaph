import Dag.Protocol

/-!
# Runs

The members and the network as a transition system. It allows more than the
model does: a member may do any of these at any time, and a liar may make
any blocks at all. What holds of all these runs holds of those of the model.
-/

namespace Dag
variable {K : Committee} {B : Type} [DecidableEq B] (C : Content K B)

/-- What a member keeps. -/
structure Member (B : Type) where
  /-- The blocks it holds. -/
  dag : List B
  /-- Its decisions, slot by slot: it never decides a slot twice. -/
  decided : List (Decision B)
  /-- The sub-DAG of each leader block it committed. -/
  subdags : List (B → Bool)
  /-- The round of the last leader block it committed. -/
  last : Nat

/-- Whether `x` is in one of `subs`. -/
def taken (subs : List (B → Bool)) (x : B) : Bool := subs.any fun sub => sub x

/-- The state of the shard. -/
structure State (K : Committee) (B : Type) where
  /-- The blocks made so far, by anyone. -/
  made : B → Prop
  members : Fin K.n → Member B

/-- `S` with member `v` in state `m`. -/
def State.set (S : State K B) (v : Fin K.n) (m : Member B) : State K B :=
  { S with members := fun w => if w = v then m else S.members w }

/-- The state a shard starts in: `first v` is the block of round 0 of
member `v`, and each member holds them all. -/
structure Start (first : Fin K.n → B) (S : State K B) : Prop where
  author : ∀ v, C.author (first v) = v
  round : ∀ v, C.round (first v) = 0
  refs : ∀ v, C.refs (first v) = []
  made : ∀ b, S.made b ↔ ∃ v, b = first v
  members : ∀ v, S.members v = ⟨(List.finRange K.n).map first, [], [], 0⟩

/-- One step of the shard, of whose members the `faulty` lie. -/
inductive Step (faulty : Fin K.n → Bool) : State K B → State K B → Prop
  /-- Someone makes a block. A liar makes any. An honest member makes a
  block of a later round than all of its others, which refers to the last
  of them. Nothing more is asked of it. -/
  | make (S : State K B) (b : B)
      (honest : faulty (C.author b) = false →
        (∀ c, S.made c → C.author c = C.author b → C.round c < C.round b) ∧
        ∃ q, q ∈ C.refs b ∧ C.author q = C.author b ∧
          ∀ c, S.made c → C.author c = C.author b → C.round c ≤ C.round q) :
      Step faulty S { S with made := fun c => c = b ∨ S.made c }
  /-- A member takes in a block that was made. -/
  | take (S : State K B) (v : Fin K.n) (b : B) (made : S.made b)
      (ok : acceptable C (S.members v).dag (S.members v).last b = true) :
      Step faulty S (S.set v { S.members v with dag := b :: (S.members v).dag })
  /-- A member lets go of blocks of rounds it keeps no more. -/
  | drop (S : State K B) (v : Fin K.n) (kept : B → Bool)
      (old : ∀ b, b ∈ (S.members v).dag → keeps K (S.members v).last (C.round b) = true →
        kept b = true) :
      Step faulty S (S.set v { S.members v with dag := (S.members v).dag.filter kept })
  /-- A member skips its next slot. -/
  | skip (S : State K B) (v : Fin K.n) (k : Nat)
      (next : decided C (S.members v).dag (S.members v).decided.length k = .skip) :
      Step faulty S (S.set v { S.members v with decided := (S.members v).decided ++ [.skip] })
  /-- A member commits a block to its next slot. -/
  | commit (S : State K B) (v : Fin K.n) (k : Nat) (b : B)
      (next : decided C (S.members v).dag (S.members v).decided.length k = .commit b) :
      Step faulty S (S.set v
        { S.members v with
          decided := (S.members v).decided ++ [.commit b]
          subdags := (S.members v).subdags ++
            [sweeps C (S.members v).dag (taken (S.members v).subdags) b]
          last := C.round b })

/-- Any number of steps. -/
inductive Steps (faulty : Fin K.n → Bool) : State K B → State K B → Prop
  | refl (S : State K B) : Steps faulty S S
  | step {S T U : State K B} : Steps faulty S T → Step C faulty T U → Steps faulty S U

/-- A run: a shard that starts with at most `f` liars and comes to `S`. -/
structure Run (faulty : Fin K.n → Bool) (S : State K B) : Prop where
  few : count faulty ≤ K.f
  steps : ∃ first S₀, Start C first S₀ ∧ Steps C faulty S₀ S

end Dag
