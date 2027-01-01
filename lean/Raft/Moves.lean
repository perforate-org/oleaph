import Raft.Grow

/-! # Steps of one replica that sends nothing -/

set_option linter.unusedSectionVars false

namespace Raft
variable {V C : Type} [DecidableEq V] {initial : List V} {s : State V C} {v : V}
  {r r' : Replica V C}

theorem State.Own.pos {t i : Nat} (h : s.Own t i) : 0 < i := by
  rcases Nat.eq_zero_or_pos i with rfl | h0
  · have := h.2.2; have := h.1; simp at *; omega
  · exact h0

theorem State.Committed.of_prefix {a b : Log V C} (h : s.Committed b) (hp : a <+: b) :
    s.Committed a :=
  h.imp hp.trans fun ⟨c, hc, h1, h2⟩ => ⟨c, hc, h1, hp.trans h2⟩

theorem Replica.Past.term_le (h : Shape s v r) {m : Mark} (p : r.Past m) : m.term ≤ r.term := by
  have := h.logTerm
  have := h.endedTerm
  rcases p with ⟨p, -⟩ | p <;> simp only [Mark.le_def, ending_term] at p <;> omega

/-- A replica that keeps what it remembers. -/
theorem Local.move (l : Local s v r) (w : World initial s) (shape : Shape s v r')
    (life : r'.life = r.life) (loss : r'.loss = r.loss) (vet : r'.vetted = r.vetted)
    (inc : r.inc ≤ r'.inc) (fresh : r'.inc = r.inc ∨ r.vetted = true ∨ r.inc + 2 ≤ r'.inc)
    (term : r.term ≤ r'.term)
    (voted : r'.term = r.term → r'.voted = r.voted ∨ r.voted = none)
    (whole : r'.memory = .whole → r.memory = .whole)
    (sound : r'.memory = .damaged → r.memory = .damaged ∨ r.memory = .whole)
    (founding : r'.memory = .founding → r.memory = .founding)
    (clean : r'.memory = .empty → r'.barred = false → r.barred = false ∧
      (r.memory = .empty ∨ r.memory = .founding))
    (founds : r'.memory = .founding → r'.log ≠ [] → r.log ≠ [])
    (bare : r'.memory = .founding → r'.log = [] → r'.disk = [])
    (past : ∀ m, m.term ≤ r.term → r.Past m → r'.Past m)
    (mends : 0 < r'.healing → ∃ t, Mends s v r' t r'.healing) : Local s v r' where
  toShape := shape
  life := by rw [life, loss]; exact l.life
  loss := by rw [loss]; exact Nat.le_trans l.loss inc
  sound h := by
    rw [vet]
    rcases h with h | h
    · exact l.sound (.inl (whole h))
    · exact l.sound ((sound h).symm)
  reqAt q hq := Nat.le_trans (l.reqAt q hq) inc
  reqTerm q hq hw hi := by
    have := l.reqAt q hq
    have h1 := (w.asked q hq).self
    rw [hw] at h1
    exact Nat.le_trans (l.reqTerm q hq hw (by omega)) term
  born t i := Nat.le_trans (l.born t i) inc
  voteInc b hb hv := Nat.le_trans (l.voteInc b hb hv) inc
  vote b hb hv hi := by
    obtain ⟨h1, h2⟩ := l.vote b hb hv (life ▸ hi)
    refine ⟨Nat.le_trans h1 term, fun h => ?_⟩
    have : r'.term = r.term := by omega
    have h3 := h2 (by omega)
    rcases voted this with h4 | h4
    · rw [h4]; exact h3
    · rw [h4] at h3; simp at h3
  ackInc a ha he hw := Nat.le_trans (l.ackInc a ha he hw) inc
  ackLoss a ha he hw := by rw [loss]; exact l.ackLoss a ha he hw
  ackLife a ha he hw := by rw [life, vet]; exact l.ackLife a ha he hw
  name m hm ht k hk := by
    obtain ⟨h1, h2⟩ := l.name m hm ht k hk
    refine ⟨by omega, fun hw h => ?_⟩
    rw [vet]
    rcases fresh with h3 | h3 | h3
    · exact h2 hw (by omega)
    · exact .inl h3
    · omega
  asked j hj := by
    obtain ⟨h1, h2⟩ := l.asked j hj
    refine ⟨by omega, fun h => ?_⟩
    rw [vet]
    rcases fresh with h3 | h3 | h3
    · exact h2 (by omega)
    · exact h3
    · omega
  ackTerm h a ha he hw := Nat.le_trans (l.ackTerm (vet ▸ h) a ha he hw) term
  past a ha he hw ho h := by
    have h' : r.memory = .whole ∨ r.loss ≤ a.inc := h.imp whole (loss ▸ ·)
    have p := l.past a ha he hw ho h'
    exact past _ (p.term_le l.toShape) p
  old h b hb hv hi := by
    rcases l.old (vet ▸ h) b hb hv (life ▸ hi) with h1 | ⟨h1, h2⟩ | h1 | ⟨c, h1⟩ | h1
    · exact .inl (by omega)
    · exact .inr (.inl ⟨by omega, fun h => h2 (whole h)⟩)
    · exact .inr (.inr (.inl (past _ (h1.term_le l.toShape) h1)))
    · exact .inr (.inr (.inr (.inl ⟨c, h1.1, h1.2.1, by omega, h1.2.2.2⟩)))
    · exact .inr (.inr (.inr (.inr h1)))
  mends := mends
  clean h := by
    rw [life]
    refine l.clean ?_
    rcases h with h | ⟨h1, h2, h3⟩
    · exact .inl (founding h)
    · rcases (clean h3 h2).2 with h4 | h4
      · exact .inr ⟨h1, (clean h3 h2).1, h4⟩
      · exact .inl h4
  bare := bare
  founds h1 h2 := by
    obtain ⟨a, b, c, d, e, f⟩ := l.founds (founding h1) (founds h1 h2)
    exact ⟨a, b, c, d, e, fun q hq => (f q hq).imp id fun h => Nat.le_trans h term⟩

theorem Mends.move {t n : Nat} (m : Mends s v r t n) (life : r'.life = r.life)
    (loss : r'.loss = r.loss) (vet : r'.vetted = r.vetted) (term : r.term ≤ r'.term)
    (log : r.log.take n <+: r'.log) : Mends s v r' t n where
  own := m.own
  term := Nat.le_trans m.term term
  log := by
    have h1 := m.log
    have h2 : ((s.led t).take n).length = n := by have := m.own.2.1; simp; omega
    have h3 := List.prefix_iff_eq_take.1 h1
    rw [h2] at h3; rw [h3]; exact log
  acks := by rw [loss]; exact m.acks
  vetted := by rw [loss, vet]; exact m.vetted
  votes h b hb hv hi := by
    rcases m.votes (vet ▸ h) b hb hv (life ▸ hi) with h1 | ⟨c, h1⟩ | h1
    · exact .inl h1
    · exact .inr (.inl ⟨c, h1.1, h1.2.1, by omega, h1.2.2.2⟩)
    · exact .inr (.inr h1)
  vouched := by rw [life, vet]; exact m.vouched

namespace Inv
variable (h : Inv initial s) (v : V)
include h

/-- `v` keeps its log and its disk, or empties both, and founds nothing new. -/
theorem calm {r : Replica V C} (loc : Local s v r)
    (role : r.role = .candidate → (s.rep v).role = .candidate ∧ (s.rep v).term = r.term ∧
      (s.rep v).inc = r.inc)
    (founds : r.memory = .founding → r.log ≠ [] →
      (s.rep v).memory = .founding ∧ (s.rep v).log ≠ [])
    (bare : (s.rep v).log = [] → (s.rep v).disk = [] → s.apps = [] → s.snaps = [] →
      r.log = [] ∧ r.disk = []) :
    Inv initial (s.put v r) :=
  h.put loc role (fun h1 h2 => h.alone v (founds h1 h2).1 (founds h1 h2).2)
    fun u hu h1 h2 => by
      have h3 := h.alone u h1 h2 v (Ne.symm hu)
      obtain ⟨-, h4, h5, -⟩ := (h.each u).founds h1 h2
      exact bare h3.1 h3.2 h4 h5

theorem hear {t : Nat} (later : (s.rep v).term < t) :
    Inv initial (s.put v ((s.rep v).hears t)) := by
  have l := h.each v
  refine h.calm v (l.move h.toWorld ?_ rfl rfl rfl (Nat.le_refl _) (.inl rfl)
    (Nat.le_of_lt later) ?_ id .inl id (fun h1 h2 => ⟨h2, .inl h1⟩) (fun _ => id) l.bare
    (fun _ _ => id) ?_) (by simp [Replica.hears]) (fun h1 h2 => ⟨h1, h2⟩)
    (fun h1 h2 _ _ => ⟨h1, h2⟩)
  · exact { l.toShape with
      logTerm := Nat.le_trans l.logTerm (Nat.le_of_lt later)
      diskTerm := Nat.le_trans l.diskTerm (Nat.le_of_lt later)
      endedTerm := Nat.le_trans l.endedTerm (Nat.le_of_lt later)
      lead := by simp [Replica.hears]
      stood := by simp [Replica.hears]
      settled := by simp [Replica.hears]
      verified := by simp [Replica.hears] }
  · intro h; simp [Replica.hears] at h; omega
  · intro hh
    obtain ⟨t', m⟩ := l.mends hh
    exact ⟨t', m.move rfl rfl rfl (Nat.le_of_lt later) (List.take_prefix _ _)⟩

theorem yield : Inv initial (s.put v { s.rep v with role := .follower }) := by
  have l := h.each v
  refine h.calm v (l.move h.toWorld { l.toShape with
      lead := by simp, stood := by simp, settled := by simp }
    rfl rfl rfl (Nat.le_refl _) (.inl rfl) (Nat.le_refl _) (fun _ => .inl rfl) id .inl id
    (fun h1 h2 => ⟨h2, .inl h1⟩) (fun _ => id) l.bare (fun _ _ => id) ?_) (by simp)
    (fun h1 h2 => ⟨h1, h2⟩) (fun h1 h2 _ _ => ⟨h1, h2⟩)
  intro hh
  obtain ⟨t', m⟩ := l.mends hh
  exact ⟨t', m.move rfl rfl rfl (Nat.le_refl _) (List.take_prefix _ _)⟩

theorem begin (some : (s.rep v).log ≠ []) :
    Inv initial (s.put v { s.rep v with commit := max (s.rep v).commit 1 }) := by
  have l := h.each v
  have one := List.length_pos_iff.2 some
  have pick : ∀ {P : Log V C → Prop}, (0 < (s.rep v).commit → P ((s.rep v).log.take (s.rep v).commit)) →
      P ((s.rep v).log.take 1) → P ((s.rep v).log.take (max (s.rep v).commit 1)) := by
    intro P h1 h2
    rcases Nat.eq_zero_or_pos (s.rep v).commit with h3 | h3
    · rw [h3]; exact h2
    · rw [Nat.max_eq_left h3]; exact h1 h3
  have eq : (s.rep v).log.take 1 = s.led 0 := by
    have := List.prefix_iff_eq_take.1 (l.logFirst some)
    rw [h.zero] at this ⊢; simpa using this.symm
  refine h.calm v (l.move h.toWorld { l.toShape with
      commitLe := Nat.max_le.2 ⟨l.commitLe, one⟩
      commit := fun _ => pick (P := s.Committed) l.commit (.inl (by rw [eq]; exact List.prefix_refl _))
      settled := fun role => pick (P := s.Settled (s.rep v).term) (fun _ => l.settled role) (by
        intro h1 h2; rw [eq, h.zero] at h2; simp [first, lastTerm] at h2; omega) }
    rfl rfl rfl (Nat.le_refl _) (.inl rfl) (Nat.le_refl _) (fun _ => .inl rfl) id .inl id
    (fun h1 h2 => ⟨h2, .inl h1⟩) (fun _ => id) l.bare (fun _ _ => id) ?_) (fun h => ⟨h, rfl, rfl⟩)
    (fun h1 h2 => ⟨h1, h2⟩) (fun h1 h2 _ _ => ⟨h1, h2⟩)
  intro hh
  obtain ⟨t', m⟩ := l.mends hh
  exact ⟨t', m.move rfl rfl rfl (Nat.le_refl _) (List.take_prefix _ _)⟩

theorem sync : Inv initial (s.put v { s.rep v with disk := (s.rep v).log }) := by
  have l := h.each v
  refine h.calm v (l.move h.toWorld { l.toShape with
      disk := l.log, diskTerm := l.logTerm, diskFirst := l.logFirst }
    rfl rfl rfl (Nat.le_refl _) (.inl rfl) (Nat.le_refl _) (fun _ => .inl rfl) id .inl id
    (fun h1 h2 => ⟨h2, .inl h1⟩) (fun _ => id) (fun _ => id) ?_ ?_) (fun h => ⟨h, rfl, rfl⟩)
    (fun h1 h2 => ⟨h1, h2⟩) (fun h1 _ _ _ => ⟨h1, h1⟩)
  · intro m _ hp
    exact hp.imp (fun h => ⟨h.1, h.1⟩) id
  · intro hh
    obtain ⟨t', m⟩ := l.mends hh
    exact ⟨t', m.move rfl rfl rfl (Nat.le_refl _) (List.take_prefix _ _)⟩

theorem land (n : Nat) : Inv initial (s.put v ((s.rep v).lands n)) := by
  have l := h.each v
  have hp := List.take_prefix n (s.rep v).log
  have hf := l.log.of_prefix hp
  have first : (s.rep v).log.take n ≠ [] → s.led 0 <+: (s.rep v).log.take n := fun h1 => by
    refine prefix_of_le (l.logFirst fun h2 => h1 (by simp [h2])) hp ?_
    have := List.length_pos_iff.2 h1
    rw [h.zero]; simp; simp at this; omega
  have term : lastTerm ((s.rep v).log.take n) ≤ (s.rep v).term :=
    Nat.le_trans (l.log.lastTerm_mono h.capped hp) l.logTerm
  refine h.calm v (l.move h.toWorld { l.toShape with
      disk := hf, diskTerm := term, diskFirst := first
      endedTerm := Mark.max_term l.endedTerm l.diskTerm }
    rfl rfl rfl (Nat.le_refl _) (.inl rfl) (Nat.le_refl _) (fun _ => .inl rfl) id .inl id
    (fun h1 h2 => ⟨h2, .inl h1⟩) (fun _ => id) (fun _ h1 => by simp [Replica.lands] at h1 ⊢; simp [h1]) ?_ ?_)
    (fun h => ⟨h, rfl, rfl⟩)
    (fun h1 h2 => ⟨h1, h2⟩) (fun h1 _ _ _ => ⟨h1, by simp [Replica.lands, h1]⟩)
  · intro m _ hp
    exact .inr (hp.elim (fun h1 => Mark.trans h1.2 (Mark.le_max_right _ _))
      fun h1 => Mark.trans h1 (Mark.le_max_left _ _))
  · intro hh
    obtain ⟨t', m⟩ := l.mends hh
    exact ⟨t', m.move rfl rfl rfl (Nat.le_refl _) (List.take_prefix _ _)⟩

end Inv

/-- What it knows committed stays so. -/
theorem Shape.known (l : Shape s v r) {c : Nat} {d : Log V C} (known : c ≤ r.commit)
    (held : r.log.take c <+: d) : c ≤ d.length ∧ (0 < c → s.Committed (d.take c)) := by
  have h1 := l.commitLe
  have h2 := held.length_le
  simp only [List.length_take] at h2
  refine ⟨by omega, fun hc => (l.commit (by omega)).of_prefix ?_⟩
  have h3 := List.prefix_iff_eq_take.1 held
  simp only [List.length_take] at h3
  rw [show min c r.log.length = c by omega] at h3
  rw [← h3]
  exact prefix_of_le (List.take_prefix _ _) (List.take_prefix _ _) (by simp; omega)

theorem prefix_take {α : Type} {a l : List α} {n : Nat} (h : a <+: l) (hn : a.length ≤ n) :
    a <+: l.take n := prefix_of_le h (List.take_prefix _ _) (by have := h.length_le; simp; omega)

namespace Inv
variable (h : Inv initial s) (v : V)
include h

theorem install {m : Snapshot V C} (sent : m ∈ s.snaps) (term : m.term = (s.rep v).term) :
    Inv initial (s.put v ((s.rep v).installs m.state)) := by
  have l := h.each v
  obtain ⟨h1, h2, h3, h4⟩ := h.snaps m sent
  rw [term] at h1 h3
  have ht : lastTerm m.state ≤ (s.rep v).term := by
    obtain ⟨e, he, h5⟩ := lastTerm_mem h2
    exact h5 ▸ h.capped _ _ (h3.subset he)
  have hf := (h.fits _).of_prefix h3
  have h0 : s.led 0 <+: m.state := by
    have := h.firsts _ (by rintro h5; rw [h5] at h3; exact h2 (List.prefix_nil.1 h3))
    refine prefix_of_le this h3 ?_
    have := List.length_pos_iff.2 h2
    rw [h.zero]; simp; omega
  have nf : ∀ x : Recall, x.following ≠ .founding := by intro x; cases x <;> simp [Recall.following]
  refine h.calm v (l.move h.toWorld ?_ rfl rfl rfl (Nat.le_refl _) (.inl rfl) (Nat.le_refl _)
    (fun _ => .inl rfl) ?_ ?_ (fun h => (nf _ h).elim) ?_ (fun h => (nf _ h).elim)
    (fun h => (nf _ h).elim) ?_ (by simp [Replica.installs])) (by simp [Replica.installs])
    (fun h => (nf _ h).elim) (fun _ _ _ h5 => by simp [h5] at sent)
  · exact { log := hf, disk := hf, logTerm := ht, diskTerm := ht
            endedTerm := Mark.max_term l.endedTerm l.logTerm
            logFirst := fun _ => h0, diskFirst := fun _ => h0
            settled := by simp [Replica.installs]
            lead := by simp [Replica.installs], stood := by simp [Replica.installs]
            verified := fun _ => ⟨h1, h2, (List.take_prefix _ _).trans h3⟩
            commitLe := Nat.le_refl _
            commit := fun _ => by simpa [Replica.installs] using h4 }
  · intro h; revert h; simp only [Replica.installs]; cases (s.rep v).memory <;> simp [Recall.following]
  · intro h; revert h; simp only [Replica.installs]; cases (s.rep v).memory <;> simp [Recall.following]
  · intro h h'; revert h; simp only [Replica.installs] at *
    cases (s.rep v).memory <;> simp [Recall.following, h']
  · intro m' _ hp
    refine .inr ?_
    rcases hp with ⟨hp, -⟩ | hp
    · exact Mark.trans hp (Mark.le_max_right _ _)
    · exact Mark.trans hp (Mark.le_max_left _ _)

theorem learn {m : Snapshot V C} (sent : m ∈ s.snaps) (term : m.term = (s.rep v).term)
    (held : m.state <+: (s.rep v).log) :
    Inv initial (s.put v { s.rep v with
      role := .follower, memory := (s.rep v).memory.following
      verified := max (s.rep v).verified m.state.length
      commit := max (s.rep v).commit m.state.length }) := by
  have l := h.each v
  obtain ⟨h1, h2, h3, h4⟩ := h.snaps m sent
  rw [term] at h1 h3
  have nf : ∀ x : Recall, x.following ≠ .founding := by intro x; cases x <;> simp [Recall.following]
  have ht : (s.rep v).log.take m.state.length = m.state := (List.prefix_iff_eq_take.1 held).symm
  have pick : ∀ {P : Log V C → Prop} (n : Nat), P ((s.rep v).log.take n) → P m.state →
      P ((s.rep v).log.take (max n m.state.length)) := by
    intro P n hn hs
    rcases Nat.le_total n m.state.length with h5 | h5
    · rw [Nat.max_eq_right h5, ht]; exact hs
    · rw [Nat.max_eq_left h5]; exact hn
  refine h.calm v (l.move h.toWorld ?_ rfl rfl rfl (Nat.le_refl _) (.inl rfl) (Nat.le_refl _)
    (fun _ => .inl rfl) ?_ ?_ (fun h => (nf _ h).elim) ?_ (fun h => (nf _ h).elim)
    (fun h => (nf _ h).elim) (fun _ _ => id) ?_) (by simp)
    (fun h => (nf _ h).elim) (fun _ _ _ h5 => by simp [h5] at sent)
  · exact { l.toShape with
      lead := by simp, stood := by simp, settled := by simp
      verified := fun _ => by
        refine ⟨h1, by rintro h5; simp only at h5; rw [h5] at held; exact h2 (List.prefix_nil.1 held), ?_⟩
        simp only
        rcases Nat.eq_zero_or_pos (s.rep v).verified with h5 | h5
        · rw [h5, Nat.zero_max, ht]; exact h3
        · exact pick (P := (· <+: s.led (s.rep v).term)) _ (l.verified h5).2.2 h3
      commitLe := Nat.max_le.2 ⟨l.commitLe, held.length_le⟩
      commit := fun _ => by
        simp only
        rcases Nat.eq_zero_or_pos (s.rep v).commit with h5 | h5
        · rw [h5, Nat.zero_max, ht]; exact h4
        · exact pick (P := s.Committed) _ (l.commit h5) h4 }
  · intro h; revert h; simp only; cases (s.rep v).memory <;> simp [Recall.following]
  · intro h; revert h; simp only; cases (s.rep v).memory <;> simp [Recall.following]
  · intro h h'; revert h; simp only at *
    cases (s.rep v).memory <;> simp [Recall.following, h']
  · intro hh
    obtain ⟨t', m⟩ := l.mends hh
    exact ⟨t', m.move rfl rfl rfl (Nat.le_refl _) (List.take_prefix _ _)⟩

theorem crash {c : Nat} (known : c ≤ (s.rep v).commit)
    (held : (s.rep v).log.take c <+: (s.rep v).disk) :
    Inv initial (s.put v ((s.rep v).restart c)) := by
  have l := h.each v
  have k := l.toShape.known known held
  have some : (s.rep v).memory = .founding → (s.rep v).disk ≠ [] → (s.rep v).log ≠ [] :=
    fun h1 h2 h3 => h2 (l.bare h1 h3)
  refine h.calm v (l.move h.toWorld ?_ rfl rfl rfl (Nat.le_refl _) (.inl rfl) (Nat.le_refl _)
    (fun _ => .inl rfl) id .inl id (fun h1 h2 => ⟨h2, .inl h1⟩) some (fun _ => id) ?_
    (by simp [Replica.restart])) (by simp [Replica.restart]) (fun h1 h2 => ⟨h1, some h1 h2⟩)
    (fun _ h2 _ _ => ⟨h2, h2⟩)
  · exact { l.toShape with
      log := l.disk, logTerm := l.diskTerm, logFirst := l.diskFirst
      settled := by simp [Replica.restart]
      lead := by simp [Replica.restart], stood := by simp [Replica.restart]
      verified := by simp [Replica.restart], commitLe := k.1, commit := k.2 }
  · intro m _ hp
    exact hp.imp (fun h => ⟨h.2, h.2⟩) id

theorem relapse {was : Recall} (lost : was.lost = true) (whole : (s.rep v).memory = .whole) :
    Inv initial (s.put v { s.rep v with memory := was, healing := 0, barred := true }) := by
  have l := h.each v
  have nf : was ≠ .founding := by rintro rfl; simp [Recall.lost] at lost
  refine h.calm v (l.move h.toWorld { l.toShape with } rfl rfl rfl (Nat.le_refl _) (.inl rfl)
    (Nat.le_refl _) (fun _ => .inl rfl) (fun _ => whole) (fun _ => .inr whole)
    (fun h => (nf h).elim) (fun _ h => by simp at h) (fun h => (nf h).elim)
    (fun h => (nf h).elim) (fun _ _ => id) (by simp)) (fun h => ⟨h, rfl, rfl⟩)
    (fun h => (nf h).elim) (fun h1 h2 _ _ => ⟨h1, h2⟩)

theorem drop {j : Nat} (fresh : (s.rep v).Fresh j) :
    Inv initial (s.put v ((s.rep v).drops j)) := by
  have l := h.each v
  have hj : (s.rep v).inc < j := by rcases fresh with h | h <;> omega
  refine h.calm v (l.move h.toWorld ?_ rfl rfl rfl (Nat.le_of_lt hj) ?_ (Nat.le_refl _)
    (fun _ => .inl rfl) id .inl id (fun h1 h2 => ⟨h2, .inl h1⟩) (fun _ h => (h rfl).elim)
    (fun _ _ => rfl) ?_ (by simp [Replica.drops])) (by simp [Replica.drops])
    (fun _ h => (h rfl).elim) (fun _ _ _ _ => ⟨rfl, rfl⟩)
  · exact { log := Fits.nil, disk := Fits.nil, logTerm := Nat.zero_le _, diskTerm := Nat.zero_le _
            endedTerm := Mark.max_term l.endedTerm l.logTerm
            logFirst := fun h => (h rfl).elim, diskFirst := fun h => (h rfl).elim
            settled := by simp [Replica.drops]
            lead := by simp [Replica.drops], stood := by simp [Replica.drops]
            verified := by simp [Replica.drops], commitLe := Nat.zero_le _
            commit := by simp [Replica.drops] }
  · rcases fresh with h | ⟨-, h⟩
    · exact .inr (.inr h)
    · exact .inr (.inl (l.sound h))
  · intro m' _ hp
    refine .inr ?_
    rcases hp with ⟨hp, -⟩ | hp
    · exact Mark.trans hp (Mark.le_max_right _ _)
    · exact Mark.trans hp (Mark.le_max_left _ _)

end Inv
end Raft
