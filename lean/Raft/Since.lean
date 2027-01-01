import Raft.Kept

/-!
# From one state to the next

What every step keeps, whichever it is, and what it takes to send a vote or an
acknowledgement. The proofs of the fast path go by this alone, and not by the
steps.
-/

set_option linter.unusedSectionVars false

namespace Raft
variable {V C : Type} [DecidableEq V] [DecidableEq C] {initial : List V} {s s' : State V C}

/-- The vote `b` is new in `s'`. -/
structure Votes (s s' : State V C) (b : Vote V C) : Prop where
  inc : b.inc = (s.rep b.voter).inc
  incs : (s'.rep b.voter).inc = (s.rep b.voter).inc
  loss : b.loss = (s.rep b.voter).loss
  losses : (s'.rep b.voter).loss = (s.rep b.voter).loss
  term : b.req.term = (s'.rep b.voter).term
  later : (s.rep b.voter).term ≤ b.req.term
  sound : b.hurt = false → (s.rep b.voter).memory.lost = false ∨
    (b.req ∈ s.reqs ∧ b.req.founding = true ∧ b.req.named b.voter = b.inc)
  past : ∀ m, (s.rep b.voter).Past m → m ≤ ending b.req.log

/-- `s'` is a step after `s`. -/
structure Since (s s' : State V C) : Prop where
  led : ∀ t, s.led t <+: s'.led t
  reqs : ∀ q ∈ s.reqs, q ∈ s'.reqs
  votes : ∀ b ∈ s.votes, b ∈ s'.votes
  apps : ∀ m ∈ s.apps, m ∈ s'.apps
  acks : ∀ a ∈ s.acks, a ∈ s'.acks
  certs : ∀ c ∈ s.certs, c ∈ s'.certs
  count : s.certs.length ≤ s'.certs.length
  elections : ∀ e ∈ s.elections, e ∈ s'.elections
  dead : ∀ q ∈ s.reqs, s.Dead q → s'.Dead q
  inc : ∀ v, (s.rep v).inc ≤ (s'.rep v).inc
  loss : ∀ v, (s'.rep v).loss = (s.rep v).loss ∨ (s.rep v).inc < (s'.rep v).loss
  term : ∀ v, (s'.rep v).loss = (s.rep v).loss → (s.rep v).term ≤ (s'.rep v).term
  past : ∀ v, (s'.rep v).loss = (s.rep v).loss → ∀ m, (s.rep v).Past m → (s'.rep v).Past m
  cast : s'.votes = s.votes ∨ ∃ b, s'.votes = b :: s.votes ∧ Votes s s' b
  ack : ∀ a ∈ s'.acks, a ∈ s.acks ∨
    (a.term = (s.rep a.who).term ∧ a.inc = (s.rep a.who).inc ∧ a.no = s'.certs.length ∧
      s'.rep = s.rep)
  app : ∀ m ∈ s'.apps, m ∈ s.apps ∨
    (m.whole = true → m.prev + m.entries.length = (s.led m.term).length)

theorem Since.vote (g : Since s s') : ∀ b ∈ s'.votes, b ∈ s.votes ∨ Votes s s' b := by
  intro b hb
  rcases g.cast with h1 | ⟨x, h1, h2⟩
  · exact .inl (h1 ▸ hb)
  · rw [h1] at hb
    rcases List.mem_cons.1 hb with rfl | hb
    · exact .inr h2
    · exact .inl hb

namespace Since

/-- A step that changes `v` alone, and sends none of what counts. -/
theorem put {v : V} {r : Replica V C} (rep : s'.rep = (s.put v r).rep)
    (led : ∀ t, s.led t <+: s'.led t) (reqs : s'.reqs = s.reqs) (votes : s'.votes = s.votes)
    (apps : s'.apps = s.apps) (acks : s'.acks = s.acks) (certs : ∀ c ∈ s.certs, c ∈ s'.certs)
    (count : s.certs.length ≤ s'.certs.length) (elections : s'.elections = s.elections)
    (role : r.role = .candidate → (s.rep v).role = .candidate ∧ r.term = (s.rep v).term ∧
      r.inc = (s.rep v).inc)
    (inc : (s.rep v).inc ≤ r.inc)
    (loss : r.loss = (s.rep v).loss ∨ (s.rep v).inc < r.loss)
    (term : r.loss = (s.rep v).loss → (s.rep v).term ≤ r.term)
    (past : r.loss = (s.rep v).loss → ∀ m, (s.rep v).Past m → r.Past m) : Since s s' := by
  have at_ : s'.rep v = r := by rw [rep]; exact s.put_same v r
  have off : ∀ u, u ≠ v → s'.rep u = s.rep u := fun u hu => by rw [rep]; exact s.put_other r hu
  have all : ∀ {P : Replica V C → Replica V C → Prop}, (∀ x, P x x) → P (s.rep v) r →
      ∀ u, P (s.rep u) (s'.rep u) := by
    intro P h1 h2 u
    by_cases hu : u = v
    · subst hu; rw [at_]; exact h2
    · rw [off u hu]; exact h1 _
  exact {
    led, certs, count
    reqs := by rw [reqs]; exact fun _ => id
    votes := by rw [votes]; exact fun _ => id
    apps := by rw [apps]; exact fun _ => id
    acks := by rw [acks]; exact fun _ => id
    elections := by rw [elections]; exact fun _ => id
    dead := by
      rintro q hq ⟨h1, h2⟩
      refine ⟨fun h3 => h1 ?_, by rw [elections]; exact h2⟩
      unfold State.Live at h3 ⊢
      by_cases hu : q.who = v
      · rw [hu, at_] at h3; rw [hu]
        have := role h3.1
        exact ⟨this.1, this.2.1 ▸ h3.2.1, this.2.2 ▸ h3.2.2⟩
      · rw [off _ hu] at h3; exact h3
    inc := all (P := fun x y => x.inc ≤ y.inc) (fun _ => Nat.le_refl _) inc
    loss := all (P := fun x y => y.loss = x.loss ∨ x.inc < y.loss) (fun _ => .inl rfl) loss
    term := all (P := fun x y => y.loss = x.loss → x.term ≤ y.term) (fun _ _ => Nat.le_refl _) term
    past := all (P := fun x y => y.loss = x.loss → ∀ m, x.Past m → y.Past m)
      (fun _ _ _ => id) past
    cast := .inl votes
    ack := by rw [acks]; exact fun _ => .inl
    app := by rw [apps]; exact fun _ => .inl }

/-- A step that sends something alone. -/
theorem talk (rep : s'.rep = s.rep) (led : s'.led = s.led) (reqs : s'.reqs = s.reqs)
    (votes : s'.votes = s.votes) (apps : ∀ m ∈ s.apps, m ∈ s'.apps)
    (acks : ∀ a ∈ s.acks, a ∈ s'.acks) (certs : ∀ c ∈ s.certs, c ∈ s'.certs)
    (count : s.certs.length ≤ s'.certs.length) (elections : s'.elections = s.elections)
    (ack : ∀ a ∈ s'.acks, a ∈ s.acks ∨
      (a.term = (s.rep a.who).term ∧ a.inc = (s.rep a.who).inc ∧ a.no = s'.certs.length))
    (app : ∀ m ∈ s'.apps, m ∈ s.apps ∨
      (m.whole = true → m.prev + m.entries.length = (s.led m.term).length)) :
    Since s s' where
  led t := by rw [led]; exact List.prefix_refl _
  reqs := by rw [reqs]; exact fun _ => id
  votes := by rw [votes]; exact fun _ => id
  apps := apps
  acks := acks
  certs := certs
  count := count
  elections := by rw [elections]; exact fun _ => id
  dead q _ h := by unfold State.Dead State.Live at *; rw [rep, elections]; exact h
  inc v := by rw [rep]; exact Nat.le_refl _
  loss v := by rw [rep]; exact .inl rfl
  term v _ := by rw [rep]; exact Nat.le_refl _
  past v _ m := by rw [rep]; exact id
  cast := .inl votes
  ack a ha := (ack a ha).imp id fun h => ⟨h.1, h.2.1, h.2.2, rep⟩
  app := app

end Since

/-- What keeps a candidate from winning goes on to. -/
theorem Since.doomed (g : Since s s') (w : World initial s) {q : Request V C} {t no : Nat}
    (d : s.Doomed q t no) : s'.Doomed q t no := by
  obtain ⟨c, hc, h5, h6, h7, h8⟩ := d
  refine ⟨c, g.certs c hc, h5, h6, h7, fun h9 => h8 ?_⟩
  unfold State.Safe at h9 ⊢
  split
  · next h10 =>
    rw [h10] at h9
    rwa [take_of_prefix (g.led _) (w.found c hc).own.2.1] at h9
  · next h10 => rw [h10] at h9; exact h9

/-- A log that goes on from another is as up to date. -/
theorem Shape.further {v : V} {r : Replica V C} (w : World initial s) (l : Shape s v r)
    {a : Log V C} (ha : a <+: r.log) : ending a ≤ ending r.log := l.log.ending_mono w.capped ha

theorem Replica.Past.of {r r' : Replica V C} {m : Mark} (p : r.Past m)
    (log : m ≤ ending r.log → m ≤ ending r'.log ∨ m ≤ r'.ended)
    (disk : m ≤ ending r.log → m ≤ ending r.disk → m ≤ ending r'.disk ∨ m ≤ r'.ended)
    (ended : m ≤ r.ended → m ≤ r'.ended) : r'.Past m := by
  rcases p with ⟨h1, h2⟩ | h1
  · rcases log h1 with h3 | h3
    · rcases disk h1 h2 with h4 | h4
      · exact .inl ⟨h3, h4⟩
      · exact .inr h4
    · exact .inr h3
  · exact .inr (ended h1)

/-- A term has no leader as one is elected in it. -/
theorem Step.unled (h : Inv initial s) (st : Step initial s s') {e : Election V C}
    (new : s'.elections = e :: s.elections) : ¬ s.Led e.req.term := by
  have h' := h.step st
  cases st
  case elect v r bs back writes sent who role term inc cast won =>
    simp only [List.cons.injEq, and_true] at new
    subst new
    rintro ⟨x, hx, h3⟩
    have := h'.one x (List.mem_cons_of_mem _ hx) _ List.mem_cons_self h3
    subst this
    exact (h.won _ hx).over ⟨who ▸ role, who ▸ term, who ▸ inc⟩
  all_goals
    have := congrArg List.length new
    simp [State.put, State.leads] at this

theorem Step.since (h : Inv initial s) (st : Step initial s s') : Since s s' := by
  have refl : ∀ t, s.led t <+: s.led t := fun _ => List.prefix_refl _
  have keeps := (st.keeps h).2
  cases st with
  | found v u seedless =>
    refine Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (fun h1 => ⟨h1, rfl, rfl⟩) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _) ?_
    intro _ m p
    refine p.of (fun h1 => .inl ?_) (fun _ => .inl) id
    rw [(u.2 v).1] at h1
    simp only [Mark.le_def, ending_term, ending_index, lastTerm_nil, List.length_nil] at h1 ⊢
    simp only [first, List.length_singleton]
    have : lastTerm [(⟨0, .change ⟨initial, initial, []⟩⟩ : Entry V C)] = 0 := rfl
    rw [this]; omega
  | sprout v start once bare _ =>
    refine Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (by simp) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _) ?_
    intro _ m p
    have key : m ≤ ending (s.rep v).log → m ≤ ending [first initial (C := C)] := by
      intro h1
      rw [bare] at h1
      have : lastTerm [first initial (C := C)] = 0 := rfl
      simp only [Mark.le_def, ending_term, ending_index, lastTerm_nil, List.length_nil, this,
        List.length_singleton] at h1 ⊢
      omega
    exact p.of (fun h1 => .inl (key h1)) (fun h1 _ => .inl (key h1)) id
  | hear v t later =>
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (by simp [Replica.hears]) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_of_lt later)
      fun _ _ => id
  | stand v r term who inc log founding at_ named self some regained whole =>
    have off : ∀ u, u ≠ v → (s.put v { s.rep v with
        term := r.term, voted := Option.some (v, r.inc), role := .candidate, verified := 0 }).rep u
          = s.rep u := fun u hu => s.put_other _ hu
    have on := s.put_same v { s.rep v with
        term := r.term, voted := Option.some (v, r.inc), role := .candidate, verified := 0 }
    refine {
      led := refl, reqs := fun _ => List.mem_cons_of_mem _
      votes := fun _ => List.mem_cons_of_mem _, apps := fun _ => id, acks := fun _ => id
      certs := fun _ => id, count := Nat.le_refl _, elections := fun _ => id, ack := fun _ => .inl
      app := fun _ => .inl
      dead := ?_, inc := ?_, loss := ?_, term := ?_, past := ?_, cast := .inr ⟨_, rfl, ?_⟩ }
    · rintro q hq ⟨h1, h2⟩
      refine ⟨fun h3 => h1 ?_, h2⟩
      unfold State.Live at h3 ⊢
      by_cases hu : q.who = v
      · rw [hu, show State.rep _ v = _ from on] at h3
        have := (h.each v).reqTerm q hq hu (by simpa using h3.2.2.symm)
        have := h3.2.1; simp only at this; omega
      · rw [show State.rep _ q.who = _ from off _ hu] at h3; exact h3
    · intro u; by_cases hu : u = v
      · subst hu; rw [show State.rep _ u = _ from on]; exact Nat.le_refl _
      · rw [show State.rep _ u = _ from off _ hu]; exact Nat.le_refl _
    · intro u; by_cases hu : u = v
      · subst hu; rw [show State.rep _ u = _ from on]; exact .inl rfl
      · rw [show State.rep _ u = _ from off _ hu]; exact .inl rfl
    · intro u _; by_cases hu : u = v
      · subst hu; rw [show State.rep _ u = _ from on]; simp only; omega
      · rw [show State.rep _ u = _ from off _ hu]; exact Nat.le_refl _
    · intro u _; by_cases hu : u = v
      · subst hu; rw [show State.rep _ u = _ from on]; exact fun _ => id
      · rw [show State.rep _ u = _ from off _ hu]; exact fun _ => id
    · refine ⟨inc, ?_, rfl, ?_, ?_, ?_, fun h1 => .inl h1, fun m p => ?_⟩
      · rw [show State.rep _ v = _ from on]
      · rw [show State.rep _ v = _ from on]
      · rw [show State.rep _ v = _ from on]
      · simp only; omega
      · simp only; rw [log]
        rcases p with ⟨h1, -⟩ | h1
        · exact h1
        · exact Mark.trans h1 regained
  | grant v r sent term once current recent named invited invite may =>
    have on := s.put_same v { s.rep v with
        voted := some (r.who, r.inc)
        memory := if invited then .whole else (s.rep v).memory
        healing := if invited then 0 else (s.rep v).healing
        vetted := (s.rep v).vetted || invited }
    have p := Since.put (s' := s.put v { s.rep v with
        voted := some (r.who, r.inc)
        memory := if invited then .whole else (s.rep v).memory
        healing := if invited then 0 else (s.rep v).healing
        vetted := (s.rep v).vetted || invited }) rfl refl rfl rfl rfl rfl (fun _ => id)
      (Nat.le_refl _) rfl (fun h1 => ⟨h1, rfl, rfl⟩) (Nat.le_refl _) (.inl rfl)
      (fun _ => Nat.le_refl _) (fun _ _ => id)
    refine { p with
      votes := fun _ => List.mem_cons_of_mem _, cast := .inr ⟨_, rfl, ?_⟩, ack := fun _ => .inl, dead := p.dead
      app := fun _ => .inl }
    refine ⟨rfl, ?_, rfl, ?_, ?_, ?_, fun h1 => ?_, fun m p => ?_⟩
    · rw [show State.rep _ v = _ from on]
    · rw [show State.rep _ v = _ from on]
    · rw [show State.rep _ v = _ from on]; exact term.symm
    · exact Nat.le_of_eq term
    · cases hi : invited
      · left; simpa [hi] using h1
      · exact .inr ⟨sent, (invite hi).1, (invite hi).2.2⟩
    · rcases p with ⟨h1, -⟩ | h1
      · exact Mark.trans h1 current
      · exact Mark.trans h1 recent
  | elect v r bs back writes sent who role term inc cast won =>
    have p := Since.put (s' := (s.put v { s.rep v with
        role := .leader, healing := 0
        log := (s.rep v).log ++ (back ++ [⟨r.term, .blank⟩]) }).leads r.term
          ((s.rep v).log ++ (back ++ [⟨r.term, .blank⟩]))) rfl keeps rfl rfl rfl rfl
      (fun _ => id) (Nat.le_refl _) rfl (by simp) (Nat.le_refl _) (.inl rfl)
      (fun _ => Nat.le_refl _) (fun _ m p => p.of (fun h1 => .inl ?_) (fun _ => .inl) id)
    · refine { p with
        elections := fun _ => List.mem_cons_of_mem _, dead := ?_, cast := .inl rfl
        ack := fun _ => .inl, app := fun _ => .inl }
      intro q hq hd
      refine ⟨(p.dead q hq hd).1, fun e he h1 => ?_⟩
      rcases List.mem_cons.1 he with rfl | he
      · simp only at h1; subst h1
        exact hd.1 ⟨who ▸ role, who ▸ term, who ▸ inc⟩
      · exact hd.2 e he h1
    · refine Mark.trans h1 ?_
      have h2 := (h.each v).logTerm
      simp only [Mark.le_def, ending_term, ending_index]
      rw [← List.append_assoc, lastTerm_concat]
      simp only [List.length_append]; omega
  | extend v e role term change =>
    refine Since.put (v := v) rfl keeps rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (fun h1 => ⟨h1, rfl, rfl⟩) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _)
      (fun _ m p => p.of (fun h1 => .inl (Mark.trans h1 ?_)) (fun _ => .inl) id)
    have h2 := (h.each v).logTerm
    simp only [Mark.le_def, ending_term, ending_index, lastTerm_concat, List.length_append]; omega
  | send v m n role founded term some prev long prevTerm entries sealed whole commit name =>
    refine Since.talk rfl rfl rfl rfl (fun _ => List.mem_cons_of_mem _) (fun _ => id) (fun _ => id)
      (Nat.le_refl _) rfl (fun _ => .inl) fun x hx => ?_
    rcases List.mem_cons.1 hx with rfl | hx
    · right; intro hw
      rw [term, ← (h.leads v role).1, entries, List.length_drop, List.length_take, ← whole hw]; omega
    · exact .inl hx
  | take v m sent to term prev prevTerm keeps later =>
    have h1 := graft_grows h.toWorld (h.each v).toShape (h.sent m sent) term prev prevTerm later
    refine Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      ?_ ?_ (.inl rfl) (fun _ => Nat.le_refl _)
      (fun _ x p => p.of (fun h2 => .inl (h1 x h2)) (fun _ => .inl) id)
    · simp only [Replica.takes]; split <;> simp
    · simp only [Replica.takes, Replica.renamed]
      split
      · exact Nat.le_refl _
      · split
        · exact Nat.le_refl _
        · split <;> omega
  | begin v some =>
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (fun h1 => ⟨h1, rfl, rfl⟩) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _) fun _ _ => id
  | affirm v n role own long may =>
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (fun h1 => ⟨h1, rfl, rfl⟩) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _) fun _ _ => id
  | sync v =>
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (fun h1 => ⟨h1, rfl, rfl⟩) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _)
      fun _ _ p => p.of .inl (fun h1 _ => .inl h1) id
  | land v n =>
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (fun h1 => ⟨h1, rfl, rfl⟩) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _)
      fun _ _ p => .inr (p.elim (fun h1 => Mark.trans h1.2 (Mark.le_max_right _ _))
        fun h1 => Mark.trans h1 (Mark.le_max_left _ _))
  | heal v due _ held =>
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (fun h1 => ⟨h1, rfl, rfl⟩) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _) fun _ _ => id
  | settle v founding =>
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (fun h1 => ⟨h1, rfl, rfl⟩) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _) fun _ _ => id
  | ack v j heard founded has long held =>
    refine Since.talk rfl rfl rfl rfl (fun _ => id) (fun _ => List.mem_cons_of_mem _) (fun _ => id)
      (Nat.le_refl _) rfl (fun a ha => ?_) fun _ => .inl
    rcases List.mem_cons.1 ha with rfl | ha
    · exact .inr ⟨rfl, rfl, rfl⟩
    · exact .inl ha
  | commit v n G role own long quorum acked =>
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => List.mem_cons_of_mem _)
      (by simp) rfl (fun h1 => ⟨h1, rfl, rfl⟩) (Nat.le_refl _) (.inl rfl)
      (fun _ => Nat.le_refl _) fun _ _ => id
  | vouch v u k n B role founded own long since blocks acked =>
    exact Since.talk rfl rfl rfl rfl (fun _ => id) (fun _ => id) (fun _ => List.mem_cons_of_mem _)
      (by simp) rfl (fun _ => .inl) fun _ => .inl
  | snap v m role founded term n some known _ state =>
    exact Since.talk rfl rfl rfl rfl (fun _ => id) (fun _ => id) (fun _ => id) (Nat.le_refl _) rfl
      (fun _ => .inl) fun _ => .inl
  | install v m sent term =>
    refine Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (by simp [Replica.installs]) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _)
      fun _ x p => .inr ?_
    rcases p with ⟨h1, -⟩ | h1
    · exact Mark.trans h1 (Mark.le_max_right _ _)
    · exact Mark.trans h1 (Mark.le_max_left _ _)
  | learn v m sent term held =>
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (by simp) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _) fun _ _ => id
  | crash v c known held =>
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (by simp [Replica.restart]) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _)
      fun _ x p => by
        rcases p with ⟨h1, h2⟩ | h1
        · exact .inl ⟨h2, h2⟩
        · exact .inr h1
  | relapse v was lost whole =>
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (fun h1 => ⟨h1, rfl, rfl⟩) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _) fun _ _ => id
  | damage v n j c fresh known held _ =>
    have h1 := (h.each v).loss
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (by simp [Replica.damaged]) (by simp only [Replica.damaged]; omega)
      (.inr (by simp only [Replica.damaged]; omega))
      (fun h2 => by simp only [Replica.damaged] at h2; omega)
      (fun h2 => by simp only [Replica.damaged] at h2; omega)
  | wipe v n j c t fresh known held _ term =>
    have h1 := (h.each v).loss
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (by simp [Replica.wiped]) (by simp only [Replica.wiped]; omega)
      (.inr (by simp only [Replica.wiped]; omega))
      (fun h2 => by simp only [Replica.wiped] at h2; omega)
      (fun h2 => by simp only [Replica.wiped] at h2; omega)
  | drop v j fresh =>
    refine Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (by simp [Replica.drops]) ?_ (.inl rfl) (fun _ => Nat.le_refl _) fun _ x p => .inr ?_
    · unfold Replica.Fresh at fresh; simp only [Replica.drops]; omega
    · rcases p with ⟨h1, -⟩ | h1
      · exact Mark.trans h1 (Mark.le_max_right _ _)
      · exact Mark.trans h1 (Mark.le_max_left _ _)
  | yield v =>
    exact Since.put (v := v) rfl refl rfl rfl rfl rfl (fun _ => id) (Nat.le_refl _) rfl
      (by simp) (Nat.le_refl _) (.inl rfl) (fun _ => Nat.le_refl _) fun _ _ => id
  | ask v =>
    exact Since.talk rfl rfl rfl rfl (fun _ => id) (fun _ => id) (fun _ => id) (Nat.le_refl _) rfl
      (fun _ => .inl) fun _ => .inl

end Raft
