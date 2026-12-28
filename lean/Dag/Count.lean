import Dag.Protocol

/-! # Counting members: quorums that meet -/

namespace Dag

private theorem countP_meet {α : Type} (a b c : α → Bool) (l : List α)
    (none : ∀ x ∈ l, a x = true → b x = true → c x = true) :
    l.countP a + l.countP b ≤ l.length + l.countP c := by
  induction l with
  | nil => simp
  | cons x l ih =>
    have := ih fun y hy => none y (List.mem_cons_of_mem _ hy)
    have hx := none x List.mem_cons_self
    simp only [List.countP_cons, List.length_cons]
    cases ha : a x <;> cases hb : b x <;> cases hc : c x <;> simp [ha, hb, hc] at hx ⊢ <;> omega

/-- Two sets of members of more than `n + f` in all share one that is not
among the `f` of `c`. -/
theorem meet {n : Nat} {a b c : Fin n → Bool} (h : n + count c < count a + count b) :
    ∃ v, a v = true ∧ b v = true ∧ c v = false := by
  apply Classical.byContradiction
  intro no
  have := countP_meet a b c (List.finRange n) fun v _ ha hb => by
    cases hc : c v
    · exact absurd ⟨v, ha, hb, hc⟩ no
    · rfl
  simp only [List.length_finRange] at this
  simp only [count] at h
  omega

theorem count_mono {n : Nat} {a b : Fin n → Bool} (h : ∀ v, a v = true → b v = true) :
    count a ≤ count b :=
  List.countP_mono_left fun v _ => h v

/-- Members of `a` that are all in `c`, or not in `b`. -/
theorem count_outside {n : Nat} {a b c : Fin n → Bool}
    (h : ∀ v, a v = true → b v = true → c v = true) : count a + count b ≤ n + count c := by
  simpa [count] using countP_meet a b c (List.finRange n) fun v _ => h v

/-- One member of `c` fewer. -/
theorem count_except {n : Nat} {c : Fin n → Bool} {l : Fin n} (h : c l = true) :
    count (fun v => c v && v != l) + 1 ≤ count c := by
  have key : ∀ xs : List (Fin n), l ∈ xs →
      xs.countP (fun v => c v && v != l) + 1 ≤ xs.countP c := by
    intro xs
    induction xs with
    | nil => simp
    | cons x xs ih =>
      intro hl
      have mono : xs.countP (fun v => c v && v != l) ≤ xs.countP c :=
        List.countP_mono_left fun v _ hv => by simp_all
      simp only [List.countP_cons]
      by_cases hx : x = l
      · subst hx; simp [h]; omega
      · have := ih (by simpa [Ne.symm hx] using hl)
        cases hc : c x <;> simp [hx] <;> omega
  exact key _ (List.mem_finRange l)

theorem exists_of_count_pos {n : Nat} {a : Fin n → Bool} (h : 0 < count a) : ∃ v, a v = true := by
  obtain ⟨v, _, hv⟩ := List.countP_pos_iff.mp h
  exact ⟨v, hv⟩

variable {K : Committee} {B : Type} [DecidableEq B] {C : Content K B}

omit [DecidableEq B] in
theorem by'_iff {D : List B} {q : B → Bool} {v : Fin K.n} :
    by' C D q v = true ↔ ∃ x ∈ D, C.author x = v ∧ q x = true := by
  simp [by']

namespace Committee

theorem quorum_pos (K : Committee) : 0 < K.quorum := by
  have := K.third; simp only [quorum]; omega

/-- Two quorums share an honest member. -/
theorem quorums (K : Committee) : K.n + K.f < K.quorum + K.quorum := by
  have := K.third; simp only [quorum]; omega

/-- So do a quorum and the votes of the fast path. -/
theorem fast_and_quorum (K : Committee) : K.n + K.f < K.fastQuorum + K.quorum := by
  have := K.third; have := K.spare; simp only [quorum, fastQuorum]; omega

theorem fasts (K : Committee) : K.n + K.f < K.fastQuorum + K.fastQuorum := by
  have := K.third; have := K.spare; simp only [fastQuorum]; omega

end Committee
end Dag
