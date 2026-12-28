import Dag.Live

/-! # The leaders that take turns -/

namespace Dag
variable {K : Committee} {faulty : Fin K.n → Bool}

/-- Of more seats than there are liars, one is honest. -/
theorem honest_seat (few : count faulty ≤ K.f) {seats : List (Fin K.n)} (once : seats.Nodup)
    (many : K.f < seats.length) :
    ∃ (s : Nat) (v : Fin K.n), seats[s]? = some v ∧ faulty v = false := by
  apply Classical.byContradiction
  intro no
  have : ∀ (l : List (Fin K.n)) (q : Fin K.n → Bool), l.Nodup → (∀ v ∈ l, q v = true) →
      l.length ≤ count q := by
    intro l
    induction l with
    | nil => intro _ _ _; exact Nat.zero_le _
    | cons v l ih =>
      intro q once all
      have once := List.nodup_cons.mp once
      have := ih (fun w => q w && w != v) once.2 fun w hw => by
        have : w ≠ v := fun e => once.1 (e ▸ hw)
        simp [all w (List.mem_cons_of_mem _ hw), this]
      have := count_except (all v List.mem_cons_self)
      simp only [List.length_cons]
      omega
  have := this seats faulty once fun v hv => by
    cases h : faulty v
    · obtain ⟨s, hs, e⟩ := List.getElem_of_mem hv
      exact absurd ⟨s, v, by rw [List.getElem?_eq_getElem hs, e], h⟩ no
    · rfl
  omega

/-- Leaders in turn are honest for three rounds on end again and again, however
many of the committee lead, if more than `f`. -/
theorem InTurn.honest {seats : List (Fin K.n)} (turns : InTurn K seats) (once : seats.Nodup)
    (few : count faulty ≤ K.f) (many : K.f < seats.length) : Honest3 K faulty := by
  obtain ⟨s, v, hs, hv⟩ := honest_seat few once many
  have hs' := (List.getElem?_eq_some_iff.mp hs).1
  intro r
  refine ⟨3 * (s + seats.length * r), ?_, fun i hi => ?_⟩
  · have : r ≤ seats.length * r := Nat.le_mul_of_pos_left _ (by omega)
    omega
  · have := turns (1 + (3 * (s + seats.length * r) + i)) 0 (by omega)
    rw [show (1 + (3 * (s + seats.length * r) + i) - 1) / 3 + 0 = s + seats.length * r by omega,
      Nat.add_mul_mod_self_left, Nat.mod_eq_of_lt hs', hs] at this
    rw [← Option.some.inj this]
    exact hv

end Dag
