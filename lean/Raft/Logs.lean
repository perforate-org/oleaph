import Raft.Protocol

/-! # Logs that agree, and majorities that meet -/

namespace Raft
variable {V C : Type}

/-! ## Endings -/

theorem Mark.le_def {a b : Mark} :
    a ≤ b ↔ a.term < b.term ∨ (a.term = b.term ∧ a.index ≤ b.index) := Iff.rfl

theorem Mark.trans {a b c : Mark} (h : a ≤ b) (h' : b ≤ c) : a ≤ c := by
  simp only [Mark.le_def] at *; omega

theorem Mark.le_max_left (a b : Mark) : a ≤ a.max b := by
  unfold Mark.max; split
  · assumption
  · simp [Mark.le_def]

theorem Mark.le_max_right (a b : Mark) : b ≤ a.max b := by
  unfold Mark.max; split
  · simp [Mark.le_def]
  · next h => simp only [Mark.le_def] at *; omega

theorem Mark.max_term {a b : Mark} {t : Nat} (h : a.term ≤ t) (h' : b.term ≤ t) :
    (a.max b).term ≤ t := by
  unfold Mark.max; split <;> assumption

@[simp] theorem lastTerm_nil : lastTerm ([] : Log V C) = 0 := rfl
@[simp] theorem lastTerm_concat (p : Log V C) (e : Entry V C) : lastTerm (p ++ [e]) = e.term := by
  simp [lastTerm]
@[simp] theorem ending_term (l : Log V C) : (ending l).term = lastTerm l := rfl
@[simp] theorem ending_index (l : Log V C) : (ending l).index = l.length := rfl

theorem concat_of_ne {α : Type} {l : List α} (h : l ≠ []) : ∃ p e, l = p ++ [e] :=
  ⟨l.dropLast, l.getLast h, (List.dropLast_concat_getLast h).symm⟩

theorem take_succ_prefix {α : Type} {l : List α} {p : List α} {e : α} (h : p ++ [e] <+: l) :
    l.take (p.length + 1) = p ++ [e] := by
  have := List.prefix_iff_eq_take.1 h
  simpa using this.symm

/-- Two prefixes of one list, the first no longer. -/
theorem prefix_of_le {α : Type} {a b l : List α} (ha : a <+: l) (hb : b <+: l)
    (h : a.length ≤ b.length) : a <+: b := List.prefix_of_prefix_length_le ha hb h

theorem prefix_eq {α : Type} {a b l : List α} (ha : a <+: l) (hb : b <+: l)
    (h : a.length = b.length) : a = b :=
  (prefix_of_le ha hb (Nat.le_of_eq h)).eq_of_length h

/-! ## Logs that fit the leaders' -/

/-- Up to each of its entries, `l` is what the leader of that entry's term
had. -/
def Fits (led : Nat → Log V C) (l : Log V C) : Prop :=
  ∀ p e, p ++ [e] <+: l → p ++ [e] <+: led e.term

theorem Fits.nil {led : Nat → Log V C} : Fits led [] := by
  intro p e h; simp at h

theorem Fits.of_prefix {led : Nat → Log V C} {l l' : Log V C} (h : Fits led l) (hp : l' <+: l) :
    Fits led l' := fun p e he => h p e (he.trans hp)

theorem Fits.last {led : Nat → Log V C} {l : Log V C} (h : Fits led l) (hn : l ≠ []) :
    l <+: led (lastTerm l) := by
  obtain ⟨p, e, rfl⟩ := concat_of_ne hn
  simpa using h p e (List.prefix_refl _)

theorem Fits.concat {led : Nat → Log V C} {l : Log V C} {e : Entry V C} (h : Fits led l)
    (he : l ++ [e] <+: led e.term) : Fits led (l ++ [e]) := by
  intro p x hp
  rcases List.prefix_concat_iff.1 hp with hp | hp
  · obtain ⟨rfl, hx⟩ := List.append_inj' hp rfl
    simp at hx; subst hx; exact he
  · exact h p x hp

theorem Fits.mono {led led' : Nat → Log V C} {l : Log V C} (h : Fits led l)
    (hl : ∀ t, led t <+: led' t) : Fits led' l := fun p e he => (h p e he).trans (hl _)

/-- Two logs whose entries at one place are of one term agree up to there. -/
theorem Fits.agree {led : Nat → Log V C} {l l' p q : Log V C} {x y : Entry V C}
    (h : Fits led l) (h' : Fits led l') (hp : p ++ [x] <+: l) (hq : q ++ [y] <+: l')
    (len : p.length = q.length) (term : x.term = y.term) : p ++ [x] = q ++ [y] :=
  prefix_eq (h p x hp) (term ▸ h' q y hq) (by simp [len])

/-- No leader has entries of a later term than its own. -/
def Capped (led : Nat → Log V C) : Prop := ∀ t, ∀ e ∈ led t, e.term ≤ t

theorem Fits.le_last {led : Nat → Log V C} {l : Log V C} (h : Fits led l) (hc : Capped led)
    {e : Entry V C} (he : e ∈ l) : e.term ≤ lastTerm l :=
  hc _ _ ((h.last (List.ne_nil_of_mem he)).subset he)

theorem lastTerm_mem {l : Log V C} (h : l ≠ []) : ∃ e ∈ l, e.term = lastTerm l := by
  obtain ⟨p, e, rfl⟩ := concat_of_ne h
  exact ⟨e, by simp, by simp⟩

theorem Fits.lastTerm_mono {led : Nat → Log V C} {l l' : Log V C} (h : Fits led l) (hc : Capped led)
    (hp : l' <+: l) : lastTerm l' ≤ lastTerm l := by
  rcases Classical.em (l' = []) with rfl | hn
  · simp
  · obtain ⟨e, he, ht⟩ := lastTerm_mem hn
    exact ht ▸ h.le_last hc (hp.subset he)

theorem Fits.ending_mono {led : Nat → Log V C} {l l' : Log V C} (h : Fits led l) (hc : Capped led)
    (hp : l' <+: l) : ending l' ≤ ending l := by
  have := h.lastTerm_mono hc hp
  have := hp.length_le
  simp only [Mark.le_def, ending_term, ending_index]; omega

/-! ## What an append makes of a log -/

section
variable [DecidableEq V] [DecidableEq C]

theorem weave_eq {led : Nat → Log V C} : ∀ {b a p : Log V C}, Fits led (p ++ a) → Fits led (p ++ b) →
    weave a b = if b <+: a then a else b
  | [], a, _, _, _ => by cases a <;> simp [weave]
  | e :: b, [], _, _, _ => by simp [weave]
  | e :: b, x :: a, p, ha, hb => by
    unfold weave
    split
    · next h =>
      have hx : p ++ [x] <+: p ++ x :: a := ⟨a, by simp⟩
      have he : p ++ [e] <+: p ++ e :: b := ⟨b, by simp⟩
      have hh := Fits.agree ha hb hx he rfl h
      have : x = e := by simpa using hh
      subst this
      have ha' : Fits led ((p ++ [x]) ++ a) := by simpa using ha
      have hb' : Fits led ((p ++ [x]) ++ b) := by simpa using hb
      rw [weave_eq ha' hb']
      simp only [List.cons_prefix_cons, true_and]
      split <;> rfl
    · next h =>
      rw [ite_eq_right]
      intro hp
      simp only [List.cons_prefix_cons] at hp
      exact h (by rw [hp.1])

/-- A log that takes a leader's log up to `last` holds that, and keeps its own
if it held as much before. -/
theorem graft_eq {led : Nat → Log V C} {l L : Log V C} {prev last : Nat} (hl : Fits led l)
    (hL : Fits led L) (hp : prev ≤ l.length) (hb : prev ≤ last) (hlast : last ≤ L.length)
    (ht : lastTerm (L.take prev) = lastTerm (l.take prev)) :
    graft l prev ((L.take last).drop prev) =
      if L.take last <+: l then l else L.take last := by
  have same : l.take prev = L.take prev := by
    rcases Nat.eq_zero_or_pos prev with rfl | h0
    · simp
    · have h1 := (hl.of_prefix (List.take_prefix prev l)).last (by
        intro h; have := congrArg List.length h; simp only [List.length_take, List.length_nil] at this; omega)
      have h2 := (hL.of_prefix (List.take_prefix prev L)).last (by
        intro h; have := congrArg List.length h; simp only [List.length_take, List.length_nil] at this; omega)
      rw [ht] at h2
      exact prefix_eq h1 h2 (by simp; omega)
  have dl : l.take prev ++ l.drop prev = l := List.take_append_drop _ _
  have dL : l.take prev ++ (L.take last).drop prev = L.take last := by
    rw [same]
    have : L.take prev = (L.take last).take prev := by
      rw [List.take_take]; congr 1; omega
    rw [this]; exact List.take_append_drop _ _
  unfold graft
  rw [weave_eq (led := led) (p := l.take prev) (by rw [dl]; exact hl)
    (by rw [dL]; exact hL.of_prefix (List.take_prefix _ _))]
  have : (L.take last).drop prev <+: l.drop prev ↔ L.take last <+: l := by
    rw [← List.prefix_append_right_inj (l.take prev), dl, dL]
  by_cases h : L.take last <+: l
  · rw [ite_eq_left h, ite_eq_left (this.2 h), dl]
  · rw [ite_eq_right h, ite_eq_right (fun h' => h (this.1 h')), dL]
end

/-! ## Members -/

@[simp] theorem members_nil : members ([] : Log V C) = ⟨[], [], []⟩ := rfl
theorem members_concat (l : Log V C) (e : Entry V C) :
    members (l ++ [e]) = (members l).after e := by simp [members]

theorem members_append_calm (l : Log V C) : ∀ {q : Log V C}, (∀ e ∈ q, e.isChange = false) →
    members (l ++ q) = members l := by
  intro q
  induction q generalizing l with
  | nil => simp
  | cons e q ih =>
    intro h
    have he := h e (by simp)
    rw [show l ++ e :: q = (l ++ [e]) ++ q by simp, ih _ fun x hx => h x (by simp [hx]),
      members_concat]
    unfold Entry.isChange at he
    unfold Members.after
    split at he <;> simp_all

/-! ## Majorities that meet -/

private theorem countP_meet {α : Type} (a b : α → Bool) (l : List α)
    (none : ∀ x ∈ l, a x = true → b x = true → False) :
    l.countP a + l.countP b ≤ l.length := by
  induction l with
  | nil => simp
  | cons x l ih =>
    have := ih fun y hy => none y (List.mem_cons_of_mem _ hy)
    have hx := none x List.mem_cons_self
    simp only [List.countP_cons, List.length_cons]
    cases ha : a x <;> cases hb : b x <;> simp [ha, hb] at hx ⊢ <;> omega

/-- A majority and a set that blocks every majority share one. -/
theorem meet {g : List V} {a b : V → Bool} (ha : Majority g a) (hb : Blocks g b) :
    ∃ v ∈ g, a v = true ∧ b v = true := by
  apply Classical.byContradiction
  intro no
  have := countP_meet a b g fun x hx h1 h2 => no ⟨x, hx, h1, h2⟩
  unfold Majority at ha; unfold Blocks at hb; omega

theorem Majority.blocks {g : List V} {h : V → Bool} (m : Majority g h) : Blocks g h := by
  unfold Majority at m; unfold Blocks; omega

theorem Blocks.some {g : List V} {h : V → Bool} (b : Blocks g h) (hg : g ≠ []) :
    ∃ v ∈ g, h v = true := by
  unfold Blocks at b
  have : 0 < g.length := List.length_pos_iff.2 hg
  exact List.countP_pos_iff.1 (by omega)

end Raft
