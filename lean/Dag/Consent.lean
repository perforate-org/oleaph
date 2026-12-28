import Dag.Live

/-!
# How a committee changes itself

The members make a change of the committee through the blocks of the shard
itself. Each posts the key it goes on under; once a quorum's are on record,
each endorses the change that names them; and once a quorum endorsed one
change, each offers it with their signatures. The first of those that commits
ends the epoch (`crates/replication/bft/src/dag/member/consents.rs`,
`posts.rs`; `specs/consent`).

This file says what is assumed of the members besides what `Live.lean` does.
`epoch_ends` in `Theorems.lean` rests on it.
-/

namespace Dag
variable {K : Committee} {B Key Change : Type} [DecidableEq B]

/-- An order by which the members of a committee change it. -/
inductive Order (K : Committee) (Key Change : Type) where
  /-- The key that `v` goes on under. -/
  | next (v : Fin K.n) (key : Key)
  /-- What `v` signed: that it is for `c`. -/
  | endorse (v : Fin K.n) (c : Change)
  /-- A change, with the signatures of a quorum that is for it. -/
  | change

/-- What the blocks carry of such orders, and what the members read from what
was committed. -/
structure Renewal (K : Committee) (B Key Change : Type) where
  carries : B → Order K Key Change → Prop
  /-- The key that each member goes on under: the first it posted. -/
  named : List (B → Bool) → Fin K.n → Option Key
  /-- The change to make, by those keys. -/
  wish : (Fin K.n → Option Key) → Change
  /-- Whether the epoch ends with the last of the sub-DAGs committed. -/
  ended : List (B → Bool) → Bool
  noted : ∀ {L x v k}, taken L x = true → carries x (.next v k) → (named L v).isSome = true
  first : ∀ {L L' v k}, L <+: L' → named L v = some k → named L' v = some k
  /-- The first sub-DAG with a change that a quorum is for ends the epoch. -/
  ends : ∀ {L sub x}, sub x = true → carries x .change → ended (L ++ [sub]) = true

namespace Renewal
variable (N : Renewal K B Key Change)

/-- Whether the epoch ended with some sub-DAG of `L`. -/
def Over (L : List (B → Bool)) : Prop := ∃ L', L' <+: L ∧ N.ended L' = true

/-- Whether `v` endorsed `c` in what `L` committed. The code keeps the last few
changes that a member endorsed: as many as one that follows the rules comes to
endorse while the committee is asked for one thing (`KEPT`). -/
def Endorsed (L : List (B → Bool)) (c : Change) (v : Fin K.n) : Prop :=
  ∃ x, taken L x = true ∧ N.carries x (.endorse v c)

/-- Whether nothing more is to come of an order. -/
def Settled (L : List (B → Bool)) : Order K Key Change → Prop
  | .next v _ => (N.named L v).isSome = true
  | .endorse v c => N.Endorsed L c v
  | .change => N.Over L

/-- What a member `v` that committed `L`, and goes on under `key`, has to
order. -/
inductive Due (key : Key) (L : List (B → Bool)) (v : Fin K.n) : Order K Key Change → Prop
  | next : Due key L v (.next v key)
  | endorse (enough : K.quorum ≤ count fun w => (N.named L w).isSome) :
      Due key L v (.endorse v (N.wish (N.named L)))
  | change (c : Change) (Q : Fin K.n → Bool) (enough : K.quorum ≤ count Q)
      (all : ∀ w, Q w = true → N.Endorsed L c w) : Due key L v .change

end Renewal

variable (C : Content K B)

/-- `b`, or a block of its author that it reaches through that one's blocks
alone. -/
inductive Own (b : B) : B → Prop
  | self : Own b b
  | ref {y x : B} : Own b y → x ∈ C.refs y → C.author x = C.author b → C.round x < C.round y →
      Own b x

/-- Whether a leader block that refers to `b` sweeps up a block with `o`: `b` or
one before it has it, above the floor of a block of the round after `b`. -/
def Offers (N : Renewal K B Key Change) (b : B) (o : Order K Key Change) : Prop :=
  ∃ x, Own C b x ∧ N.carries x o ∧ C.round b + 1 < C.round x + K.depth

/-- **What the members do about a change that is wanted**, while the epoch
lasts. `has i v o` says that member `v` has `o` in hand at moment `i`, to
offer it (`Posts`). -/
structure Consents (N : Renewal K B Key Change) (faulty : Fin K.n → Bool) (S : Nat → State K B)
    (key : Fin K.n → Key) (has : Nat → Fin K.n → Order K Key Change → Prop) : Prop where
  /-- A member comes to have in hand what it has to order, -/
  takes_up : ∀ i v o, faulty v = false →
    (∀ j, i ≤ j → N.Due (key v) ((S j).members v).subdags v o) →
    ∃ i', ∀ j, i' ≤ j → has j v o ∨ N.Settled ((S j).members v).subdags o
  /-- hands it on to all others if nothing comes of it, -/
  hands_on : ∀ i v o, faulty v = false →
    (∀ j, i ≤ j → has j v o ∨ N.Settled ((S j).members v).subdags o) →
    ∃ i', ∀ j, i' ≤ j → ∀ w, faulty w = false →
      has j w o ∨ N.Settled ((S j).members w).subdags o
  /-- and offers what it has in hand in its blocks again and again, often enough
  that a leader never misses it (`Depth::between_offers`). Only its first
  block after it made none for a round or more need not have it. -/
  offers : ∀ i v o, faulty v = false →
    (∀ j, i ≤ j → has j v o ∨ N.Settled ((S j).members v).subdags o) →
    ∃ i', ∀ j, i' ≤ j → ∀ b, New S j b → C.author b = v →
      (∃ q ∈ C.refs b, C.author q = v ∧ C.round q + 1 = C.round b) →
      Offers C N b o ∨ N.Settled ((S j).members v).subdags o

/-- All of it, for a committee that is to change. While the epoch lasts, its
members go on as `Live.lean` says; nothing is asked of them after its end but
what `Closes` does. -/
structure Changing (N : Renewal K B Key Change) (faulty : Fin K.n → Bool) (S : Nat → State K B)
    (clock : Nat → Nat) (T : Bounds) (key : Fin K.n → Key)
    (has : Nat → Fin K.n → Order K Key Change → Prop) : Prop where
  unfolds : Unfolds C faulty S clock
  /-- A leader block reaches further than what it refers to. -/
  deep : 1 < K.depth
  lasting : (∀ i v, faulty v = false → ¬ N.Over ((S i).members v).subdags) →
    Lively C faulty S clock T ∧ Consents C N faulty S key has

/-- **What the members do once the epoch ended for some of them**, which decide
no more. -/
structure Closes (N : Renewal K B Key Change) (faulty : Fin K.n → Bool) (S : Nat → State K B)
    (clock : Nat → Nat) (T : Bounds) : Prop where
  /-- Those for which it did not yet still get the blocks they lack: also from those for which it
  ended (`Sits` in `settle.qnt`), -/
  delivers : ∀ i b w, faulty w = false → b ∈ ((S i).members w).dag →
    ∀ j, max T.calm (clock i) + T.delivery ≤ clock j → ∀ v, faulty v = false →
      b ∈ ((S j).members v).dag ∨ C.round b < ((S j).members v).last ∨
        N.Over ((S j).members v).subdags
  /-- and decide what those decide. -/
  decides : ∀ i v k, faulty v = false →
    decided C ((S i).members v).dag ((S i).members v).decided.length k ≠ .undecided →
    ∃ j, ((S i).members v).decided.length < ((S j).members v).decided.length ∨
      N.Over ((S j).members v).subdags

end Dag
