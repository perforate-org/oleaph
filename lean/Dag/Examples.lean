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
def one : Fin 4 := 1
/-- Member 2. -/
def two : Fin 4 := 2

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

/-! ## Two epochs -/

/-- A shard of these four alone, whose epochs end with their first sub-DAG. -/
def shard : Shard (Fin 4) Block where
  committee _ := four
  content _ := split
  seat _ v := v
  first _ := first
  first_author _ _ := rfl
  first_round _ _ := rfl
  first_refs _ _ := rfl
  ended _ L := !L.isEmpty
  loose _ := liar
  carried _ _ := false
  few_first := by decide
  few _ _ _ := by decide

/-- A run of the first committee, as one of the shard. -/
def among (S : Sim four Block) : Course (Fin 4) Block where
  made e b := (e = [] ∧ b ∈ S.made) ∨ (e ≠ [] ∧ ∃ v, b = first v)
  nodes v := { epoch := [], member := S.members v, checked := True }
  said _ _ _ := False
  plundered _ := False

/-- Whether whoever does `a` has yet to commit anything. -/
def early (S : Sim four Block) : Act four Block → Bool
  | .make b => (S.members b.author).subdags.isEmpty
  | .take v _ | .drop v | .decide v _ => (S.members v).subdags.isEmpty

theorem among_set (S : Sim four Block) (v : Fin 4) (m : Member Block) :
    among (S.set v m) = (among S).set v { (among S).nodes v with member := m } := by
  simp only [among, Course.set, Sim.set, Course.mk.injEq, true_and, and_true]
  funext w
  by_cases h : w = v
  · subst h; simp; exact fun h => absurd rfl h
  · simp [h]; exact fun e => absurd e h

theorem among_step {S T : Sim four Block} {a : Act four Block} (before : early S a = true)
    (h : S.act split liar a = some T) : shard.Step (among S) (among T) := by
  have does : ∀ (v : Fin 4) (m : Member Block), (S.members v).subdags.isEmpty = true →
      Does split (fun b => b ∈ S.made) (S.members v) m →
      shard.Step (among S) (among (S.set v m)) := by
    intro v m e d
    rw [among_set]
    refine .act v m (by simpa [shard, among] using e) ?_
    cases d with
    | take b had ok => exact .take b ⟨trivial, .inl (.inl ⟨rfl, had⟩)⟩ ok
    | drop kept old => exact .drop kept old
    | skip k next => exact .skip k next
    | commit k b next => exact .commit k b next
  cases a with
  | make b =>
    simp only [Sim.act] at h
    split at h
    · next ok =>
      cases h
      have e : among { S with made := b :: S.made } = { among S with
          made := fun e' b' => (e' = [] ∧ b' = b) ∨ (among S).made e' b' } := by
        simp only [among, Course.mk.injEq, and_true]
        funext e' b'
        apply propext
        by_cases h : e' = [] <;> simp [h]
      rw [e]
      refine .make [] b fun honest => ⟨rfl, ?_, ?_⟩
      · simp only [early] at before
        show (!(S.members b.author).subdags.isEmpty) = false
        simp [before]
      have honest : liar (split.author b) = false := honest
      simp only [honest, Bool.false_or, follows, Bool.and_eq_true, List.all_eq_true,
        List.any_eq_true, List.mem_filter, beq_iff_eq, decide_eq_true_eq, and_imp] at ok
      have e : (among S).made [] = fun c => c ∈ S.made := by simp [among]
      show Follows split ((among S).made []) b
      rw [e]
      exact ok
    · simp at h
  | take v b =>
    simp only [Sim.act] at h
    split at h
    · next ok =>
      cases h
      simp only [Bool.and_eq_true, List.contains_iff_mem] at ok
      exact does v _ before (.take b ok.1 ok.2)
    · simp at h
  | drop v =>
    simp only [Sim.act] at h
    cases h
    exact does v _ before (.drop _ fun _ _ h => h)
  | decide v k =>
    simp only [Sim.act] at h
    split at h
    · simp at h
    · next hd => cases h; exact does v _ before (.skip k hd)
    · next b hd => cases h; exact does v _ before (.commit k b hd)

/-- `Sim.acts`, of those that have yet to commit anything alone. -/
def earlies : Sim four Block → List (Act four Block) → Option (Sim four Block)
  | S, [] => some S
  | S, a :: as => if early S a then (S.act split liar a).bind (earlies · as) else none

theorem among_steps (as : List (Act four Block)) : ∀ {S T : Sim four Block} {R},
    earlies S as = some T → shard.Steps R (among S) → shard.Steps R (among T) := by
  induction as with
  | nil => intro S T R h r; simp only [earlies, Option.some.injEq] at h; exact h ▸ r
  | cons a as ih =>
    intro S T R h r
    simp only [earlies] at h
    split at h
    · next e =>
      simp only [Option.bind_eq_some_iff] at h
      obtain ⟨U, h1, h2⟩ := h
      exact ih h2 (.step r (among_step e h1))
    · simp at h

/-- Member 2 too takes in all it needs. -/
def both : List (Act four Block) := acts ++
  [.take two ⟨0, 1, 0⟩, .take two ⟨1, 1, 0⟩, .take two ⟨2, 1, 0⟩, .take two ⟨3, 1, 0⟩,
    .take two ⟨0, 2, 0⟩, .take two ⟨1, 2, 0⟩, .take two ⟨2, 2, 0⟩, .decide two 1]

/-- There is a run in which two of four go on to a second epoch, with the
liar's word, while member 3 is still in the first, and a thief gets all keys of
that which were not erased. -/
theorem goes_on : ∃ S : Course (Fin 4) Block, shard.Steps shard.start S ∧
    (S.nodes 1).epoch.length = 1 ∧ (S.nodes 3).epoch = [] ∧ S.plundered [] := by
  have ran : (earlies (Sim.start first) both).isSome = true := by decide +kernel
  obtain ⟨S, h⟩ := Option.isSome_iff_exists.mp ran
  have decided : ∀ v, v = one ∨ v = two → (S.members v).decided = [.commit ⟨0, 1, 0⟩] := by
    have : (earlies (Sim.start first) both).map (fun S =>
        ((S.members one).decided, (S.members two).decided)) =
        some ([.commit ⟨0, 1, 0⟩], [.commit ⟨0, 1, 0⟩]) := by decide +kernel
    simp only [h, Option.map_some, Option.some.injEq, Prod.mk.injEq] at this
    rintro v (rfl | rfl)
    · exact this.1
    · exact this.2
  -- Every member hears that nobody went on.
  let some' : Fin 4 → Course (Fin 4) Block → Course (Fin 4) Block := fun v R =>
    R.set v { R.nodes v with checked := True }
  have all : ∀ R : Course (Fin 4) Block, (∀ v, (R.nodes v).epoch = []) → ∀ v,
      shard.Step R (some' v R) := fun R h v => .check v (by
    rw [h v]
    exact ⟨fun _ => true, by decide, fun w _ => .inr (h w)⟩)
  have told : shard.Steps shard.start (among (Sim.start first)) := by
    have e : among (Sim.start first) =
        some' 3 (some' 2 (some' 1 (some' 0 shard.start))) := by
      simp only [among, some', Course.set, Shard.start, Course.mk.injEq, and_true]
      refine ⟨?_, ?_⟩
      · funext e b
        apply propext
        by_cases h : e = []
        · simp only [h, Sim.start, true_and]
          simp only [ne_eq, not_true_eq_false, false_and, or_false, shard]
          exact List.mem_map.trans
            ⟨fun ⟨v, _, e⟩ => ⟨v, e.symm⟩, fun ⟨v, e⟩ => ⟨v, List.mem_finRange v, e.symm⟩⟩
        · simp only [h, false_and, ne_eq, not_false_eq_true, true_and, false_or]
          exact Iff.rfl
      · funext v
        revert v
        simp only [Fin.forall_fin_succ]
        simp [Shard.newborn, Sim.start, shard]
    rw [e]
    refine .step (.step (.step (.step (.refl _) (all _ ?_ 0)) (all _ ?_ 1)) (all _ ?_ 2))
      (all _ ?_ 3) <;>
    · intro v
      simp only [some', Course.set, Shard.start, Shard.newborn]
      repeat' split
      all_goals rfl
  have came := among_steps both h told
  have sane := came.sane Shard.start_sane
  let l := (S.members one).toLedger
  have same : (S.members two).toLedger = l :=
    (sane.held two).same (sane.held one)
      ((decided two (.inr rfl)).trans (decided one (.inl rfl)).symm)
  have over : shard.ended [] l.subdags = true := by
    have := (sane.held one).subdags
    rw [show ((among S).nodes one).member.decided = _ from decided one (.inl rfl)] at this
    show (!(S.members one).subdags.isEmpty) = true
    rw [show (S.members one).subdags = _ from this]
    rfl
  -- Members 1 and 2 say how the epoch ended, and go on with the liar's word.
  obtain ⟨R, said, one', two', first'⟩ : ∃ R, shard.Steps shard.start R ∧ R.said [] one l ∧
      R.said [] two l ∧ ∀ v, (R.nodes v).epoch = [] :=
    ⟨_, .step (.step came (.speak one)) (.speak two), .inr (.inl ⟨rfl, rfl, rfl⟩),
      .inl ⟨rfl, rfl, same.symm⟩, fun _ => rfl⟩
  have vouched : ∀ R' : Course (Fin 4) Block, R'.said = R.said → shard.Vouched R' [] l := by
    intro R' e
    refine ⟨fun v : Fin 4 => v != 3, by decide, fun (v : Fin 4) hv => ?_⟩
    have : ∀ v : Fin 4, (v != 3) = true → v = 0 ∨ v = one ∨ v = two := by decide
    rw [e]
    rcases this v hv with rfl | rfl | rfl
    · exact .inl (.inl rfl)
    · exact .inr one'
    · exact .inr two'
  have enter : ∀ (R' : Course (Fin 4) Block) (v : Fin 4), (R'.nodes v).epoch = [] →
      R'.said = R.said → shard.Step R' (R'.set v (shard.newborn [l.subdags])) := by
    intro R' v e f
    have := Shard.Step.enter (H := shard) (S := R') v l (e ▸ vouched R' f) (e ▸ over)
    rwa [e] at this
  let R₁ := R.set one (shard.newborn [l.subdags])
  let R₂ := R₁.set two (shard.newborn [l.subdags])
  let R₃ := R₂.set 3 { R₂.nodes 3 with checked := False }
  let R₄ := R₃.set 0 { R₃.nodes 0 with checked := False }
  have gone : ∀ v : Fin 4, (v == one || v == two) = true → (R₄.nodes v).epoch = [l.subdags] ∧
      liar v = false := by
    intro v hv
    have : ∀ v : Fin 4, (v == one || v == two) = true → v = one ∨ v = two := by decide
    rcases this v hv with rfl | rfl <;> exact ⟨rfl, rfl⟩
  have lapsed : ∀ v : Fin 4, (R₄.nodes v).epoch = [] → ¬ (R₄.nodes v).checked := by
    intro v _
    have : ∀ v : Fin 4, v = 0 ∨ v = one ∨ v = two ∨ v = 3 := by decide
    rcases this v with rfl | rfl | rfl | rfl <;> exact id
  refine ⟨_, .step (.step (.step (.step (.step said (enter R one (first' _) rfl))
    (enter R₁ two (first' _) rfl)) (.lapse 3)) (.lapse 0))
    (.plunder (S := R₄) [] (fun v : Fin 4 => v == one || v == two) ?_ (by decide) lapsed),
    rfl, first' 3, .inl rfl⟩
  intro v hv
  obtain ⟨e, h⟩ := gone v hv
  have e : (R₄.nodes (shard.seat [] v)).epoch = [l.subdags] := e
  exact ⟨h, rfl, by rw [e]; exact List.nil_prefix, by rw [e]; simp⟩

end Dag.Examples
