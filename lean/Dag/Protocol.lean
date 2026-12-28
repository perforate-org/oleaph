/-!
# The rules

The consensus of a `bft` shard as `specs/dag/dag.qnt` states it and
`crates/replication/bft/src/dag` runs it: which blocks a member takes in,
and what they decide. Everything here can be run: `Replay.lean` holds these
definitions to a recorded run of the model.

This file and `Run.lean` say what the theorems of `Theorems.lean` are about.
A reader has to check these three; Lean checks the rest.
-/

namespace Dag

/-- A committee of `n` members, set to tolerate `f` faults, with a fast path
that does without `p` votes (`Tolerance`), and its schedule of leaders
(`Rota`). -/
structure Committee where
  n : Nat
  f : Nat
  p : Nat
  /-- The leader slots of a round. -/
  ranks : Nat
  /-- How far under a block its floor is (`Depth`). -/
  depth : Nat
  /-- The leader of a round's slot, by its rank. -/
  leader : Nat → Nat → Fin n
  third : 3 * f + 1 ≤ n
  spare : p ≤ f
  ranks_pos : 0 < ranks
  depth_pos : 0 < depth

namespace Committee
variable (K : Committee)

/-- `Tolerance::quorum`. -/
def quorum : Nat := K.n - K.f

/-- `Tolerance::fast_quorum`. -/
def fastQuorum : Nat := K.n - K.p

end Committee

/-- A leader slot. -/
structure Slot where
  round : Nat
  rank : Nat
deriving DecidableEq, Repr

/-- What a block claims of the slot two rounds before it. -/
inductive Claim (B : Type) where
  | commit (b : B)
  | skip
deriving DecidableEq, Repr

/-- What a slot is decided as. -/
inductive Decision (B : Type) where
  | commit (b : B)
  | skip
  | undecided
deriving DecidableEq, Repr

/-- What each block says. A block is named by the hash of its content, so
its name `b : B` fixes what it says: two blocks of one author and round are
two names. -/
structure Content (K : Committee) (B : Type) where
  author : B → Fin K.n
  round : B → Nat
  refs : B → List B
  /-- Its claim of each rank's slot of the round two before. -/
  claim : B → Nat → Option (Claim B)

/-- How many of `n` members `q` holds of. -/
def count {n : Nat} (q : Fin n → Bool) : Nat := (List.finRange n).countP q

section Rules
variable {K : Committee} {B : Type} [DecidableEq B] (C : Content K B)

/-! ## Slots -/

/-- The slot of number `i`, in the order of the slots. -/
def slotAt (K : Committee) (i : Nat) : Slot := ⟨1 + i / K.ranks, i % K.ranks⟩

/-- Whether `b` is a block of slot `s`. -/
def inSlot (s : Slot) (b : B) : Bool :=
  C.round b == s.round && C.author b == K.leader s.round s.rank

/-- Whether `b` leads a slot of its round. -/
def leads (b : B) : Bool :=
  decide (1 ≤ C.round b) &&
    (List.range K.ranks).any fun k => K.leader (C.round b) k == C.author b

/-! ## What a block says of a slot -/

/-- `x` votes for `t`. -/
def votes (t x : B) : Bool := C.round x == C.round t + 1 && (C.refs x).contains t

/-- `x` votes to skip `s`. -/
def skips (s : Slot) (x : B) : Bool :=
  C.round x == s.round + 1 && (C.refs x).all fun q => !inSlot C s q

/-- `x` starts again past round `r`: it comes after none of its author's
blocks of `r` or later. -/
def passes (r : Nat) (x : B) : Bool :=
  decide (r < C.round x) &&
    (C.refs x).all fun q => C.author q != C.author x || decide (C.round q < r)

/-- `x` shows that its author does not vote for `t`, a block of `s`. -/
def opposes (s : Slot) (t x : B) : Bool :=
  (C.round x == s.round + 1 && !(C.refs x).contains t) || passes C (s.round + 1) x

/-- `x` claims `c` of `s`. -/
def claims (s : Slot) (c : Claim B) (x : B) : Bool :=
  C.round x == s.round + 2 && C.claim x s.rank == some c

/-! ## Counting members -/

/-- The members with a block in `D` that `q` holds of. -/
def by' (D : List B) (q : B → Bool) (v : Fin K.n) : Bool :=
  D.any fun x => C.author x == v && q x

/-- How many they are. -/
def tally (D : List B) (q : B → Bool) : Nat := count (by' C D q)

/-- Whether claim `c` of `s` is true of `D`. -/
def shows (D : List B) (s : Slot) : Claim B → Bool
  | .commit t => D.contains t && inSlot C s t && decide (K.quorum ≤ tally C D (votes C t))
  | .skip => decide (K.quorum ≤ tally C D (skips C s))

/-! ## Taking a block in -/

/-- Whether `q` is above the floor of `b`. -/
def above (b q : B) : Bool := decide (C.round b < C.round q + K.depth)

/-- Whether a member whose last committed leader block is of round `last`
keeps the blocks of round `r`: those above two floors under it. -/
def keeps (K : Committee) (last r : Nat) : Bool := decide (last < r + 2 * K.depth)

/-- Whether such a member needs `q`, which `b` refers to, to take `b` in. -/
def needs (last : Nat) (b q : B) : Bool :=
  keeps K last (C.round q) && (above C b q || decide (last ≤ C.round q))

/-- Whether a block may be `b`, whatever DAG it is seen from. -/
def wellFormed (b : B) : Bool :=
  decide (1 ≤ C.round b) &&
  ((C.refs b).all fun q => decide (C.round q < C.round b)) &&
  ((C.refs b).all fun q => (C.refs b).all fun q' =>
    !(C.author q == C.author q' && C.round q == C.round q') || q == q') &&
  ((C.refs b).any fun q => C.author q == C.author b) &&
  ((C.refs b).all fun q => C.author q == C.author b || above C b q) &&
  (leads C b || (C.refs b).all fun q =>
    C.author q == C.author b || (C.round q + 1 == C.round b && leads C q)) &&
  (!leads C b || C.round b == 1 ||
    decide (K.quorum ≤ tally C (C.refs b) fun q => C.round q + 1 == C.round b)) &&
  (decide (3 ≤ C.round b) || (List.range K.ranks).all fun k => C.claim b k == none)

/-- Whether a member that holds `D`, and whose last committed leader block
is of round `last`, takes `b` in (`Dag::insert`). The limit on waiting
commands, which only refuses more, is left out. -/
def acceptable (D : List B) (last : Nat) (b : B) : Bool :=
  wellFormed C b &&
  keeps K last (C.round b) &&
  ((C.refs b).all fun q => !needs C last b q || D.contains q) &&
  (decide (C.round b < 2) || !keeps K last (C.round b - 1) ||
    decide (K.quorum ≤ tally C D fun q => C.round q + 1 == C.round b)) &&
  (decide (C.round b < 3) || !keeps K last (C.round b - 2) ||
    (List.range K.ranks).all fun k =>
      match C.claim b k with
      | none => true
      | some c => shows C D ⟨C.round b - 2, k⟩ c)

/-! ## Deciding -/

/-- The blocks of `D` in `S`, and those a block of `S` refers to. -/
def grow (D S : List B) : List B :=
  D.filter fun x => S.contains x || S.any fun y => (C.refs y).contains x

/-- `grow`, `k` times over. -/
def grown (D : List B) (a : B) : Nat → List B
  | 0 => [a]
  | k + 1 => grow C D (grown D a k)

/-- `a` and the blocks it reaches through blocks of `D`. -/
def history (D : List B) (a : B) : List B := grown C D a (C.round a)

/-- Whether `H`, an anchor's history, shows that the fast path cannot have
committed `t`. -/
def eliminated (H : List B) (s : Slot) (t : B) : Bool :=
  let against := by' C H (opposes C s t)
  decide (K.f + K.p < count against) ||
    ((H.any fun d => inSlot C s d && d != t) &&
      decide (K.f + K.p ≤ count fun v => against v && v != K.leader s.round s.rank))

/-- What an anchor with history `H` settles of `s`: `none` leaves it to the
next anchor. -/
def anchored (H : List B) (s : Slot) : Option (Decision B) :=
  match H.find? fun t => inSlot C s t && H.any (claims C s (.commit t)) with
  | some t => some (.commit t)
  | none =>
    if H.any (claims C s .skip) then some .skip
    else match H.filter fun t => inSlot C s t && !eliminated C H s t with
      | [] => some .skip
      | t :: more => if more.all (· == t) then some (.commit t) else none

/-- What the anchors settle of `s`, from the decisions of the slots of
number `j` and on. -/
def indirect (D : List B) (s : Slot) : Nat → List (Decision B) → Decision B
  | _, [] => .undecided
  | j, d :: later =>
    if (slotAt K j).round < s.round + 3 then indirect D s (j + 1) later
    else match d with
      | .skip => indirect D s (j + 1) later
      | .undecided => .undecided
      | .commit a => match anchored C (history C D a) s with
        | some d => d
        | none => indirect D s (j + 1) later

/-- What `D` decides of slot number `i`, from the decisions of the slots
after it. -/
def decideAt (D : List B) (i : Nat) (later : List (Decision B)) : Decision B :=
  let s := slotAt K i
  match D.find? fun t => inSlot C s t && decide (K.fastQuorum ≤ tally C D (votes C t)) with
  | some t => .commit t
  | none =>
    match D.find? fun t =>
        inSlot C s t && decide (K.quorum ≤ tally C D (claims C s (.commit t))) with
    | some t => .commit t
    | none =>
      if K.quorum ≤ tally C D (claims C s .skip) then .skip
      else indirect C D s (i + 1) later

/-- What `D` decides of the `k` slots from number `i` on. -/
def decisions (D : List B) : Nat → Nat → List (Decision B)
  | _, 0 => []
  | i, k + 1 => let later := decisions D (i + 1) k; decideAt C D i later :: later

/-- What `D` decides of slot number `i`, looking at `k` slots after it. -/
def decided (D : List B) (i k : Nat) : Decision B := decideAt C D i (decisions C D (i + 1) k)

/-- Whether `x` is in the sub-DAG that leader block `b` commits: one it
reaches above its floor that is not among those `done`. -/
def sweeps (D : List B) (done : B → Bool) (b x : B) : Bool :=
  (history C D b).contains x && above C b x && !done x

end Rules
end Dag
