import Dag.Theorems

/-!
# Runs that a computer can follow

`Step` says which steps are allowed. `Sim.act` takes one, if it is, and
`Sim.act_step` proves that it takes no other. `Replay.lean` drives it along
recorded runs of the Quint model, and `Examples.lean` along a run small enough
to check in a proof, so that the theorems are known to speak of something.
-/

namespace Dag
variable {K : Committee} {B : Type} [DecidableEq B] (C : Content K B)

/-- `State`, with the blocks made as a list. -/
structure Sim (K : Committee) (B : Type) where
  made : List B
  members : Fin K.n → Member B

def Sim.state (S : Sim K B) : State K B := ⟨fun b => b ∈ S.made, S.members⟩

/-- What someone does. -/
inductive Act (K : Committee) (B : Type) where
  | make (b : B)
  | take (v : Fin K.n) (b : B)
  /-- Lets go of all it keeps no more. -/
  | drop (v : Fin K.n)
  /-- Decides its next slot, from the `k` slots after it. -/
  | decide (v : Fin K.n) (k : Nat)

/-- Whether `b` may be the next block of an honest author, after those
`made`. -/
def follows (made : List B) (b : B) : Bool :=
  let own := made.filter fun c => C.author c == C.author b
  own.all (fun c => decide (C.round c < C.round b)) &&
    (C.refs b).any fun q =>
      C.author q == C.author b && own.all fun c => decide (C.round c ≤ C.round q)

/-- `S` with member `v` in state `m`. -/
def Sim.set (S : Sim K B) (v : Fin K.n) (m : Member B) : Sim K B :=
  { S with members := fun w => if w = v then m else S.members w }

/-- `S` after `a`, if `a` is allowed. -/
def Sim.act (faulty : Fin K.n → Bool) (S : Sim K B) : Act K B → Option (Sim K B)
  | .make b =>
    if faulty (C.author b) || follows C S.made b then some { S with made := b :: S.made }
    else none
  | .take v b =>
    let m := S.members v
    if S.made.contains b && acceptable C m.dag m.last b then
      some (S.set v { m with dag := b :: m.dag })
    else none
  | .drop v =>
    let m := S.members v
    some (S.set v { m with dag := m.dag.filter fun b => keeps K m.last (C.round b) })
  | .decide v k =>
    let m := S.members v
    match decided C m.dag m.decided.length k with
    | .undecided => none
    | .skip => some (S.set v { m with decided := m.decided ++ [.skip] })
    | .commit b => some (S.set v
        { m with
          decided := m.decided ++ [.commit b]
          subdags := m.subdags ++ [sweeps C m.dag (taken m.subdags) b]
          last := C.round b })

/-- `S` after all of `as`, if each is allowed in its turn. -/
def Sim.acts (faulty : Fin K.n → Bool) : Sim K B → List (Act K B) → Option (Sim K B)
  | S, [] => some S
  | S, a :: as => (S.act C faulty a).bind fun T => T.acts faulty as

variable {C} {faulty : Fin K.n → Bool}

theorem Sim.act_step {S T : Sim K B} {a : Act K B} (h : S.act C faulty a = some T) :
    Step C faulty S.state T.state := by
  cases a with
  | make b =>
    simp only [Sim.act] at h
    split at h
    · next ok =>
      cases h
      have e : Sim.state { S with made := b :: S.made } =
          { S.state with made := fun c => c = b ∨ S.state.made c } := by
        simp [Sim.state]
      rw [e]
      refine .make b fun honest => ?_
      simp only [honest, Bool.false_or, follows, Bool.and_eq_true, List.all_eq_true,
        List.any_eq_true, List.mem_filter, beq_iff_eq, decide_eq_true_eq, and_imp] at ok
      exact ⟨ok.1, ok.2⟩
    · simp at h
  | take v b =>
    simp only [Sim.act] at h
    split at h
    · next ok =>
      cases h
      simp only [Bool.and_eq_true, List.contains_iff_mem] at ok
      exact .act v _ (.take b ok.1 ok.2)
    · simp at h
  | drop v =>
    simp only [Sim.act] at h
    cases h
    exact .act v _ (.drop _ fun _ _ h => h)
  | decide v k =>
    simp only [Sim.act] at h
    split at h
    · simp at h
    · next hd => cases h; exact .act v _ (.skip k hd)
    · next b hd => cases h; exact .act v _ (.commit k b hd)

theorem Steps.trans {S T U : State K B} (h : Steps C faulty S T) (h' : Steps C faulty T U) :
    Steps C faulty S U := by
  induction h' with
  | refl => exact h
  | step _ s ih => exact .step ih s

theorem Sim.acts_steps (as : List (Act K B)) : ∀ {S T : Sim K B},
    S.acts C faulty as = some T → Steps C faulty S.state T.state := by
  induction as with
  | nil => intro S T h; simp only [Sim.acts, Option.some.injEq] at h; exact h ▸ .refl _
  | cons a as ih =>
    intro S T h
    simp only [Sim.acts, Option.bind_eq_some_iff] at h
    obtain ⟨U, h1, h2⟩ := h
    exact Steps.trans (.step (.refl _) (Sim.act_step h1)) (ih h2)

/-- The state a committee whose first blocks are `first` starts in. -/
def Sim.start (first : Fin K.n → B) : Sim K B :=
  let made := (List.finRange K.n).map first
  ⟨made, fun _ => { dag := made }⟩

theorem Sim.run {first : Fin K.n → B} {as : List (Act K B)} {S : Sim K B}
    (few : count faulty ≤ K.f)
    (genesis : ∀ v, C.author (first v) = v ∧ C.round (first v) = 0 ∧ C.refs (first v) = [])
    (h : (Sim.start first).acts C faulty as = some S) : Run C faulty S.state where
  few := few
  steps := ⟨first, (Sim.start first).state,
    { author := fun v => (genesis v).1
      round := fun v => (genesis v).2.1
      refs := fun v => (genesis v).2.2
      made := fun b => by simp [Sim.state, Sim.start, eq_comm]
      members := fun _ => rfl },
    Sim.acts_steps as h⟩

end Dag
