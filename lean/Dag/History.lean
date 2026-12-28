import Dag.Count

/-! # What an anchor reaches -/

namespace Dag
variable {K : Committee} {B : Type} [DecidableEq B] {C : Content K B}

/-- What `wellFormed` says, piece by piece. -/
structure Formed (C : Content K B) (b : B) : Prop where
  round : 1 ≤ C.round b
  earlier : ∀ q ∈ C.refs b, C.round q < C.round b
  once : ∀ q ∈ C.refs b, ∀ q' ∈ C.refs b,
    C.author q = C.author q' → C.round q = C.round q' → q = q'
  sweep : leads C b = true → C.round b ≠ 1 →
    K.quorum ≤ tally C (C.refs b) fun q => C.round q + 1 == C.round b

theorem formed {b : B} (h : wellFormed C b = true) : Formed C b := by
  simp only [wellFormed, Bool.and_eq_true, Bool.or_eq_true, List.all_eq_true, decide_eq_true_eq,
    Bool.not_eq_true', beq_iff_eq] at h
  obtain ⟨⟨⟨⟨⟨⟨⟨h1, h2⟩, h3⟩, _⟩, _⟩, _⟩, h7⟩, _⟩ := h
  refine ⟨h1, h2, ?_, ?_⟩
  · intro q hq q' hq' ha hr
    rcases h3 q hq q' hq' with h | h
    · simp [ha, hr] at h
    · exact h
  · intro hl hr
    rcases h7 with (h | h) | h
    · simp [hl] at h
    · exact absurd h hr
    · exact h

/-- A block a member may hold: one it took in, or one of round 0. -/
def Sound (C : Content K B) (b : B) : Prop :=
  Formed C b ∨ (C.round b = 0 ∧ C.refs b = [])

omit [DecidableEq B] in
theorem Sound.earlier {b q : B} (h : Sound C b) (hq : q ∈ C.refs b) : C.round q < C.round b := by
  rcases h with h | ⟨_, h⟩
  · exact h.earlier q hq
  · simp [h] at hq

omit [DecidableEq B] in
theorem Sound.once {b q q' : B} (h : Sound C b) (hq : q ∈ C.refs b) (hq' : q' ∈ C.refs b)
    (ha : C.author q = C.author q') (hr : C.round q = C.round q') : q = q' := by
  rcases h with h | ⟨_, h⟩
  · exact h.once q hq q' hq' ha hr
  · simp [h] at hq

/-- `x` is `a`, or a block of `D` that one reached refers to. -/
inductive Reach (C : Content K B) (D : List B) (a : B) : B → Prop
  | self : Reach C D a a
  | ref {y x : B} : Reach C D a y → x ∈ C.refs y → x ∈ D → Reach C D a x

omit [DecidableEq B] in
theorem Reach.mem {D : List B} {a x : B} (ha : a ∈ D) (h : Reach C D a x) : x ∈ D := by
  cases h with
  | self => exact ha
  | ref _ _ hx => exact hx

theorem reach_of_grown {D : List B} {a : B} (k : Nat) :
    ∀ x, x ∈ grown C D a k → Reach C D a x := by
  induction k with
  | zero => intro x hx; simp [grown] at hx; subst hx; exact .self
  | succ k ih =>
    intro x hx
    simp only [grown, grow, List.mem_filter, Bool.or_eq_true, List.contains_iff_mem,
      List.any_eq_true] at hx
    obtain ⟨hD, h | ⟨y, hy, hxy⟩⟩ := hx
    · exact ih x h
    · exact .ref (ih y hy) hxy hD

theorem grown_of_reach {D : List B} {a : B} (ha : a ∈ D) (sound : ∀ x ∈ D, Sound C x) {x : B}
    (h : Reach C D a x) : ∀ k, C.round a ≤ k + C.round x → x ∈ grown C D a k := by
  induction h with
  | self =>
    intro k _
    induction k with
    | zero => simp [grown]
    | succ k ih => simp [grown, grow, ha, ih]
  | @ref y x hy hxy hx ih =>
    intro k hk
    have lt := (sound y (hy.mem ha)).earlier hxy
    cases k with
    | zero => 
      have := ih 0 (by omega)
      simp [grown] at this
      subst this
      omega
    | succ k =>
      simp only [grown, grow, List.mem_filter, Bool.or_eq_true, List.contains_iff_mem,
        List.any_eq_true]
      exact ⟨hx, .inr ⟨y, ih k (by omega), hxy⟩⟩

theorem mem_history {D : List B} {a x : B} (ha : a ∈ D) (sound : ∀ x ∈ D, Sound C x) :
    x ∈ history C D a ↔ Reach C D a x :=
  ⟨reach_of_grown _ x, fun h => grown_of_reach ha sound h _ (by omega)⟩

end Dag
