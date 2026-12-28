import Dag.Sim

/-!
# Runs that exist

A theorem about all runs says nothing if there are none, or none that decide
anything. Lean runs this one in full as it checks the file. -/

namespace Dag.Examples

/-- Four members, of which member 0 lies and leads round 1. -/
def four : Committee where
  n := 4
  f := 1
  p := 1
  ranks := 1
  depth := 64
  leader r _ := ⟨(r - 1) % 4, Nat.mod_lt _ (by decide)⟩
  third := by decide
  spare := by decide
  ranks_pos := by decide
  depth_pos := by decide

structure Block where
  author : Fin 4
  round : Nat
  version : Nat
deriving DecidableEq

/-- Member 1. -/
def one : Fin four.n := ⟨1, by decide⟩

def liar (v : Fin 4) : Bool := v == 0
def first (v : Fin 4) : Block := ⟨v, 0, 0⟩

/-- The liar makes two blocks of round 1. In round 2 members 1 and 2 vote for
the first, and member 3 for the second. The liar votes for both, in two
blocks. -/
def split : Content four Block where
  author b := b.author
  round b := b.round
  refs b := match b.round, b.author, b.version with
    | 0, _, _ => []
    | 1, v, _ => [first v]
    | 2, 0, k => [⟨0, 1, k⟩]
    | 2, 1, _ => [⟨1, 1, 0⟩, ⟨0, 1, 0⟩, ⟨2, 1, 0⟩, ⟨3, 1, 0⟩]
    | 2, 2, _ => [⟨2, 1, 0⟩, ⟨0, 1, 0⟩]
    | 2, 3, _ => [⟨3, 1, 0⟩, ⟨0, 1, 1⟩]
    | r + 1, v, _ => [⟨v, r, 0⟩]
  claim _ _ := none

/-- All these blocks are made, and member 1 takes in all it needs for the
fast path. -/
def acts : List (Act four Block) :=
  [.make ⟨0, 1, 0⟩, .make ⟨0, 1, 1⟩, .make ⟨1, 1, 0⟩, .make ⟨2, 1, 0⟩, .make ⟨3, 1, 0⟩,
    .make ⟨1, 2, 0⟩, .make ⟨2, 2, 0⟩, .make ⟨3, 2, 0⟩, .make ⟨0, 2, 0⟩, .make ⟨0, 2, 1⟩,
    .take one ⟨0, 1, 0⟩, .take one ⟨1, 1, 0⟩, .take one ⟨2, 1, 0⟩, .take one ⟨3, 1, 0⟩,
    .take one ⟨0, 2, 0⟩, .take one ⟨1, 2, 0⟩, .take one ⟨2, 2, 0⟩, .decide one 1]

/-- There is a run in which the liar makes two blocks for its slot and an
honest member commits one of them, with a sub-DAG of the block and the one
before it. -/
theorem commits : ∃ S : State four Block, Run split liar S ∧
    (S.members one).decided = [.commit ⟨0, 1, 0⟩] ∧
    (S.members one).subdags.map (fun sub => [sub ⟨0, 1, 0⟩, sub ⟨0, 0, 0⟩, sub ⟨1, 1, 0⟩]) =
      [[true, true, false]] := by
  have ran : ((Sim.start first).acts split liar acts).isSome = true := by decide +kernel
  obtain ⟨S, h⟩ := Option.isSome_iff_exists.mp ran
  refine ⟨S.state, Sim.run (by decide) (by decide) h, ?_, ?_⟩
  · have : ((Sim.start first).acts split liar acts).map (fun S => (S.members one).decided) =
        some [.commit ⟨0, 1, 0⟩] := by decide +kernel
    simpa [h, Sim.state] using this
  · have : ((Sim.start first).acts split liar acts).map (fun S => (S.members one).subdags.map
        fun sub => [sub ⟨0, 1, 0⟩, sub ⟨0, 0, 0⟩, sub ⟨1, 1, 0⟩]) =
        some [[true, true, false]] := by decide +kernel
    simpa [h, Sim.state] using this

end Dag.Examples
