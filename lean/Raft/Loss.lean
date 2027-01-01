import Raft.Moves

/-! # Steps by which a replica loses what it held, and is whole again -/

set_option linter.unusedSectionVars false

namespace Raft
variable {V C : Type} [DecidableEq V] {initial : List V} {s : State V C} {v : V}
  {r r' : Replica V C}

theorem Recall.following_ne : ∀ x : Recall, x.following ≠ .founding := by
  intro x; cases x <;> simp [Recall.following]

section
variable [DecidableEq C]

/-- What a log is once it takes an append of the leader of its term. -/
theorem graft_sent (w : World initial s) (l : Shape s v r) {m : Append V C} (sent : Sent s m)
    (term : m.term = r.term) (prev : m.prev ≤ r.log.length)
    (prevTerm : m.prevTerm = lastTerm (r.log.take m.prev)) :
    graft r.log m.prev m.entries =
      if (s.led r.term).take (m.prev + m.entries.length) <+: r.log then r.log
      else (s.led r.term).take (m.prev + m.entries.length) := by
  have h1 := sent.entries
  have h2 := sent.prevTerm
  have h3 := sent.long
  rw [term] at h1 h2 h3
  rw [← graft_eq l.log (w.fits _) prev (Nat.le_add_right _ _) h3 (by rw [← h2, prevTerm]), ← h1]

/-- The last entry that a log holds once it took `m`. -/
theorem Sent.last {m : Append V C} (sent : Sent s m) :
    m.last = lastTerm ((s.led m.term).take (m.prev + m.entries.length)) := by
  have h1 := sent.entries
  have h2 := sent.long
  unfold Append.last
  split
  · next h => rw [sent.prevTerm, h]; simp
  · next h =>
    have h3 : (s.led m.term).take (m.prev + m.entries.length) =
        (s.led m.term).take m.prev ++ m.entries := by
      have h4 := (List.take_append_drop m.prev
        ((s.led m.term).take (m.prev + m.entries.length))).symm
      rw [← h1, List.take_take, Nat.min_eq_left (Nat.le_add_right _ _)] at h4
      exact h4
    obtain ⟨p, x, hx⟩ := concat_of_ne h
    rw [h3, hx, ← List.append_assoc, lastTerm_concat, lastTerm_concat]

/-- An append of the leader of its term leaves a log as up to date as it was. -/
theorem graft_grows (w : World initial s) (l : Shape s v r) {m : Append V C} (sent : Sent s m)
    (term : m.term = r.term) (prev : m.prev ≤ r.log.length)
    (prevTerm : m.prevTerm = lastTerm (r.log.take m.prev))
    (later : m.last = m.term ∨ r.log <+: graft r.log m.prev m.entries) :
    ∀ m', m' ≤ ending r.log → m' ≤ ending (graft r.log m.prev m.entries) := by
  intro m' hm'
  rcases later with later | later
  case inr =>
    have fit : Fits s.led (graft r.log m.prev m.entries) := by
      rw [graft_sent w l sent term prev prevTerm]
      split
      · exact l.log
      · exact (w.fits _).of_prefix (List.take_prefix _ _)
    have h1 := fit.lastTerm_mono w.capped later
    have h2 := later.length_le
    simp only [Mark.le_def, ending_term, ending_index] at *
    omega
  have own : s.Own m.term (m.prev + m.entries.length) :=
    ⟨w.led_pos sent.led, sent.long, sent.last ▸ later⟩
  rw [term] at own
  have hn := own.pos
  rw [graft_sent w l sent term prev prevTerm]
  generalize m.prev + m.entries.length = n at *
  split
  · exact hm'
  · next hno =>
    have h1 := l.logTerm
    have h0 := own.2.1
    have h9 := own.2.2
    simp only [Mark.le_def, ending_term, ending_index, h9] at *
    rcases Nat.lt_or_ge (lastTerm r.log) r.term with h2 | h2
    · omega
    · have h3 : lastTerm r.log = r.term := by omega
      have h4 : r.log.length < n := by
        rcases Nat.lt_or_ge r.log.length n with h4 | h4
        · exact h4
        · have hne : r.log ≠ [] := by rintro h5; rw [h5] at h4; simp at h4; omega
          have h5 := l.log.last hne
          rw [h3] at h5
          exact (hno (prefix_of_le (List.take_prefix _ _) h5 (by simp; omega))).elim
      simp only [List.length_take]; omega

theorem Inv.take (h : Inv initial s) (v : V) {m : Append V C} (sent : m ∈ s.apps) (to : m.to = v)
    (term : m.term = (s.rep v).term) (prev : m.prev ≤ (s.rep v).log.length)
    (prevTerm : m.prevTerm = lastTerm ((s.rep v).log.take m.prev))
    (keeps : (graft (s.rep v).log m.prev m.entries).take (s.rep v).commit
      = (s.rep v).log.take (s.rep v).commit)
    (later : m.last = m.term ∨ (s.rep v).log <+: graft (s.rep v).log m.prev m.entries) :
    Inv initial (s.put v ((s.rep v).takes m)) := by
  have l := h.each v
  have M := h.sent m sent
  have hg := graft_sent h.toWorld l.toShape M term prev prevTerm
  -- From here on, `n` is how far the append goes, and `g` the log it makes.
  have own := M.own
  have named := l.name m sent to
  have hacks := M.acks
  have hcom := M.commit
  have hled := M.led
  have hset := M.settled
  have hshort := M.short
  rw [term] at own named hacks hcom hled hset
  have hR : (s.rep v).takes m = { s.rep v with
    log := graft (s.rep v).log m.prev m.entries
    role := if (s.rep v).role = .leader then .leader else .follower
    memory := (s.rep v).memory.following
    inc := (s.rep v).renamed m.name
    healing := (s.rep v).heals m (graft (s.rep v).log m.prev m.entries)
    verified := max (s.rep v).verified (m.prev + m.entries.length)
    commit := max (s.rep v).commit (min m.commit (m.prev + m.entries.length)) } := rfl
  rw [hR]
  have hn0 := M.pos
  have hLlen := M.long
  rw [term] at hLlen
  have hLlast : lastTerm ((s.led (s.rep v).term).take (m.prev + m.entries.length))
      ≤ (s.rep v).term := by
    obtain ⟨e, he, ht⟩ := lastTerm_mem (l := (s.led (s.rep v).term).take
      (m.prev + m.entries.length)) (by
        intro h0
        have := congrArg List.length h0
        rw [List.length_take, List.length_nil] at this; omega)
    exact ht ▸ h.capped _ _ (List.mem_of_mem_take he)
  generalize hgn : graft (s.rep v).log m.prev m.entries = g at *
  generalize hn : m.prev + m.entries.length = n at *
  have pre : (s.led (s.rep v).term).take n <+: g := by
    rw [hg]; split
    · assumption
    · exact List.prefix_refl _
  have hgt : g.take n = (s.led (s.rep v).term).take n := by
    have h1 := List.prefix_iff_eq_take.1 pre
    rw [List.length_take, Nat.min_eq_left hLlen] at h1; exact h1.symm
  have fit : Fits s.led g := by
    rw [hg]; split
    · exact l.log
    · exact (h.fits _).of_prefix (List.take_prefix _ _)
  have gne : g ≠ [] := by
    rintro rfl; have h1 := pre.length_le
    rw [List.length_take, Nat.min_eq_left hLlen] at h1; simp at h1; omega
  have gterm : lastTerm g ≤ (s.rep v).term := by
    rw [hg]; split
    · exact l.logTerm
    · omega
  have gfirst : s.led 0 <+: g := by
    have h1 : s.led (s.rep v).term ≠ [] := by rintro h1; rw [h1] at hLlen; simp at hLlen; omega
    refine (prefix_of_le (h.firsts _ h1) (List.take_prefix n _) ?_).trans pre
    rw [h.zero, List.length_take, Nat.min_eq_left hLlen]; exact hn0
  have glen : n ≤ g.length := by
    have h1 := pre.length_le
    rw [List.length_take, Nat.min_eq_left hLlen] at h1; exact h1
  have gcommit : (s.rep v).commit ≤ g.length := by
    have h1 := congrArg List.length keeps
    have h2 := l.commitLe
    simp only [List.length_take] at h1; omega
  have grown : ∀ m', m' ≤ ending (s.rep v).log → m' ≤ ending g := by
    rw [← hgn] at later ⊢; exact graft_grows h.toWorld l.toShape M term prev prevTerm later
  have fresh : (s.rep v).renamed m.name = (s.rep v).inc ∨ (s.rep v).vetted = true ∨
      (s.rep v).inc + 2 ≤ (s.rep v).renamed m.name := by
    unfold Replica.renamed
    split
    · exact .inl rfl
    · split
      · exact .inl rfl
      · split
        · right; right; omega
        · next h1 =>
          refine .inr (.inl (l.sound ?_))
          cases h2 : (s.rep v).memory <;> simp [h2] at h1 ⊢
  have incLe : (s.rep v).inc ≤ (s.rep v).renamed m.name := by
    unfold Replica.renamed
    split
    · exact Nat.le_refl _
    · split
      · exact Nat.le_refl _
      · split <;> omega
  refine h.calm v (l.move h.toWorld ?_ rfl rfl rfl incLe fresh (Nat.le_refl _)
    (fun _ => .inl rfl) ?_ ?_ (fun h => (Recall.following_ne _ h).elim) ?_
    (fun h => (Recall.following_ne _ h).elim) (fun h => (Recall.following_ne _ h).elim) ?_ ?_)
    ?_ (fun h => (Recall.following_ne _ h).elim) (fun _ _ h5 _ => by simp [h5] at sent)
  · refine { l.toShape with
      log := fit, logTerm := gterm, logFirst := fun _ => gfirst, lead := ?_, stood := ?_
      verified := ?_, commitLe := ?_, commit := ?_, settled := ?_ }
    · intro hr
      have hr : (s.rep v).role = .leader := by
        apply Classical.byContradiction; intro h1; simp [h1] at hr
      obtain ⟨h1, h2⟩ := l.lead hr
      refine ⟨?_, h2⟩
      rw [hg, ite_eq_left (by rw [h1]; exact List.take_prefix _ _)]; exact h1
    · intro hr; simp only at hr; split at hr <;> simp at hr
    · intro _
      refine ⟨hled, gne, ?_⟩
      simp only
      rcases Nat.le_total (s.rep v).verified n with h1 | h1
      · rw [Nat.max_eq_right h1, hgt]; exact List.take_prefix _ _
      · rw [Nat.max_eq_left h1, hg]
        split
        · exact (l.verified (by omega)).2.2
        · exact (List.take_prefix _ _).trans (List.take_prefix _ _)
    · simp only; omega
    · intro h3
      simp only at h3 ⊢
      rcases Nat.le_total (s.rep v).commit (min m.commit n) with h1 | h1
      · rw [Nat.max_eq_right h1] at h3 ⊢
        rcases Nat.eq_zero_or_pos m.commit with h2 | h2
        · rw [h2] at h3; simp at h3
        · refine (hcom h2).of_prefix ?_
          have : g.take (min m.commit n) = (s.led (s.rep v).term).take (min m.commit n) := by
            have h4 := congrArg (List.take (min m.commit n)) hgt
            rw [List.take_take, List.take_take, Nat.min_eq_left (Nat.min_le_right _ _)] at h4
            exact h4
          rw [this]
          exact prefix_of_le (List.take_prefix _ _) (List.take_prefix _ _) (by simp; omega)
      · rw [Nat.max_eq_left h1] at h3 ⊢
        rw [keeps]; exact l.commit h3
    · intro hr
      have hr : (s.rep v).role = .leader := by
        apply Classical.byContradiction; intro h1; simp [h1] at hr
      simp only
      rcases Nat.le_total (s.rep v).commit (min m.commit n) with h1 | h1
      · have : g.take (min m.commit n) = (s.led (s.rep v).term).take (min m.commit n) := by
          have h4 := congrArg (List.take (min m.commit n)) hgt
          rw [List.take_take, List.take_take, Nat.min_eq_left (Nat.min_le_right _ _)] at h4
          exact h4
        rw [Nat.max_eq_right h1, this]
        intro h5 h6
        have h7 : (s.led (s.rep v).term).take (min m.commit n) <+:
            (s.led (s.rep v).term).take m.commit :=
          prefix_of_le (List.take_prefix _ _) (List.take_prefix _ _) (by simp; omega)
        have h8 := (h.fits (s.rep v).term).of_prefix (List.take_prefix m.commit _)
        have h9 := h8.lastTerm_mono h.capped h7
        have h10 := (h.fits (s.rep v).term).lastTerm_mono h.capped (List.take_prefix m.commit _)
        have h11 : lastTerm ((s.led (s.rep v).term).take m.commit) = (s.rep v).term := by
          obtain ⟨e, he, ht⟩ := lastTerm_mem (l := (s.led (s.rep v).term).take m.commit) (by
            intro h0; rw [h0] at h9; simp at h9; omega)
          have := h.capped _ _ (List.mem_of_mem_take he)
          omega
        obtain ⟨c, hc, h12, h13, h14⟩ := hset h5 h11
        exact ⟨c, hc, h12, h13, h7.trans h14⟩
      · rw [Nat.max_eq_left h1, keeps]; exact l.settled hr
  · intro h; revert h; simp only; cases (s.rep v).memory <;> simp [Recall.following]
  · intro h; revert h; simp only; cases (s.rep v).memory <;> simp [Recall.following]
  · intro h h'; revert h; simp only at *
    cases (s.rep v).memory <;> simp [Recall.following, h']
  · intro m' hm' hp
    exact hp.imp (fun h => ⟨grown _ h.1, h.2⟩) id
  · intro hh
    simp only at hh ⊢
    unfold Replica.heals at hh ⊢
    split at hh
    · simp at hh
    split at hh
    · next h1 h2 =>
      rw [ite_eq_right h1, ite_eq_left h2]
      obtain ⟨t', M'⟩ := l.mends h2.1
      exact ⟨t', M'.move rfl rfl rfl (Nat.le_refl _) (by rw [← h2.2]; exact List.take_prefix _ _)⟩
    split at hh
    · next h1 h2 h3 =>
      rw [ite_eq_right h1, ite_eq_right h2, ite_eq_left h3, hn]
      refine ⟨(s.rep v).term, own h3.1, Nat.le_refl _, pre, ?_, ?_, ?_, ?_⟩
      · intro a ha he hw hi ht
        have h4 := l.ackLoss a ha he hw hi
        have h5 := l.loss
        exact hacks h3.1 _ h3.2 a ha he (hw.trans to.symm) ht (by omega)
      · intro hv a ha he hw _
        exact l.ackTerm hv a ha he hw
      · intro hv b hb hw hi
        rcases l.old hv b hb hw hi with h4 | h4 | h4 | h4 | h4
        · exact .inl (Nat.le_of_lt h4)
        · exact .inl h4.1
        · exact .inl (h4.term_le l.toShape)
        · exact .inr (.inl h4)
        · exact .inr (.inr h4)
      · intro hv
        rcases (named _ h3.2).2 h3.1 rfl with h4 | h4
        · simp only at hv; rw [hv] at h4; simp at h4
        · exact ⟨_, Nat.le_trans l.life l.loss, h4⟩
    · simp at hh
  · intro hr; simp only at hr; split at hr <;> simp at hr

end

/-- It is whole again: of what it acknowledged and voted for, nothing says more
than what it still knows. -/
theorem Local.vet (l : Local s v r)
    (terms : ∀ a ∈ s.acks, a.empty = false → a.who = v → a.term ≤ r.term)
    (past : ∀ a ∈ s.acks, a.empty = false → a.who = v → s.Own a.term a.index → a.inc < r.loss →
      r.Past ⟨a.term, a.index⟩)
    (old : ∀ b ∈ s.votes, b.voter = v → b.inc < r.life →
      b.req.term < r.term ∨ r.Past ⟨b.req.term, 0⟩ ∨
        s.Doomed b.req r.term s.certs.length ∨ s.Dead b.req) :
    Local s v { r with memory := .whole, healing := 0, vetted := true } where
  toShape := { l.toShape with }
  life := l.life
  loss := l.loss
  sound _ := rfl
  reqAt := l.reqAt
  reqTerm := l.reqTerm
  born := l.born
  voteInc := l.voteInc
  vote := l.vote
  ackInc := l.ackInc
  ackLoss := l.ackLoss
  ackLife _ _ _ _ _ := rfl
  name m hm ht k hk := ⟨(l.name m hm ht k hk).1, fun _ _ => .inl rfl⟩
  asked j hj := ⟨(l.asked j hj).1, fun _ => rfl⟩
  ackTerm _ := terms
  past a ha he hw ho _ := by
    rcases Nat.lt_or_ge a.inc r.loss with h1 | h1
    · exact past a ha he hw ho h1
    · exact l.past a ha he hw ho (.inr h1)
  old _ b hb hv hi := (old b hb hv hi).imp id .inr
  mends h := by simp at h
  clean h := by simp at h
  bare h := by simp at h
  founds h := by simp at h

namespace Inv
variable (h : Inv initial s) (v : V)
include h

/-- What `v` acknowledged before it lost something is of no later term than the
leader's from whom it gets well. -/
theorem lost {t n : Nat} (m : Mends s v (s.rep v) t n) : ∀ a ∈ s.acks, a.empty = false →
    a.who = v → a.inc < (s.rep v).loss → a.term ≤ t := by
  have l := h.each v
  -- Without a disk that once lost all, the leader of `t` vouched for it.
  intro a ha he hw hi
  cases hv : (s.rep v).vetted
  · obtain ⟨k, hk, c, hc, h1, h2, -⟩ := m.vouched hv
    apply Classical.byContradiction
    intro h3
    have told := h.told a ha he
    obtain ⟨e, he', h4⟩ := told.led
    have h5 := h.safe c hc e he' (by omega)
    unfold State.Safe at h5
    rw [h2] at h5
    simp only at h5
    have h6 := told.won e he' h4
    rw [hw] at h6
    have := l.ackLife a ha he hw (by omega)
    rw [hv] at this; simp at this
  · exact m.vetted hv a ha he hw hi

theorem heal (due : 0 < (s.rep v).healing)
    (held : (s.rep v).log.take (s.rep v).healing <+: (s.rep v).disk) :
    Inv initial (s.put v { s.rep v with memory := .whole, healing := 0, vetted := true }) := by
  have l := h.each v
  obtain ⟨t, m⟩ := l.mends due
  generalize (s.rep v).healing = n at *
  have len : ((s.led t).take n).length = n := by have := m.own.2.1; simp; omega
  have eq : (s.rep v).log.take n = (s.led t).take n := by
    have h1 := List.prefix_iff_eq_take.1 m.log
    rw [len] at h1; exact h1.symm
  rw [eq] at held
  have here : (s.rep v).Past ⟨t, n⟩ := by
    have h1 := l.log.ending_mono h.capped m.log
    have h2 := l.disk.ending_mono h.capped held
    have h3 : ending ((s.led t).take n) = ⟨t, n⟩ := by simp [ending, m.own.2.2, len]
    rw [h3] at h1 h2; exact .inl ⟨h1, h2⟩
  have below : ∀ m' : Mark, m' ≤ ⟨t, n⟩ → (s.rep v).Past m' := fun m' h1 =>
    here.imp (fun h2 => ⟨Mark.trans h1 h2.1, Mark.trans h1 h2.2⟩) (Mark.trans h1)
  have terms := h.lost v m
  refine h.calm v (l.vet ?_ ?_ ?_) (fun h => ⟨h, rfl, rfl⟩) (by simp) (fun h1 h2 _ _ => ⟨h1, h2⟩)
  · intro a ha he hw
    rcases Nat.lt_or_ge a.inc (s.rep v).loss with h1 | h1
    · exact Nat.le_trans (terms a ha he hw h1) m.term
    · exact l.ackTerm (l.ackLife a ha he hw (Nat.le_trans l.life h1)) a ha he hw
  · intro a ha he hw _ hi
    refine below _ ?_
    have h1 := terms a ha he hw hi
    have h2 := m.acks a ha he hw hi
    simp only [Mark.le_def]
    rcases Nat.lt_or_ge a.term t with h3 | h3
    · exact .inl h3
    · exact .inr ⟨by omega, h2 (by omega)⟩
  · intro b hb hw hi
    have key : b.req.term ≤ t → (s.rep v).Past ⟨b.req.term, 0⟩ := fun h1 =>
      below _ (by simp only [Mark.le_def]; omega)
    cases hv : (s.rep v).vetted
    · rcases Nat.lt_or_ge t b.req.term with h1 | h1
      · obtain ⟨k, hk, c, hc, h2, h3, -⟩ := m.vouched hv
        refine .inr (.inr (.inl ⟨c, hc, h.certNo c hc, by have := m.term; omega, by omega, ?_⟩))
        unfold State.Safe
        rw [h3]
        have := (h.cast b hb).at_
        rw [hw] at this
        simp only; omega
      · exact .inr (.inl (key h1))
    · exact .inr ((m.votes hv b hb hw hi).imp key id)

theorem affirm {n : Nat} (role : (s.rep v).role = .leader)
    (own : lastTerm ((s.rep v).log.take n) = (s.rep v).term) (long : n ≤ (s.rep v).log.length)
    (may : (s.rep v).memory = .damaged ∨ ∃ c ∈ s.certs, c.term = (s.rep v).term ∧
      c.finding = .vouch v (s.rep v).inc ∧ c.upto = n) :
    Inv initial (s.put v { s.rep v with healing := n }) := by
  have l := h.each v
  obtain ⟨h1, e, he, h2, -, h3⟩ := l.lead role
  have pos : 0 < (s.rep v).term := by
    have := (h.asked _ (h.won e he).req).term; omega
  refine h.calm v (l.move h.toWorld { l.toShape with }
    rfl rfl rfl (Nat.le_refl _) (.inl rfl) (Nat.le_refl _) (fun _ => .inl rfl) id .inl id
    (fun h1 h2 => ⟨h2, .inl h1⟩) (fun _ => id) l.bare (fun _ _ => id) fun _ => ?_)
    (fun h => ⟨h, rfl, rfl⟩) (fun h1 h2 => ⟨h1, h2⟩) (fun h1 h2 _ _ => ⟨h1, h2⟩)
  refine ⟨(s.rep v).term, ⟨pos, h1 ▸ long, h1 ▸ own⟩, Nat.le_refl _, ?_, ?_, ?_, ?_, ?_⟩
  · simp only; rw [← h1]; exact List.take_prefix _ _
  · intro a ha he' hw hi ht
    have h4 := (h.told a ha he').won e he (by omega)
    rw [hw] at h4; simp only at hi; omega
  · intro hv a ha he' hw _
    exact l.ackTerm hv a ha he' hw
  · intro hv b hb hw hi
    rcases l.old hv b hb hw hi with h4 | h4 | h4 | h4 | h4
    · exact .inl (Nat.le_of_lt h4)
    · exact .inl h4.1
    · exact .inl (h4.term_le l.toShape)
    · exact .inr (.inl h4)
    · exact .inr (.inr h4)
  · intro hv
    rcases may with h4 | ⟨c, hc, h4, h5, h6⟩
    · simp only at hv; rw [l.sound (.inr h4)] at hv; simp at hv
    · exact ⟨_, Nat.le_trans l.life l.loss, c, hc, h4, h5, Nat.le_of_eq h6⟩

theorem settle (founding : (s.rep v).memory = .founding) :
    Inv initial (s.put v { s.rep v with memory := .whole, healing := 0, vetted := true }) := by
  have l := h.each v
  obtain ⟨h1, h2⟩ := l.clean (.inl founding)
  refine h.calm v (l.vet (fun a ha he hw => (h1 a ha he hw).elim)
    (fun a ha he hw => (h1 a ha he hw).elim) ?_) (fun h => ⟨h, rfl, rfl⟩) (by simp)
    (fun h1 h2 _ _ => ⟨h1, h2⟩)
  intro b hb hw hi
  have h3 := h.cast b hb
  exact .inr (.inr (.inr (h2 _ h3.req (by have := h3.at_; rw [hw] at this; omega))))

/-- What a disk still has of itself, once it lost the rest. -/
theorem cut {n c t : Nat} {r' : Replica V C} (known : c ≤ (s.rep v).commit)
    (held : (s.rep v).log.take c <+: (s.rep v).disk.take n)
    (log : r'.log = (s.rep v).disk.take n) (disk : r'.disk = (s.rep v).disk.take n)
    (term : r'.term = t) (least : lastTerm ((s.rep v).disk.take n) ≤ t) (ended : r'.ended.term ≤ t)
    (role : r'.role = .follower) (verified : r'.verified = 0) (commit : r'.commit = c) :
    Shape s v r' := by
  have l := h.each v
  have k := l.toShape.known known held
  have hf := l.disk.of_prefix (List.take_prefix n _)
  have h0 : (s.rep v).disk.take n ≠ [] → s.led 0 <+: (s.rep v).disk.take n := by
    intro h1
    have h2 : (s.rep v).disk ≠ [] := by rintro h2; rw [h2] at h1; simp at h1
    refine prefix_of_le (l.diskFirst h2) (List.take_prefix _ _) ?_
    have := List.length_pos_iff.2 h1
    rw [h.zero]; exact this
  exact {
    log := log ▸ hf, disk := disk ▸ hf
    logTerm := by rw [log, term]; exact least
    diskTerm := by rw [disk, term]; exact least
    endedTerm := term ▸ ended
    logFirst := log ▸ h0, diskFirst := disk ▸ h0
    settled := by simp [role]
    lead := by simp [role], stood := by simp [role], verified := by simp [verified]
    commitLe := by rw [commit, log]; exact k.1
    commit := by rw [commit, log]; exact k.2 }

theorem damage {n j c : Nat} (fresh : (s.rep v).inc + 2 ≤ j) (known : c ≤ (s.rep v).commit)
    (held : (s.rep v).log.take c <+: (s.rep v).disk.take n) :
    Inv initial (s.put v ((s.rep v).damaged n j c)) := by
  have l := h.each v
  have mem : ((s.rep v).damaged n j c).memory =
    if (s.rep v).memory = .empty ∨ (s.rep v).memory = .founding then .empty else .damaged := rfl
  have nw : ((s.rep v).damaged n j c).memory ≠ .whole := by rw [mem]; split <;> simp
  have nf : ((s.rep v).damaged n j c).memory ≠ .founding := by rw [mem]; split <;> simp
  have ll := l.life
  have lo := l.loss
  refine h.calm v ?_ (by simp [Replica.damaged]) (fun h => (nf h).elim) (fun _ h2 _ _ => by
    simp [Replica.damaged, h2])
  have lastLe : lastTerm ((s.rep v).disk.take n) ≤ (s.rep v).term :=
    Nat.le_trans (l.disk.lastTerm_mono h.capped (List.take_prefix _ _)) l.diskTerm
  exact {
    toShape := h.cut v known held rfl rfl rfl lastLe l.endedTerm rfl rfl rfl
    life := by simp only [Replica.damaged]; omega
    loss := Nat.le_refl _
    sound := fun h1 => by
      have h1 := h1.resolve_left nw
      rw [mem] at h1
      refine l.sound ?_
      cases h2 : (s.rep v).memory <;> simp [h2] at h1 ⊢
    reqAt := fun q hq => by have := l.reqAt q hq; simp only [Replica.damaged]; omega
    reqTerm := fun q hq hw hi => by
      have h1 := l.reqAt q hq
      have h2 := (h.asked q hq).self
      rw [hw] at h2; simp only [Replica.damaged] at hi; omega
    born := fun t i => by have := l.born t i; simp only [Replica.damaged]; omega
    voteInc := fun b hb hw => by have := l.voteInc b hb hw; simp only [Replica.damaged]; omega
    vote := l.vote
    ackInc := fun a ha he hw => by have := l.ackInc a ha he hw; simp only [Replica.damaged]; omega
    ackLoss := fun a ha he hw _ => by
      have := l.ackInc a ha he hw; simp only [Replica.damaged]; omega
    ackLife := l.ackLife
    name := fun m hm ht k hk => by
      have := (l.name m hm ht k hk).1; simp only [Replica.damaged]
      exact ⟨by omega, fun _ _ => by omega⟩
    asked := fun k hk => by
      have := (l.asked k hk).1; simp only [Replica.damaged]
      exact ⟨by omega, fun _ => by omega⟩
    ackTerm := l.ackTerm
    past := fun a ha he hw _ h1 => by
      have h1 := h1.resolve_left nw
      have := l.ackInc a ha he hw; simp only [Replica.damaged] at h1; omega
    old := fun hv b hb hw hi => by
      rcases l.old hv b hb hw hi with h1 | h1 | h1 | h1 | h1
      · exact .inl h1
      · exact .inr (.inl ⟨h1.1, nw⟩)
      · exact .inr (.inl ⟨h1.term_le l.toShape, nw⟩)
      · exact .inr (.inr (.inr (.inl h1)))
      · exact .inr (.inr (.inr (.inr h1)))
    mends := fun h1 => by simp [Replica.damaged] at h1
    clean := fun h1 => by
      obtain ⟨h1, h2, h3⟩ := h1.resolve_left nf
      refine l.clean ?_
      rw [mem] at h3
      cases h4 : (s.rep v).memory <;> simp [h4] at h3 ⊢
      exact ⟨h1, h2⟩
    bare := fun h => (nf h).elim
    founds := fun h => (nf h).elim }

theorem wipe {n j c t : Nat} (fresh : (s.rep v).inc + 2 ≤ j) (known : c ≤ (s.rep v).commit)
    (held : (s.rep v).log.take c <+: (s.rep v).disk.take n)
    (term : lastTerm ((s.rep v).disk.take n) ≤ t) :
    Inv initial (s.put v ((s.rep v).wiped n j c t s.sown)) := by
  have l := h.each v
  refine h.calm v ?_ (by simp [Replica.wiped]) (by simp [Replica.wiped]) (fun _ h2 _ _ => by
    simp [Replica.wiped, h2])
  exact {
    toShape := h.cut v known held rfl rfl rfl term (Nat.zero_le _) rfl rfl rfl
    life := Nat.le_refl _
    loss := Nat.le_refl _
    sound := by simp [Replica.wiped]
    reqAt := fun q hq => by have := l.reqAt q hq; simp only [Replica.wiped]; omega
    reqTerm := fun q hq hw hi => by
      have h1 := l.reqAt q hq
      have h2 := (h.asked q hq).self
      rw [hw] at h2; simp only [Replica.wiped] at hi; omega
    born := fun t i => by have := l.born t i; simp only [Replica.wiped]; omega
    voteInc := fun b hb hw => by have := l.voteInc b hb hw; simp only [Replica.wiped]; omega
    vote := fun b hb hw hi => by
      have := l.voteInc b hb hw; simp only [Replica.wiped] at hi; omega
    ackInc := fun a ha he hw => by have := l.ackInc a ha he hw; simp only [Replica.wiped]; omega
    ackLoss := fun a ha he hw _ => by
      have := l.ackInc a ha he hw; simp only [Replica.wiped]; omega
    ackLife := fun a ha he hw hi => by
      have := l.ackInc a ha he hw; simp only [Replica.wiped] at hi; omega
    name := fun m hm ht k hk => by
      have := (l.name m hm ht k hk).1; simp only [Replica.wiped]
      exact ⟨by omega, fun _ _ => by omega⟩
    asked := fun k hk => by
      have := (l.asked k hk).1; simp only [Replica.wiped]
      exact ⟨by omega, fun _ => by omega⟩
    ackTerm := by simp [Replica.wiped]
    past := fun a ha he hw _ h1 => by
      have h1 := h1.resolve_left (by simp [Replica.wiped])
      have := l.ackInc a ha he hw; simp only [Replica.wiped] at h1; omega
    old := by simp [Replica.wiped]
    mends := by simp [Replica.wiped]
    clean := fun h1 => by
      obtain ⟨h1, h2, -⟩ := h1.resolve_left (by simp [Replica.wiped])
      simp [Replica.wiped, h1] at h2
    bare := by simp [Replica.wiped]
    founds := by simp [Replica.wiped] }

omit v in
/-- While nobody ever led, nobody heard anything that counts. -/
theorem nothing (u : s.Unfounded) : s.apps = [] ∧ s.snaps = [] ∧ s.certs = [] ∧
    (∀ a ∈ s.acks, a.empty = true) ∧ ∀ q ∈ s.reqs, s.Dead q := by
  have none : ∀ t, ¬ s.Led t := by rintro t ⟨e, he, -⟩; rw [u.1] at he; simp at he
  refine ⟨List.eq_nil_iff_forall_not_mem.2 fun m hm => none _ (h.sent m hm).led,
    List.eq_nil_iff_forall_not_mem.2 fun m hm => none _ (h.snaps m hm).1,
    List.eq_nil_iff_forall_not_mem.2 fun c hc => none _ (h.found c hc).led, ?_, ?_⟩
  · intro a ha
    cases he : a.empty
    · exact (none _ (h.told a ha he).led).elim
    · rfl
  · refine fun q hq => ⟨fun hl => ?_, by simp [u.1]⟩
    obtain ⟨q', hq', -, -, -, h1⟩ := (h.each q.who).stood hl.1
    have := (h.asked q' hq').first
    rw [h1, (u.2 _).1, h.zero] at this; simp at this

theorem idle (u : s.Unfounded) : (s.rep v).role = .follower ∧ (s.rep v).verified = 0 ∧
    (s.rep v).commit = 0 := by
  have l := h.each v
  refine ⟨?_, ?_, ?_⟩
  · cases hr : (s.rep v).role
    · rfl
    · obtain ⟨q', hq', -, -, -, h1⟩ := l.stood hr
      have := (h.asked q' hq').first
      rw [h1, (u.2 _).1, h.zero] at this; simp at this
    · obtain ⟨-, e, he, -⟩ := l.lead hr
      rw [u.1] at he; simp at he
  · apply Classical.byContradiction; intro h1
    exact (l.verified (by omega)).2.1 (u.2 v).1
  · have := l.commitLe; rw [(u.2 v).1] at this; simpa using this

theorem founds (u : s.Unfounded) (seedless : s.sown = false) :
    Inv initial (s.put v { s.rep v with
      log := [first initial], memory := .founding, healing := 0 }) := by
  have l := h.each v
  obtain ⟨n1, n2, n3, n4, n5⟩ := h.nothing u
  obtain ⟨i1, i2, i3⟩ := h.idle v u
  have none : ∀ a ∈ s.acks, a.empty = false → a.who ≠ v := fun a ha he _ => by
    rw [n4 a ha] at he; simp at he
  refine h.put (v := v) ?_ (by simp [i1]) (fun _ _ w _ => u.2 w) (fun w _ _ h2 => (h2 (u.2 w).1).elim)
  exact { l with
    log := h.zero ▸ h.fits 0
    logTerm := Nat.zero_le _
    logFirst := fun _ => by rw [h.zero]; exact List.prefix_refl _
    settled := by simp [i1]
    lead := by simp [i1]
    stood := by simp [i1]
    verified := by simp [i2]
    commitLe := by simp [i3]
    commit := by simp [i3]
    sound := by simp
    past := fun a ha he hw => (none a ha he hw).elim
    old := fun _ b hb _ _ => .inr (.inr (.inr (.inr (n5 _ (h.cast b hb).req))))
    mends := by simp
    clean := fun _ => ⟨none, fun q hq _ => n5 q hq⟩
    bare := by simp
    founds := fun _ _ => ⟨seedless, n1, n2, n3, n4, fun q hq => .inl (n5 q hq)⟩ }

omit v in
/-- The shard starts from seeds, and before anyone led. -/
theorem sow (u : s.Unfounded) : Inv initial { s with sown := true } := by
  obtain ⟨n1, n2, n3, n4, n5⟩ := h.nothing u
  exact {
    zero := h.zero, fits := h.fits, capped := h.capped, led := h.led, firsts := h.firsts
    chain := h.chain, links := h.links, one := h.one, asked := fun q hq =>
      let k := h.asked q hq; ⟨k.term, k.log, k.first, k.self, k.named, k.born, k.order⟩
    won := by rw [u.1]; simp
    key := h.key, order := h.order
    cast := fun b hb => let k := h.cast b hb; ⟨k.req, k.at_, k.named, k.sound⟩
    told := fun a ha he => by rw [n4 a ha] at he; simp at he
    sent := by rw [n1]; simp
    snaps := h.snaps, certNo := h.certNo
    found := by rw [n3]; simp
    same := h.same, older := h.older, rel := h.rel, invites := h.invites, alone := h.alone
    safe := h.safe
    each := fun v =>
      let l := h.each v
      { toShape := ⟨l.log, l.disk, l.logTerm, l.diskTerm, l.endedTerm, l.logFirst, l.diskFirst,
          l.lead, l.stood, l.verified, l.commitLe, l.commit, l.settled⟩
        life := l.life, loss := l.loss, sound := l.sound, reqAt := l.reqAt, reqTerm := l.reqTerm
        born := l.born, voteInc := l.voteInc, vote := l.vote, ackInc := l.ackInc
        ackLoss := l.ackLoss, ackLife := l.ackLife, name := l.name, asked := l.asked
        ackTerm := l.ackTerm, past := l.past, old := l.old
        mends := fun h1 => let ⟨t, m⟩ := l.mends h1
          ⟨t, m.own, m.term, m.log, m.acks, m.vetted, m.votes, m.vouched⟩
        clean := fun _ => ⟨fun a ha he => by rw [n4 a ha] at he; simp at he, fun q hq _ => n5 q hq⟩
        bare := l.bare
        founds := fun _ h1 => (h1 (u.2 v).1).elim } }

theorem sprout (start : s.sown = true) (once : (s.rep v).barred = false)
    (empty : (s.rep v).memory = .empty) :
    Inv initial (s.put v { s.rep v with
      log := [first initial], disk := [first initial], role := .follower, memory := .whole
      healing := 0, verified := 0, commit := 0, vetted := true, barred := true }) := by
  have l := h.each v
  obtain ⟨n1, n2⟩ := l.clean (.inr ⟨start, once, empty⟩)
  have hf : Fits s.led [first initial] := h.zero ▸ h.fits 0
  have h0 : s.led 0 <+: [first initial] := by rw [h.zero]; exact List.prefix_refl _
  refine h.put (v := v) ?_ (by simp) (by simp) (fun w _ h1 h2 => by
    have := ((h.each w).founds h1 h2).1; rw [start] at this; simp at this)
  exact { l with
    log := hf, disk := hf, logTerm := Nat.zero_le _, diskTerm := Nat.zero_le _
    logFirst := fun _ => h0, diskFirst := fun _ => h0
    lead := by simp, stood := by simp, verified := by simp, commitLe := by simp, commit := by simp
    settled := by simp
    sound := fun _ => rfl
    ackLife := fun _ _ _ _ _ => rfl
    name := fun m hm ht k hk => ⟨(l.name m hm ht k hk).1, fun _ _ => .inl rfl⟩
    asked := fun j hj => ⟨(l.asked j hj).1, fun _ => rfl⟩
    ackTerm := fun _ a ha he hw => (n1 a ha he hw).elim
    past := fun a ha he hw => (n1 a ha he hw).elim
    old := fun _ b hb hw hi => by
      have h3 := h.cast b hb
      exact .inr (.inr (.inr (.inr (n2 _ h3.req (by
        have := h3.at_; rw [hw] at this; simp only at hi; omega)))))
    mends := by simp, clean := by simp, bare := by simp, founds := by simp }

end Inv

end Raft
