import Raft.Talk

/-! # Elections, and what a leader appends -/

set_option linter.unusedSectionVars false

namespace Raft
variable {V C : Type} [DecidableEq V] {initial : List V} {s s' : State V C}

/-- A vote of `v`, which is `r`, for a candidate at least as up to date. -/
theorem Local.voted {v : V} {r : Replica V C} (l : Local s v r) (w : World initial s)
    {b : Vote V C} (g : Goes s s') (voter : b.voter = v) (inc : b.inc = r.inc)
    (cast : Cast s' b) (least : lastTerm b.req.log < b.req.term)
    (hurt : b.hurt = false → r.memory = .whole ∨ r.memory = .founding)
    (current : ending r.log ≤ ending b.req.log) (recent : r.ended ≤ ending b.req.log)
    (term : r.term ≤ b.req.term)
    (once : ∀ b' ∈ s.votes, b'.voter = v → r.life ≤ b'.inc → b'.req.term = b.req.term →
      b'.req = b.req) : Voted s s' b := by
  subst voter
  have ll := l.life
  have lo := l.loss
  have past : ∀ m, r.Past m → m ≤ ending b.req.log := fun m h =>
    h.elim (fun h => Mark.trans h.1 current) (Mark.trans · recent)
  refine ⟨cast, fun b' h h1 => inc ▸ l.voteInc b' h h1, ?_, ?_, ?_⟩
  · intro b' h h1 h2 h3
    exact once b' h h1 (by omega) h2
  · intro b' h h1 h2 h3 h4
    rcases Nat.lt_or_ge b'.inc r.life with h5 | h5
    · right
      have lift : s.Dead b'.req → s'.Dead b'.req := g.dead _ (w.cast b' h).req
      rcases hurt h4 with h6 | h6
      · rcases l.old (l.sound (.inl h6)) b' h h1 h5 with h7 | h7 | h7 | h7 | h7
        · omega
        · exact (h7.2 h6).elim
        · have h8 := past _ h7
          simp only [Mark.le_def, ending_term] at h8; omega
        · exact .inl (g.doomed w (by omega) g.count h7)
        · exact .inr (lift h7)
      · refine .inr (lift ((l.clean (.inl h6)).2 _ (w.cast b' h).req ?_))
        have := (w.cast b' h).at_; rw [h1] at this; omega
    · exact .inl (once b' h h1 h5 h2)
  · intro a ha he ho h1 h2 h3
    refine .inl ?_
    have key : r.memory = .whole ∨ r.loss ≤ a.inc → Mark.mk a.term a.index ≤ ending b.req.log :=
      fun h => past _ (l.past a ha he h1.symm ho h)
    rcases h3 with h3 | h3
    · rcases hurt h3 with h4 | h4
      · exact key (.inl h4)
      · exact ((l.clean (.inl h4)).1 a ha he h1.symm).elim
    · exact key (.inr (by omega))

namespace Inv
variable (h : Inv initial s) (v : V)
include h

theorem grants {q : Request V C} (sent : q ∈ s.reqs) (term : (s.rep v).term = q.term)
    (voted : (s.rep v).voted = some (q.who, q.inc))
    (current : ending (s.rep v).log ≤ ending q.log) (recent : (s.rep v).ended ≤ ending q.log)
    (named : q.revive = true → q.named v = (s.rep v).inc) {hurt : Bool}
    (full : hurt = false → (s.rep v).memory = .whole ∨ (s.rep v).memory = .founding)
    (may : q.revive = false → hurt = false) :
    Inv initial { s with votes := ⟨q, v, (s.rep v).inc, hurt, (s.rep v).loss⟩ :: s.votes } := by
  have l := h.each v
  have aq := h.asked q sent
  have g : Adds s { s with votes := ⟨q, v, (s.rep v).inc, hurt, (s.rep v).loss⟩ :: s.votes } :=
    ⟨rfl, rfl, rfl, rfl, rfl, fun _ => id, fun _ => List.mem_cons_of_mem _, fun _ => id,
      fun _ => id, Nat.le_refl _⟩
  have vt : Voted s { s with votes := ⟨q, v, (s.rep v).inc, hurt, (s.rep v).loss⟩ :: s.votes }
      ⟨q, v, (s.rep v).inc, hurt, (s.rep v).loss⟩ := by
    refine l.voted h.toWorld g.goes rfl rfl ⟨sent, l.reqAt q sent, named, may⟩ aq.term full current
      recent (Nat.le_of_eq term) ?_
    intro b' hb' hw hi ht
    have h1 := (l.vote b' hb' hw hi).2 (ht.trans term.symm)
    rw [voted] at h1
    simp only [Option.some.injEq, Prod.mk.injEq] at h1
    exact h.key _ (h.cast b' hb').req q sent h1.1.symm ht h1.2.symm
  refine g.inv h (h.toWorld.goes g.goes (g.ruled h.toWorld) .same (.cons vt) .same (.inr rfl)
    (fun _ => .inl) (fun _ => .inl) (fun _ => .inl) (fun _ => .inl) h.alone
    fun c hc e he _ => .inl ⟨hc, he⟩) ?_ (fun _ => .inl) (.inr ⟨rfl, rfl, rfl, rfl, rfl⟩)
  intro u
  refine ⟨rfl, fun _ => .inl, ?_, fun _ h _ => .inl h, fun _ => .inl, (h.each u).born, rfl⟩
  intro b hb
  rcases List.mem_cons.1 hb with rfl | hb
  · by_cases hu : v = u
    · subst hu; exact .inr (.inr ⟨rfl, term.symm, voted⟩)
    · exact .inr (.inl hu)
  · exact .inl hb

theorem grant {q : Request V C} (sent : q ∈ s.reqs) (term : (s.rep v).term = q.term)
    (once : (s.rep v).voted = none ∨ (s.rep v).voted = some (q.who, q.inc))
    (current : ending (s.rep v).log ≤ ending q.log) (recent : (s.rep v).ended ≤ ending q.log)
    (named : q.revive = true → q.named v = (s.rep v).inc) (invited : Bool)
    (invite : invited = true → q.founding = true ∧ (s.rep v).memory = .empty ∧
      q.named v = (s.rep v).inc)
    (may : (s.rep v).memory = .whole ∨ q.revive = true ∨ invited = true) :
    Inv initial { s.put v { s.rep v with
      voted := some (q.who, q.inc)
      memory := if invited then .whole else (s.rep v).memory
      healing := if invited then 0 else (s.rep v).healing
      vetted := (s.rep v).vetted || invited } with
      votes := ⟨q, v, (s.rep v).inc, (s.rep v).memory.lost && !invited, (s.rep v).loss⟩ :: s.votes } := by
  have l := h.each v
  have aq := h.asked q sent
  have move : ∀ {r : Replica V C}, Local s v r → r.term = (s.rep v).term →
      r.voted = (s.rep v).voted → Local s v { r with voted := some (q.who, q.inc) } := by
    intro r l' h1 h2
    refine l'.move h.toWorld { l'.toShape with } rfl rfl rfl (Nat.le_refl _) (.inl rfl)
      (Nat.le_refl _) (fun _ => ?_) id .inl id (fun h1 h2 => ⟨h2, .inl h1⟩) (fun _ => id) l'.bare
      (fun _ _ => id) (fun hh => ?_)
    · rw [h2]; exact once.symm.imp Eq.symm id
    · obtain ⟨t', m⟩ := l'.mends hh
      exact ⟨t', m.move rfl rfl rfl (Nat.le_refl _) (List.take_prefix _ _)⟩
  cases invited
  · simp only [Bool.or_false, Bool.not_false, Bool.and_true, Bool.false_eq_true, ite_false] at *
    have h1 := h.calm v (move l rfl rfl) (fun h => ⟨h, rfl, rfl⟩) (fun h1 h2 => ⟨h1, h2⟩)
      (fun h1 h2 _ _ => ⟨h1, h2⟩)
    have h2 := h1.grants v (q := q) (hurt := (s.rep v).memory.lost) sent
    simp only [State.put_same] at h2
    refine h2 term trivial current recent named ?_ ?_
    · intro h3; cases h4 : (s.rep v).memory <;> simp [h4, Recall.lost] at h3 ⊢
    · intro h3; simp [h3] at may; simp [may, Recall.lost]
  · obtain ⟨fq, em, nm⟩ := invite rfl
    obtain ⟨i1, i2⟩ := h.invites q sent fq
    have ll := l.life
    have lo := l.loss
    have at_ : q.at_ v = (s.rep v).inc := by
      have := aq.named v; have := l.reqAt q sent; omega
    have late : ∀ a ∈ s.acks, a.empty = false → a.who = v → (s.rep v).inc ≤ a.inc := by
      intro a ha he hw
      have := i2 a ha he; rw [hw, at_] at this; exact this
    have l1 := l.vet
      (fun a ha he hw => l.ackTerm (l.ackLife a ha he hw (by have := late a ha he hw; omega))
        a ha he hw)
      (fun a ha he hw _ hi => by have := late a ha he hw; omega)
      (fun b hb hw hi => by
        have h1 := (h.cast b hb).at_
        rw [hw] at h1
        rcases i1 _ (h.cast b hb).req ⟨v, by omega⟩ with h2 | h2
        · exact .inr (.inr (.inr h2))
        · exact .inl (by omega))
    have h1 := h.calm v (move l1 rfl rfl) (fun h => ⟨h, rfl, rfl⟩) (by simp)
      (fun h1 h2 _ _ => ⟨h1, h2⟩)
    have h2 := h1.grants v (q := q) (hurt := false) sent
    simp only [State.put_same] at h2
    simp only [Bool.or_true, Bool.not_true, Bool.and_false, ite_true]
    exact h2 term trivial current recent named (fun _ => .inl trivial) (fun _ => trivial)

/-- A state goes on to be sound as one replica changes and sends, and the log
of a leader grows. -/
theorem goes (g : Goes s s') (w' : World initial s') (rep : ∀ u, u ≠ v → s'.rep u = s.rep u)
    (apps : s'.apps = s.apps) (quiet : ∀ u, u ≠ v → Quiet s s' u (s.rep u))
    (lead : ∀ u, u ≠ v → (s.rep u).role = .leader → s'.led (s.rep u).term = s.led (s.rep u).term)
    (some : (s.rep v).log ≠ []) (loc : Local s' v (s'.rep v)) : Inv initial s' where
  toWorld := w'
  each u := by
    by_cases hu : u = v
    · subst hu; exact loc
    rw [rep u hu]
    refine (h.each u).grow h.toWorld g.toGrows (quiet u hu) (lead u hu) ?_ ?_
    · intro m hm ht k hk
      obtain ⟨h1, h2⟩ := (h.each u).name m (apps ▸ hm) ht k hk
      exact ⟨h1, fun hw h3 => (h2 hw h3).imp id g.vouched⟩
    · intro h1 h2
      exact absurd (h.alone u h1 h2 v (Ne.symm hu)).1 some

/-- What `v` holds, once it leads no more, holds as well after the step. -/
theorem lifted (g : Goes s s') {r : Replica V C} (l : Local s v r) (role : r.role ≠ .leader)
    (apps : s'.apps = s.apps) (snaps : s'.snaps = s.snaps) (certs : s'.certs = s.certs)
    (acks : s'.acks = s.acks) (quiet : Quiet s s' v r)
    (reqs : ∀ q ∈ s'.reqs, q ∈ s.reqs ∨ q.term ≤ r.term) : Local s' v r := by
  refine l.grow h.toWorld g.toGrows quiet (fun h => (role h).elim) ?_ ?_
  · intro m hm ht k hk
    obtain ⟨h1, h2⟩ := l.name m (apps ▸ hm) ht k hk
    exact ⟨h1, fun hw h3 => (h2 hw h3).imp id g.vouched⟩
  · intro h1 h2
    obtain ⟨a, b, c, d, e, f⟩ := l.founds h1 h2
    refine ⟨quiet.sown.trans a, apps.trans b, snaps.trans c, certs.trans d, acks ▸ e, ?_⟩
    intro q hq
    rcases reqs q hq with hq | hq
    · exact (f q hq).imp (g.dead q hq) id
    · exact .inr hq

theorem stand {q : Request V C} (term : q.term = (s.rep v).term + 1) (who : q.who = v)
    (inc : q.inc = (s.rep v).inc) (log : q.log = (s.rep v).log)
    (founding : q.founding = decide ((s.rep v).memory = .founding))
    (at_ : q.at_ = fun u => (s.rep u).inc) (named : ∀ u, q.named u ≤ (s.rep u).inc)
    (self : q.named v = (s.rep v).inc) (some : (s.rep v).log ≠ [])
    (regained : (s.rep v).ended ≤ ending (s.rep v).log)
    (whole : (s.rep v).memory.lost = true → q.revive = true) :
    Inv initial { s.put v { s.rep v with
      term := q.term, voted := Option.some (v, q.inc), role := .candidate, verified := 0 } with
      reqs := q :: s.reqs
      votes := ⟨q, v, q.inc, (s.rep v).memory.lost, (s.rep v).loss⟩ :: s.votes } := by
  have l := h.each v
  -- It hears of the term and votes, before anyone knows.
  have l1 : Local s v { s.rep v with
      term := q.term, voted := Option.some (v, q.inc), role := .follower, verified := 0 } := by
    refine l.move h.toWorld ?_ rfl rfl rfl (Nat.le_refl _) (.inl rfl) (by simp only; omega) ?_ id
      .inl id (fun h1 h2 => ⟨h2, .inl h1⟩) (fun _ => id) l.bare (fun _ _ => id) ?_
    · have h1 := l.logTerm
      have h2 := l.diskTerm
      have h3 := l.endedTerm
      exact { l.toShape with
        logTerm := by simp only; omega
        diskTerm := by simp only; omega
        endedTerm := by simp only; omega
        lead := by simp, stood := by simp, settled := by simp, verified := by simp }
    · intro h1; simp only at h1; omega
    · intro hh
      obtain ⟨t', m⟩ := l.mends hh
      exact ⟨t', m.move rfl rfl rfl (by simp only; omega) (List.take_prefix _ _)⟩
  generalize hs : ({ s.put v { s.rep v with
      term := q.term, voted := Option.some (v, q.inc), role := .candidate, verified := 0 } with
      reqs := q :: s.reqs
      votes := ⟨q, v, q.inc, (s.rep v).memory.lost, (s.rep v).loss⟩ :: s.votes } : State V C) = s'
  have rv : s'.rep v = { s.rep v with
      term := q.term, voted := Option.some (v, q.inc), role := .candidate, verified := 0 } := by
    subst hs; exact s.put_same v _
  have ro : ∀ u, u ≠ v → s'.rep u = s.rep u := by
    intro u hu; subst hs; exact s.put_other _ hu
  have live : ∀ q' ∈ s.reqs, ¬ s.Live q' → ¬ s'.Live q' := by
    intro q' hq' h1 h2
    unfold State.Live at h1 h2
    by_cases hw : q'.who = v
    · rw [hw, rv] at h2
      have := l.reqTerm q' hq' hw h2.2.2.symm
      have := h2.2.1
      simp only at this; omega
    · rw [ro _ hw] at h2; exact h1 h2
  have g : Goes s s' := by
    subst hs
    exact {
      led := fun _ => List.prefix_refl _, born := fun _ _ _ _ => rfl
      reqs := fun _ => List.mem_cons_of_mem _, votes := fun _ => List.mem_cons_of_mem _
      acks := fun _ => id, certs := fun _ => id, count := Nat.le_refl _, elections := fun _ => id
      dead := fun q' hq' h1 => ⟨live q' hq' h1.1, h1.2⟩
      zero := rfl, tail := fun t _ => ⟨[], by simp [State.put], by simp⟩
      newer := fun t i h1 h2 => absurd h2 (Nat.not_le.2 h1)
      over := live, fresh := fun _ => .inl }
  have hq : q ∈ s'.reqs := by subst hs; exact List.mem_cons_self
  have aq : Asked s q := {
    term := by rw [log, term]; have := l.logTerm; omega
    log := log ▸ l.log
    first := log ▸ l.logFirst some
    self := by rw [at_, who, inc]
    named := by rw [at_]; exact named
    born := fun p e _ u => by rw [at_]; exact (h.each u).born _ _
    order := fun t i _ _ => .inr fun u => by rw [at_]; exact (h.each u).born _ _ }
  have aq' : Asked s' q := by
    subst hs; exact ⟨aq.term, aq.log, aq.first, aq.self, aq.named, aq.born, aq.order⟩
  have st : Stood s s' q := by
    refine ⟨aq', ?_, ?_, ?_⟩
    · intro q' hq' h1 h2 h3
      have := l.reqTerm q' hq' (h1.trans who) (h3.trans inc); omega
    · intro q' hq' u; rw [at_]; exact (h.each u).reqAt q' hq'
    · intro h1
      rw [founding] at h1
      obtain ⟨-, -, -, -, h2, h3⟩ := l.founds (by simpa using h1) some
      refine ⟨fun q' hq' => (h3 q' hq').imp (g.dead q' hq') fun h => by omega, ?_⟩
      intro a ha he
      have : a ∈ s.acks := by subst hs; exact ha
      rw [h2 a this] at he; simp at he
  have vt : Voted s s' ⟨q, v, q.inc, (s.rep v).memory.lost, (s.rep v).loss⟩ := by
    refine l.voted h.toWorld g rfl inc ⟨hq, ?_, ?_, ?_⟩ aq.term ?_ ?_ ?_ (by simp only; omega) ?_
    · simp only [at_, inc]; exact Nat.le_refl _
    · intro _; exact self.trans inc.symm
    · intro h1
      simp only at h1 ⊢
      cases h2 : (s.rep v).memory.lost
      · rfl
      · rw [whole h2] at h1; simp at h1
    · intro h3; simp only at h3; cases h4 : (s.rep v).memory <;> simp [h4, Recall.lost] at h3 ⊢
    · simp only [log]; exact .inr ⟨rfl, Nat.le_refl _⟩
    · simp only [log]; exact regained
    · intro b' hb' hw hi ht
      have := (l.vote b' hb' hw hi).1; simp only at ht; omega
  have w' : World initial s' := by
    have ru : Ruled initial s' := by
      subst hs
      exact ⟨h.zero, h.fits, h.capped, h.led, h.firsts, h.chain, h.links, h.one⟩
    refine h.toWorld.goes g ru ?_ ?_ ?_ (.inr (by subst hs; rfl)) (by subst hs; exact fun _ => .inl)
      (by subst hs; exact fun _ => .inl) (by subst hs; exact fun _ => .inl)
      (by subst hs; exact fun _ => .inl) ?_ (by subst hs; exact fun c hc e he _ => .inl ⟨hc, he⟩)
    · subst hs; exact .cons st
    · subst hs; exact .cons vt
    · subst hs; exact .same
    · intro u h1 h2 u' hne
      by_cases hu : u = v
      · subst hu
        rw [rv] at h1 h2; rw [ro _ hne]; exact h.alone u h1 h2 u' hne
      · rw [ro _ hu] at h1 h2
        exact absurd (h.alone u h1 h2 v (Ne.symm hu)).1 some
  have quiet : ∀ u (r : Replica V C), r.inc = (s.rep u).inc → (u = v → r.term = q.term ∧
      r.voted = Option.some (v, q.inc)) → Quiet s s' u r := by
    intro u r hr hv
    subst hs
    refine ⟨rfl, ?_, ?_, fun _ h _ => .inl h, fun _ => .inl, ?_, rfl⟩
    · intro q' hq'
      rcases List.mem_cons.1 hq' with rfl | hq'
      · refine .inr ⟨by rw [at_, hr], fun h1 => ?_⟩
        exact Nat.le_of_eq (hv (h1.symm.trans who)).1.symm
      · exact .inl hq'
    · intro b hb
      rcases List.mem_cons.1 hb with rfl | hb
      · by_cases hu : v = u
        · subst hu
          refine .inr (.inr ⟨by rw [hr]; exact inc, (hv rfl).1.symm, ?_⟩)
          rw [(hv rfl).2]; simp only [who]
        · exact .inr (.inl hu)
      · exact .inl hb
    · intro t i; rw [hr]; exact (h.each u).born t i
  refine h.goes v g w' ro (by subst hs; rfl) (fun u hu => quiet u _ rfl fun h => (hu h).elim)
    (fun u _ _ => by subst hs; rfl) some ?_
  have l2 := h.lifted v g l1 (by simp) (by subst hs; rfl) (by subst hs; rfl) (by subst hs; rfl)
    (by subst hs; rfl) (quiet v _ rfl fun _ => ⟨rfl, rfl⟩) (by
      subst hs; intro q' hq'
      rcases List.mem_cons.1 hq' with rfl | hq'
      · exact .inr (Nat.le_refl _)
      · exact .inl hq')
  rw [rv]
  refine l2.move w' { l2.toShape with
      lead := by simp, settled := by simp
      stood := fun _ => ⟨q, hq, who, rfl, inc, log⟩ } rfl rfl rfl (Nat.le_refl _) (.inl rfl)
    (Nat.le_refl _) (fun _ => .inl rfl) id .inl id (fun h1 h2 => ⟨h2, .inl h1⟩) (fun _ => id)
    l2.bare (fun _ _ => id) ?_
  intro hh
  obtain ⟨t', m⟩ := l2.mends hh
  exact ⟨t', m.move rfl rfl rfl (Nat.le_refl _) (List.take_prefix _ _)⟩

/-- The leader `v` of term `t` appends `x`, just elected or not. -/
theorem appends {x : Entry V C} {r' : Replica V C} {els : List (Election V C)}
    (role : (s.rep v).role ≠ .follower) (some : (s.rep v).log ≠ [])
    (term : x.term = (s.rep v).term) (pos : 0 < (s.rep v).term)
    (change : ∀ m, x.payload = .change m →
      m.old = (members (s.rep v).log).new ∧ m.new ≠ [] ∧
      ∀ p y q, (s.rep v).log = p ++ [y] ++ q → y.isChange = true →
        ∃ c ∈ s.certs, c.finding = .commit ∧ c.term ≤ x.term ∧
          p ++ [y] <+: (s.led c.term).take c.upto)
    (old : s.led x.term = [] ∧ ¬ s.Led x.term ∨ s.led x.term = (s.rep v).log)
    (mine : ∀ e ∈ s.elections, e.req.term = x.term → e.req.who = v)
    (keep : ∀ e ∈ s.elections, e ∈ els)
    (new : ∀ e ∈ els, e ∈ s.elections ∨
      (¬ s.Dead e.req ∧ ¬ s.Led e.req.term ∧ e.req ∈ s.reqs ∧ (∀ b ∈ e.ballots, b ∈ s.votes) ∧
        Elects e.req e.ballots ∧ e.req.who = v ∧ e.req.log = (s.rep v).log ∧
        e.req.term = x.term ∧ ∀ c ∈ s.certs, c.term < x.term → s.Safe c e.req))
    (one : ∀ e ∈ els, ∀ e' ∈ els, e.req.term = e'.req.term → e = e')
    (led : ∃ e ∈ els, e.req.term = x.term ∧ e.req.who = v ∧ (s.rep v).loss ≤ e.req.at_ v)
    (settled : s.Settled x.term ((s.rep v).log.take (s.rep v).commit))
    (hr : r' = { s.rep v with
      role := .leader, healing := r'.healing, log := (s.rep v).log ++ [x] })
    (heal : r'.healing = 0 ∨ r'.healing = (s.rep v).healing) :
    Inv initial { (s.put v r').leads x.term ((s.rep v).log ++ [x]) with elections := els } := by
  have l := h.each v
  have w := h.toWorld
  generalize hs : ({ (s.put v r').leads x.term ((s.rep v).log ++ [x]) with
    elections := els } : State V C) = s'
  have rv : s'.rep v = r' := by subst hs; exact s.put_same v _
  have ro : ∀ u, u ≠ v → s'.rep u = s.rep u := by
    intro u hu; subst hs; exact s.put_other _ hu
  have inc : ∀ u, (s'.rep u).inc = (s.rep u).inc := by
    intro u; by_cases hu : u = v
    · subst hu; rw [rv, hr]
    · rw [ro u hu]
  have rl : r'.role = .leader := by rw [hr]
  have live : ∀ q, s'.Live q → s.Live q ∧ q.who ≠ v := by
    intro q h1
    unfold State.Live at *
    by_cases hw : q.who = v
    · rw [hw, rv, rl] at h1; simp at h1
    · rw [ro _ hw] at h1; exact ⟨h1, hw⟩
  have ledt : s'.led x.term = (s.rep v).log ++ [x] := by subst hs; simp [State.leads]
  have ledo : ∀ t, t ≠ x.term → s'.led t = s.led t := by
    intro t ht; subst hs; simp [State.leads, State.put, ht]
  have pre : s.led x.term <+: (s.rep v).log := by
    rcases old with h1 | h1 <;> simp [h1]
  have grow : ∀ t, s.led t <+: s'.led t := by
    intro t; by_cases ht : t = x.term
    · subst ht; rw [ledt]; exact pre.trans (List.prefix_append _ _)
    · rw [ledo t ht]; exact List.prefix_refl _
  have bornO : ∀ t i, t ≠ x.term ∨ i ≤ (s.led t).length → s'.born t i = s.born t i := by
    intro t i h1; subst hs
    refine ite_eq_right ?_
    rintro ⟨h2, h3⟩; subst h2
    exact h1.elim (fun h1 => h1 rfl) fun h1 => absurd h3 (Nat.not_lt.2 h1)
  have bornN : ∀ i, (s.led x.term).length < i → ∀ u, s'.born x.term i u = (s.rep u).inc := by
    intro i h1 u
    rw [← inc u]; subst hs
    exact congrFun (ite_eq_left ⟨rfl, h1⟩) u
  have les : s'.elections = els := by subst hs; rfl
  have g : Goes s s' := {
    led := grow
    born := fun t i _ h2 => bornO t i (.inr h2)
    reqs := by subst hs; exact fun _ => id
    votes := by subst hs; exact fun _ => id
    acks := by subst hs; exact fun _ => id
    certs := by subst hs; exact fun _ => id
    count := by subst hs; exact Nat.le_refl _
    elections := by rw [les]; exact keep
    dead := by
      rintro q hq ⟨h1, h2⟩
      refine ⟨fun h3 => h1 (live q h3).1, ?_⟩
      rw [les]; rintro e he rfl
      rcases new e he with h3 | ⟨h3, -⟩
      · exact h2 e h3 rfl
      · exact h3 ⟨h1, h2⟩
    zero := ledo 0 (by omega)
    tail := by
      intro t ht; by_cases h1 : t = x.term
      · subst h1
        rcases old with h2 | h2
        · exact (h2.2 ht).elim
        · exact ⟨[x], by rw [ledt, h2], by simp⟩
      · exact ⟨[], by rw [ledo t h1]; simp, by simp⟩
    newer := by
      intro t i h1 h2 q hq u
      by_cases ht : t = x.term
      · subst ht; rw [bornN i h1]; exact (h.each u).reqAt q hq
      · rw [ledo t ht] at h2; omega
    over := fun q _ h1 h2 => h1 (live q h2).1
    fresh := by
      rw [les]; intro e he
      exact (new e he).imp id fun h1 => h1.2.1 }
  have lt : lastTerm (s.rep v).log ≤ x.term := by rw [term]; exact l.logTerm
  have fit : Fits s'.led ((s.rep v).log ++ [x]) :=
    (g.fits l.log).concat (by rw [ledt]; exact List.prefix_refl _)
  have f0 : s.led 0 <+: (s.rep v).log := l.logFirst some
  have hlast := l.log.last some
  have ru : Ruled initial s' := {
    zero := by rw [g.zero]; exact w.zero
    fits := by
      intro t; by_cases ht : t = x.term
      · subst ht; rw [ledt]; exact fit
      · rw [ledo t ht]; exact g.fits (w.fits t)
    capped := by
      intro t e he; by_cases ht : t = x.term
      · subst ht; rw [ledt] at he
        rcases List.mem_append.1 he with he | he
        · exact Nat.le_trans (l.log.le_last w.capped he) lt
        · simp only [List.mem_singleton] at he; subst he; exact Nat.le_refl _
      · rw [ledo t ht] at he; exact w.capped t e he
    led := by
      intro t h1; by_cases ht : t = x.term
      · subst ht; obtain ⟨e, he, h2, -⟩ := led; exact .inr ⟨e, les ▸ he, h2⟩
      · rw [ledo t ht] at h1; exact (w.led t h1).imp id g.isLed
    firsts := by
      intro t h1; rw [g.zero]; by_cases ht : t = x.term
      · subst ht; rw [ledt]; exact f0.trans (List.prefix_append _ _)
      · rw [ledo t ht] at h1 ⊢; exact w.firsts t h1
    chain := by
      intro t; by_cases ht : t = x.term
      · subst ht; rw [ledt]
        intro p y q z hp hy hz
        rcases List.prefix_concat_iff.1 hp with hp | hp
        · obtain ⟨h1, h2⟩ := List.append_inj' hp rfl
          simp only [List.cons.injEq, and_true] at h2; subst h2
          obtain ⟨m, hm⟩ := isChange_iff.1 hz
          obtain ⟨c, hc, h3, h4, h5⟩ := (change m hm).2.2 p y q h1.symm hy
          exact ⟨c, g.certs c hc, Nat.lt_of_lt_of_le (w.certNo c hc) g.count, h3, h4,
            by rw [g.take (w.found c hc).own.2.1]; exact h5⟩
        · exact g.chain w g.count (w.chain _) p y q z (hp.trans hlast) hy hz
      · rw [ledo t ht]; exact g.chain w g.count (w.chain t)
    links := by
      intro t p e m hp hm; by_cases ht : t = x.term
      · subst ht; rw [ledt] at hp
        rcases List.prefix_concat_iff.1 hp with hp | hp
        · obtain ⟨rfl, h2⟩ := List.append_inj' hp rfl
          simp only [List.cons.injEq, and_true] at h2; subst h2
          obtain ⟨h3, h4, -⟩ := change m hm
          refine ⟨?_, h4, fun _ => h3⟩
          rw [h3]
          exact (members_ne (Linked.of_prefix (w.links _) hlast) (w.zero ▸ f0) rfl).2
        · exact w.links _ p e m (hp.trans hlast) hm
      · rw [ledo t ht] at hp; exact w.links t p e m hp hm
    one := by rw [les]; exact one }
  have w' : World initial s' := by
    refine w.goes g ru (by subst hs; exact .same) (by subst hs; exact .same)
      (by subst hs; exact .same) (by subst hs; exact .inl rfl) ?_ (by subst hs; exact fun _ => .inl)
      (by subst hs; exact fun _ => .inl) (by subst hs; exact fun _ => .inl) ?_ ?_
    · rw [les]; intro e he
      refine (new e he).imp id ?_
      rintro ⟨-, h2, h3, h4, h5, h6, h7, h8, -⟩
      refine ⟨g.reqs _ h3, fun b hb => g.votes b (h4 b hb), h5, fun h9 => (live _ h9).2 h6,
        ⟨[x], by rw [h8, ledt, h7], by simp, by simp [h8]⟩, ?_⟩
      intro i h9 _ u
      have : s.led x.term = [] := by
        rcases old with h1 | h1
        · exact h1.1
        · have := (w.led x.term (by rw [h1]; exact some)).resolve_left (by omega)
          exact (h2 (h8 ▸ this)).elim
      rw [h8, bornN i (by rw [this]; simp; omega)]
      exact (h.each u).reqAt _ h3
    · intro u h1 h2 u' hne
      by_cases hu : u = v
      · subst hu
        rw [rv, hr] at h1
        rw [ro _ hne]; exact h.alone u h1 some u' hne
      · rw [ro _ hu] at h1 h2
        exact absurd (h.alone u h1 h2 v (Ne.symm hu)).1 some
    · intro c hc e he hlt
      have hc : c ∈ s.certs := by subst hs; exact hc
      rw [les] at he
      rcases new e he with h1 | h1
      · exact .inl ⟨hc, h1⟩
      · obtain ⟨-, -, -, -, -, -, -, h8, h9⟩ := h1
        exact .inr ((g.safe (w.found c hc)).2 (h9 c hc (h8 ▸ hlt)))
  have quiet : ∀ u (r : Replica V C), r.inc = (s.rep u).inc → Quiet s s' u r := by
    intro u r h1
    refine ⟨g.zero, by subst hs; exact fun _ => .inl, by subst hs; exact fun _ => .inl,
      by subst hs; exact fun _ h _ => .inl h, by subst hs; exact fun _ => .inl, ?_,
      by subst hs; rfl⟩
    intro t i
    rw [h1]
    by_cases h2 : t ≠ x.term ∨ i ≤ (s.led t).length
    · rw [bornO t i h2]; exact (h.each u).born t i
    · simp only [ne_eq, not_or, Classical.not_not] at h2
      obtain ⟨rfl, h2⟩ := h2
      rw [bornN i (by omega)]; exact Nat.le_refl _
  refine h.goes v g w' ro (by subst hs; rfl) (fun u _ => quiet u _ rfl) ?_ some ?_
  · intro u hu h1
    refine ledo _ fun h2 => hu ?_
    obtain ⟨-, e, he, h3, h4, -⟩ := (h.each u).lead h1
    exact h4.symm.trans (mine e he (h3.trans h2))
  have l0 : Local s v { s.rep v with role := .follower } := by
    refine l.move w { l.toShape with lead := by simp, stood := by simp, settled := by simp }
      rfl rfl rfl (Nat.le_refl _) (.inl rfl) (Nat.le_refl _) (fun _ => .inl rfl) id .inl id
      (fun h1 h2 => ⟨h2, .inl h1⟩) (fun _ => id) l.bare (fun _ _ => id) ?_
    intro hh
    obtain ⟨t', m⟩ := l.mends hh
    exact ⟨t', m.move rfl rfl rfl (Nat.le_refl _) (List.take_prefix _ _)⟩
  have l2 := h.lifted v g l0 (by simp) (by subst hs; rfl) (by subst hs; rfl) (by subst hs; rfl)
    (by subst hs; rfl) (quiet v _ rfl) (by subst hs; exact fun _ => .inl)
  rw [rv]
  have cut : ((s.rep v).log ++ [x]).take (s.rep v).commit = (s.rep v).log.take (s.rep v).commit :=
    List.take_append_of_le_length l.commitLe
  generalize r'.healing = n at hr heal
  subst hr
  refine l2.move w' { l2.toShape with
      log := fit
      logTerm := by simp only [lastTerm_concat]; exact Nat.le_of_eq term
      logFirst := fun _ => by rw [g.zero]; exact f0.trans (List.prefix_append _ _)
      lead := fun _ => ⟨by simp only; rw [← term, ledt], les ▸ term ▸ led⟩
      stood := by simp
      verified := fun _ => ⟨?_, by simp, ?_⟩
      commitLe := by have := l.commitLe; simp only [List.length_append]; omega
      commit := ?_, settled := ?_ } rfl rfl rfl (Nat.le_refl _) (.inl rfl)
    (Nat.le_refl _) (fun _ => .inl rfl) id .inl id (fun h1 h2 => ⟨h2, .inl h1⟩)
    (fun _ _ => some) (fun _ h1 => by simp at h1) ?_ ?_
  · obtain ⟨e, he, h1, -⟩ := led; exact ⟨e, les ▸ he, h1.trans term⟩
  · simp only; rw [← term, ledt]; exact List.take_prefix _ _
  · intro h1; simp only at h1 ⊢; rw [cut]; exact l2.commit h1
  · intro _; simp only; rw [cut, ← term]; exact g.settled w settled
  · intro m _ hp
    refine hp.imp (fun h1 => ⟨Mark.trans h1.1 ?_, h1.2⟩) id
    simp only [Mark.le_def, ending_term, ending_index, lastTerm_concat, List.length_append,
      List.length_singleton]
    omega
  · intro hh
    simp only at hh ⊢
    rcases heal with h1 | h1
    · omega
    · subst h1
      obtain ⟨t', m⟩ := l2.mends hh
      exact ⟨t', m.move rfl rfl rfl (Nat.le_refl _)
        ((List.take_prefix _ _).trans (List.prefix_append _ _))⟩

theorem extend {e : Entry V C} (role : (s.rep v).role = .leader) (term : e.term = (s.rep v).term)
    (change : ∀ m, e.payload = .change m →
      m.old = (members (s.rep v).log).new ∧ m.new ≠ [] ∧
      lastTerm ((s.rep v).log.take (s.rep v).commit) = (s.rep v).term ∧
      (∀ p x q, (s.rep v).log = p ++ [x] ++ q → x.isChange = true →
        p.length < (s.rep v).commit)) :
    Inv initial ((s.put v { s.rep v with log := (s.rep v).log ++ [e] }).leads e.term
      ((s.rep v).log ++ [e])) := by
  have l := h.each v
  obtain ⟨h1, h2, h3, h4⟩ := h.leads v role
  have pos := h.led_pos h2
  obtain ⟨-, e0, he0, h5, h6, h6'⟩ := l.lead role
  refine h.appends v (r' := { s.rep v with log := (s.rep v).log ++ [e] }) (els := s.elections)
    (by simp [role]) h3 term pos ?_ (.inr (by rw [term, h1])) ?_ (fun _ => id) (fun _ => .inl) h.one
    ⟨e0, he0, h5.trans term.symm, h6, h6'⟩ (term ▸ l.settled role) (by simp [role]) (.inr rfl)
  · intro m hm
    obtain ⟨c1, c2, c3, c4⟩ := change m hm
    refine ⟨c1, c2, fun p y q hp hy => ?_⟩
    obtain ⟨c, hc, c5, c6, c7⟩ := l.settled role pos c3
    refine ⟨c, hc, c5, term ▸ c6, .trans ?_ c7⟩
    have := c4 p y q hp hy
    refine prefix_of_le ⟨q, hp.symm⟩ (List.take_prefix _ _) ?_
    have := l.commitLe
    simp; omega
  · intro e' he' h7
    rw [← h6, h.one e' he' e0 he0 (by omega)]

/-- What the leader appends in one step it might as well append one by one. -/
theorem more {t : Nat} {els : List (Election V C)} : ∀ (xs l : Log V C),
    (∀ x ∈ xs, x.term = t ∧ x.isChange = false) → (s.rep v).term = t →
    (s.led t).length ≤ l.length →
    Inv initial { (s.put v { s.rep v with role := .leader, healing := 0, log := l }).leads t l with
      elections := els } →
    Inv initial { (s.put v { s.rep v with
      role := .leader, healing := 0, log := l ++ xs }).leads t (l ++ xs) with elections := els }
  | [], l, _, _, _, h => by simpa using h
  | x :: xs, l, calm, term, long, h' => by
    have h1 := h'.extend v (e := x) (by simp [State.leads, State.put])
      (by simp [State.leads, State.put, term, (calm x List.mem_cons_self).1])
      (fun m hm => by
        have := (calm x List.mem_cons_self).2; simp [Entry.isChange, hm] at this)
    have h2 := more xs (l ++ [x]) (fun y hy => calm y (List.mem_cons_of_mem _ hy)) term
      (by simp; omega) (els := els) ?_
    · simpa using h2
    · refine cast ?_ h1
      congr 1
      have ht := (calm x List.mem_cons_self).1
      simp only [State.leads, State.put, ht]
      congr 1
      · funext u; by_cases hu : u = v <;> simp [hu]
      · funext t'; by_cases hu : t' = t <;> simp [hu]
      · funext t' i
        by_cases hu : t' = t
        · subst hu
          by_cases hi : (s.led t').length < i
          · simp only [hi, and_self, ite_true, true_and]
            split <;> funext u <;> by_cases hu : u = v <;> simp [hu]
          · have : ¬ l.length < i := by omega
            simp [hi, this]
        · simp [hu]

theorem elect {q : Request V C} {bs : List (Vote V C)} {back : Log V C}
    (writes : ∀ e ∈ back, e.term = q.term ∧ ∃ c, e.payload = .command c) (sent : q ∈ s.reqs) (who : q.who = v)
    (role : (s.rep v).role = .candidate) (term : (s.rep v).term = q.term)
    (inc : (s.rep v).inc = q.inc) (cast : ∀ b ∈ bs, b ∈ s.votes) (won : Elects q bs) :
    Inv initial { (s.put v { s.rep v with
      role := .leader, healing := 0
      log := (s.rep v).log ++ (back ++ [⟨q.term, .blank⟩]) }).leads q.term
        ((s.rep v).log ++ (back ++ [⟨q.term, .blank⟩])) with
      elections := ⟨q, bs, back⟩ :: s.elections } := by
  have l := h.each v
  have aq := h.asked q sent
  have alive : ¬ s.Dead q := fun h1 => h1.1 ⟨who ▸ role, who ▸ term, who ▸ inc⟩
  have log : q.log = (s.rep v).log := by
    obtain ⟨q', hq', h1, h2, h3, h4⟩ := l.stood role
    rw [← h.key q' hq' q sent (h1.trans who.symm) (h2.trans term) (h3.trans inc)]; exact h4
  have some : (s.rep v).log ≠ [] := by
    rw [← log]; intro h1; have := aq.first; rw [h1, h.zero] at this; simp at this
  have safe : ∀ n, ∀ c ∈ s.certs, c.no = n → c.term < q.term → s.Safe c q := by
    intro n
    induction n using Nat.strongRecOn with
    | ind n ih =>
      intro c hc hn lt
      subst hn
      exact h.toWorld.core (h.found c hc) aq cast won alive lt
        (fun z hz h1 h2 => ih _ h1 z hz rfl h2) (fun e he h1 _ => h.safe c hc e he h1)
  have unled : ¬ s.Led q.term := by
    rintro ⟨e, he, h1⟩
    have := h.toWorld.only sent cast won alive (fun z hz => safe _ z hz rfl) he h1
    refine (h.won e he).over ?_
    rw [this]; exact ⟨who ▸ role, who ▸ term, who ▸ inc⟩
  have pos : 0 < q.term := by have := aq.term; omega
  have bare : s.led q.term = [] := by
    apply Classical.byContradiction; intro h1
    exact (h.led _ h1).elim (by omega) unled
  have calm : ∀ e ∈ back ++ [⟨q.term, .blank⟩], e.term = q.term ∧ e.isChange = false := by
    intro e he
    rcases List.mem_append.1 he with he | he
    · obtain ⟨h1, c, h2⟩ := writes e he; exact ⟨h1, by simp [Entry.isChange, h2]⟩
    · simp only [List.mem_singleton] at he; subst he; exact ⟨rfl, rfl⟩
  obtain ⟨x, xs, hx⟩ : ∃ x xs, back ++ [⟨q.term, .blank⟩] = x :: xs := by
    cases back with
    | nil => exact ⟨_, _, rfl⟩
    | cons x xs => exact ⟨_, _, rfl⟩
  rw [hx] at calm ⊢
  obtain ⟨hxt, hxc⟩ := calm x List.mem_cons_self
  have key := h.more v (els := ⟨q, bs, back⟩ :: s.elections) xs ((s.rep v).log ++ [x])
    (fun y hy => calm y (List.mem_cons_of_mem _ hy)) term (by rw [bare]; simp) ?_
  · simpa using key
  rw [← hxt] at bare unled pos ⊢
  refine h.appends v (x := x) (r' := { s.rep v with
      role := .leader, healing := 0, log := (s.rep v).log ++ [x] })
    (els := ⟨q, bs, back⟩ :: s.elections) (by simp [role]) some (hxt.trans term.symm)
    (by rw [term, ← hxt]; exact pos) (fun m hm => by simp [Entry.isChange, hm] at hxc)
    (.inl ⟨bare, unled⟩) (fun e he h1 => (unled ⟨e, he, h1⟩).elim)
    (fun _ => List.mem_cons_of_mem _) ?_ ?_ ⟨_, List.mem_cons_self, hxt.symm, who, by
      have h1 := aq.self; have h2 := l.loss; rw [who] at h1; simp only; omega⟩ ?_ rfl (.inl rfl)
  · intro e he
    rcases List.mem_cons.1 he with rfl | he
    · exact .inr ⟨alive, hxt ▸ unled, sent, cast, won, who, log, hxt.symm,
        fun c hc h1 => safe _ c hc rfl (hxt ▸ h1)⟩
    · exact .inl he
  · intro e he e' he' h1
    rcases List.mem_cons.1 he with rfl | k <;> rcases List.mem_cons.1 he' with rfl | k'
    · rfl
    · exact (unled ⟨e', k', h1.symm.trans hxt.symm⟩).elim
    · exact (unled ⟨e, k, h1.trans hxt.symm⟩).elim
    · exact h.one e k e' k' h1
  · intro _ h1
    have h2 := l.log.lastTerm_mono h.capped (List.take_prefix (s.rep v).commit _)
    have h3 := aq.term
    rw [log] at h3
    omega

end Inv
end Raft
