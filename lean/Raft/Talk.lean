import Raft.Pool

/-! # Steps that send something -/

set_option linter.unusedSectionVars false

namespace Raft
variable {V C : Type} [DecidableEq V] {initial : List V} {s s' : State V C}

/-- `s'` has more messages than `s`, and nothing else. -/
structure Adds (s s' : State V C) : Prop where
  rep : s'.rep = s.rep
  led : s'.led = s.led
  born : s'.born = s.born
  elections : s'.elections = s.elections
  sown : s'.sown = s.sown
  reqs : ∀ q ∈ s.reqs, q ∈ s'.reqs
  votes : ∀ b ∈ s.votes, b ∈ s'.votes
  acks : ∀ a ∈ s.acks, a ∈ s'.acks
  certs : ∀ c ∈ s.certs, c ∈ s'.certs
  count : s.certs.length ≤ s'.certs.length

namespace Adds
variable (g : Adds s s')
include g

theorem goes : Goes s s' where
  led t := by rw [g.led]; exact List.prefix_refl _
  born _ _ _ _ := by rw [g.born]
  reqs := g.reqs
  votes := g.votes
  acks := g.acks
  certs := g.certs
  count := g.count
  elections := by rw [g.elections]; exact fun _ => id
  dead q _ h := by unfold State.Dead State.Live at *; rw [g.rep, g.elections]; exact h
  zero := by rw [g.led]
  tail t _ := ⟨[], by rw [g.led]; simp, by simp⟩
  newer t i h1 h2 := by rw [g.led] at h2; omega
  over q _ h := by unfold State.Live at *; rw [g.rep]; exact h
  fresh e he := by rw [g.elections] at he; exact .inl he

theorem ruled (w : World initial s) : Ruled initial s' where
  zero := by rw [g.led]; exact w.zero
  fits := by rw [g.led]; exact w.fits
  capped := by rw [g.led]; exact w.capped
  led t h := by
    rw [g.led] at h; exact (w.led t h).imp id g.goes.isLed
  firsts := by rw [g.led]; exact w.firsts
  chain t := by rw [g.led]; exact g.goes.chain w g.count (w.chain t)
  links := by rw [g.led]; exact w.links
  one := by rw [g.elections]; exact w.one

/-- More messages keep a state sound, if each replica recalls what it sent. -/
theorem inv (h : Inv initial s) (w' : World initial s')
    (quiet : ∀ u, Quiet s s' u (s.rep u))
    (name : ∀ m ∈ s'.apps, m ∈ s.apps ∨ ∀ k, m.name = some k → k ≤ (s.rep m.to).inc + 1 ∧
      (m.whole = true → (s.rep m.to).inc = k → (s.rep m.to).vetted = true ∨
        s'.Vouched m.term (m.prev + m.entries.length) m.to k))
    (founds : (∀ u, (s.rep u).memory = .founding → (s.rep u).log = []) ∨
      (s'.apps = s.apps ∧ s'.snaps = s.snaps ∧ s'.certs = s.certs ∧ s'.acks = s.acks ∧
        s'.reqs = s.reqs)) : Inv initial s' where
  toWorld := w'
  each u := by
    have l := h.each u
    rw [g.rep]
    refine l.grow h.toWorld g.goes.toGrows (quiet u) (fun _ => by rw [g.led]) ?_ ?_
    · intro m hm hu k hk
      rcases name m hm with h1 | h1
      · obtain ⟨h2, h3⟩ := l.name m h1 hu k hk
        exact ⟨h2, fun hw h4 => (h3 hw h4).imp id g.goes.vouched⟩
      · subst hu; exact h1 k hk
    · intro h1 h2
      rcases founds with h3 | ⟨e1, e2, e3, e4, e5⟩
      · exact (h2 (h3 u h1)).elim
      · obtain ⟨a, b, c, d, e, f⟩ := l.founds h1 h2
        rw [e1, e2, e3, e4, e5, g.sown]
        exact ⟨a, b, c, d, e, fun q hq => (f q hq).imp (g.goes.dead q hq) id⟩

end Adds

theorem Quiet.none (h : Inv initial s) (g : Adds s s') (u : V)
    (reqs : s'.reqs = s.reqs) (votes : s'.votes = s.votes) (acks : s'.acks = s.acks)
    (asks : s'.asks = s.asks) : Quiet s s' u (s.rep u) where
  zero := by rw [g.led]
  reqs q hq := .inl (reqs ▸ hq)
  votes b hb := .inl (votes ▸ hb)
  acks a ha _ := .inl (acks ▸ ha)
  asks j hj := .inl (asks ▸ hj)
  born := by rw [g.born]; exact (h.each u).born
  sown := g.sown

namespace Inv
variable (h : Inv initial s) (v : V)
include h

/-- What holds of a leader. -/
theorem leads (role : (s.rep v).role = .leader) : (s.rep v).log = s.led (s.rep v).term ∧
    s.Led (s.rep v).term ∧ (s.rep v).log ≠ [] ∧ lastTerm (s.rep v).log = (s.rep v).term := by
  obtain ⟨h1, e, he, h2, -⟩ := (h.each v).lead role
  obtain ⟨tail, h3, h4, h5⟩ := (h.won e he).log
  rw [h2] at h3 h5
  refine ⟨h1, ⟨e, he, h2⟩, by rw [h1, h3]; simp [h4], ?_⟩
  obtain ⟨p, x, hx⟩ := concat_of_ne h4
  rw [h1, h3, hx, ← List.append_assoc, lastTerm_concat]
  exact h5 x (by rw [hx]; simp)

/-- Once a replica that founds nothing holds something, none founds the shard. -/
theorem unheard (some : (s.rep v).log ≠ []) (founded : (s.rep v).memory ≠ .founding) :
    ∀ u, (s.rep u).memory = .founding → (s.rep u).log = [] := by
  intro u h1
  apply Classical.byContradiction; intro h2
  by_cases hu : v = u
  · subst hu; exact founded h1
  · exact some (h.alone u h1 h2 v hu).1

omit v in
theorem answered {a : Ack V} (ha : a ∈ s.acks) (full : a.empty = false) :
    ∀ u, (s.rep u).memory = .founding → (s.rep u).log = [] := by
  intro u h1
  apply Classical.byContradiction; intro h2
  have := ((h.each u).founds h1 h2).2.2.2.2.1 a ha
  rw [full] at this; simp at this

theorem ask : Inv initial { s with asks := (v, (s.rep v).inc) :: s.asks } := by
  have g : Adds s { s with asks := (v, (s.rep v).inc) :: s.asks } :=
    ⟨rfl, rfl, rfl, rfl, rfl, fun _ => id, fun _ => id, fun _ => id, fun _ => id, Nat.le_refl _⟩
  refine g.inv h (h.toWorld.goes g.goes (g.ruled h.toWorld) .same .same .same (.inl rfl)
    (fun _ => .inl) (fun _ => .inl) (fun _ => .inl) (fun _ => .inl) h.alone
    fun c hc e he _ => .inl ⟨hc, he⟩) ?_ (fun _ => .inl) (.inr ⟨rfl, rfl, rfl, rfl, rfl⟩)
  intro u
  refine { Quiet.none (s' := s) h ⟨rfl, rfl, rfl, rfl, rfl, fun _ => id, fun _ => id, fun _ => id,
    fun _ => id, Nat.le_refl _⟩ u rfl rfl rfl rfl with asks := ?_ }
  intro j hj
  rcases List.mem_cons.1 hj with h1 | h1
  · simp only [Prod.mk.injEq] at h1; obtain ⟨rfl, rfl⟩ := h1; exact .inr rfl
  · exact .inl h1

theorem send {m : Append V C} {n : Nat} (role : (s.rep v).role = .leader)
    (founded : (s.rep v).memory ≠ .founding) (term : m.term = (s.rep v).term)
    (pos : 0 < n) (prev : m.prev ≤ n) (long : n ≤ (s.rep v).log.length)
    (prevTerm : m.prevTerm = lastTerm ((s.rep v).log.take m.prev))
    (entries : m.entries = ((s.rep v).log.take n).drop m.prev)
    (whole : m.whole = true → n = (s.rep v).log.length) (commit : m.commit ≤ (s.rep v).commit)
    (name : ∀ k, m.name = some k → s.Names m.term m.to k) :
    Inv initial { s with apps := m :: s.apps } := by
  have l := h.each v
  obtain ⟨h1, h2, h3, h4⟩ := h.leads v role
  have g : Adds s { s with apps := m :: s.apps } :=
    ⟨rfl, rfl, rfl, rfl, rfl, fun _ => id, fun _ => id, fun _ => id, fun _ => id, Nat.le_refl _⟩
  have len : m.prev + m.entries.length = n := by
    rw [entries, List.length_drop, List.length_take]; omega
  have all : m.whole = true → n = (s.led m.term).length := by rw [term, ← h1]; exact whole
  have hc := l.commitLe
  have own : m.whole = true → s.Own m.term (m.prev + m.entries.length) := by
    intro hw
    have hn := all hw
    refine ⟨term ▸ h.led_pos h2, by omega, ?_⟩
    rw [len, hn, List.take_length, term, ← h1]; exact h4
  have snt : Sent s m := by
    refine ⟨term ▸ h2, by omega, by rw [len, term, ← h1]; exact long, own, ?_,
      by rw [prevTerm, h1, term], ?_, ?_, ?_, ?_⟩
    · rw [len, term, ← h1]; exact entries
    · intro h0
      rw [term, ← h1]
      exact (l.commit (by omega)).of_prefix
        (prefix_of_le (List.take_prefix _ _) (List.take_prefix _ _) (by simp; omega))
    · intro h0 h5
      rw [term, ← h1] at h5 ⊢
      have h6 : (s.rep v).log.take m.commit <+: (s.rep v).log.take (s.rep v).commit :=
        prefix_of_le (List.take_prefix _ _) (List.take_prefix _ _) (by simp; omega)
      have h7 := (l.log.of_prefix (List.take_prefix (s.rep v).commit _)).lastTerm_mono h.capped h6
      have h8 := l.log.lastTerm_mono h.capped (List.take_prefix (s.rep v).commit (s.rep v).log)
      obtain ⟨c, hc, h9, h10, h11⟩ := l.settled role (term ▸ h0) (by omega)
      exact ⟨c, hc, h9, h10, h6.trans h11⟩
    · rw [term, ← h1]; omega
    · intro hw k _ a ha he _ ht _
      rw [len, all hw, ← ht]; exact (h.told a ha he).index
  refine g.inv h (h.toWorld.goes g.goes (g.ruled h.toWorld) .same .same .same (.inl rfl)
    (fun _ => .inl) ?_ (fun _ => .inl) (fun _ => .inl) h.alone
    fun c hc e he _ => .inl ⟨hc, he⟩) (fun u => Quiet.none h g u rfl rfl rfl rfl) ?_
    (.inl (h.unheard v h3 founded))
  · intro m' hm'
    rcases List.mem_cons.1 hm' with rfl | hm'
    · exact .inr (g.goes.sent h.toWorld snt fun _ _ _ _ h1 h2 => (h2 h1).elim)
    · exact .inl hm'
  · intro m' hm'
    rcases List.mem_cons.1 hm' with rfl | hm'
    · refine .inr fun k hk => ?_
      have l' := h.each m'.to
      rcases name k hk with ⟨a, ha, h5, h6, h7⟩ | ⟨j, h5, h6⟩ | ⟨c, hc, h5, h6⟩
      · have h8 := l'.ackInc a ha h7 h5
        refine ⟨by omega, fun _ h9 => .inl (l'.ackLife a ha h7 h5 ?_)⟩
        have := l'.life; have := l'.loss; omega
      · have h8 := l'.asked j h5
        exact ⟨by omega, fun _ h9 => .inl (h8.2 (by omega))⟩
      · have hf := h.found c hc
        have h8 := (hf.vouch _ _ h6).1
        have h9 := l'.born c.term c.upto
        refine ⟨by omega, fun hw _ => .inr ⟨c, hc, h5, h6, ?_⟩⟩
        have := hf.own.2.1; have := all hw; rw [h5] at *; omega
    · exact .inl hm'

theorem ack {j : Nat} (heard : 0 < (s.rep v).verified ∨ (s.rep v).role = .leader)
    (founded : (s.rep v).memory ≠ .founding)
    (has : (s.rep v).role = .leader ∨ j ≤ (s.rep v).verified) (long : j ≤ (s.rep v).log.length)
    (held : (s.rep v).log.take j <+: (s.rep v).disk) :
    Inv initial { s with acks :=
      ⟨(s.rep v).term, v, j, (s.rep v).inc, decide ((s.rep v).memory = .empty), s.certs.length⟩
        :: s.acks } := by
  have l := h.each v
  have some : (s.rep v).log ≠ [] := by
    rcases heard with h1 | h1
    · exact (l.verified h1).2.1
    · exact (h.leads v h1).2.2.1
  have led : s.Led (s.rep v).term := by
    rcases heard with h1 | h1
    · exact (l.verified h1).1
    · exact (h.leads v h1).2.1
  have pre : (s.rep v).log.take j <+: s.led (s.rep v).term := by
    rcases has with h1 | h1
    · rw [(h.leads v h1).1]; exact List.take_prefix _ _
    · rcases heard with h2 | h2
      · exact (prefix_of_le (List.take_prefix _ _) (List.take_prefix _ _) (by simp; omega)).trans
          (l.verified h2).2.2
      · rw [(h.leads v h2).1]; exact List.take_prefix _ _
  have len : ((s.rep v).log.take j).length = j := by simp; omega
  have here : s.Own (s.rep v).term j → (s.rep v).Past ⟨(s.rep v).term, j⟩ := by
    intro own
    have h1 : (s.rep v).log.take j = (s.led (s.rep v).term).take j := by
      have := List.prefix_iff_eq_take.1 pre; rw [len] at this; exact this
    have h2 : ending ((s.rep v).log.take j) = ⟨(s.rep v).term, j⟩ := by
      simp only [ending, len]; rw [h1, own.2.2]
    rw [← h2]
    exact .inl ⟨l.log.ending_mono h.capped (List.take_prefix _ _),
      l.disk.ending_mono h.capped held⟩
  generalize ha : (⟨(s.rep v).term, v, j, (s.rep v).inc, decide ((s.rep v).memory = .empty),
    s.certs.length⟩ : Ack V) = a
  have g : Adds s { s with acks := a :: s.acks } :=
    ⟨rfl, rfl, rfl, rfl, rfl, fun _ => id, fun _ => id, fun _ => List.mem_cons_of_mem _,
      fun _ => id, Nat.le_refl _⟩
  have full : a.empty = false → (s.rep v).memory = .whole ∨ (s.rep v).memory = .damaged := by
    subst ha; simp only
    cases h1 : (s.rep v).memory <;> simp [h1] at founded ⊢
  refine g.inv h (h.toWorld.goes g.goes (g.ruled h.toWorld) .same .same (.cons ?_) (.inl rfl)
    (fun _ => .inl) (fun _ => .inl) (fun _ => .inl) (fun _ => .inl) h.alone
    fun c hc e he _ => .inl ⟨hc, he⟩) ?_ (fun _ => .inl) (.inl (h.unheard v some founded))
  · intro he
    have mem := full he
    subst ha
    refine ⟨g.goes.told ⟨led, by have := pre.length_le; simp only; omega, Nat.le_refl _,
      fun e he _ => l.reqAt _ (h.won e he).req, fun i _ _ => l.born _ i⟩, ?_, ?_, ?_⟩
    · intro m hm k hk ht _
      have := (l.name m hm ht.symm k hk).1; simp only; omega
    · intro b hb hw lt _
      simp only at hw lt
      have key : s.Doomed b.req (s.rep v).term s.certs.length ∨ s.Dead b.req := by
        rcases Nat.lt_or_ge b.inc (s.rep v).life with h1 | h1
        · rcases l.old (l.sound mem) b hb hw h1 with h2 | h2 | h2 | h2 | h2
          · omega
          · omega
          · have := h2.term_le l.toShape; simp only at this; omega
          · exact .inl h2
          · exact .inr h2
        · have := (l.vote b hb hw h1).1; omega
      exact .inr (key.imp (g.goes.doomed h.toWorld (Nat.le_refl _) (Nat.le_refl _))
        (g.goes.dead _ (h.cast b hb).req))
    · exact fun f hf => l.reqAt f hf
  · intro u
    refine ⟨rfl, fun _ => .inl, fun _ => .inl, ?_, fun _ => .inl, (h.each u).born, rfl⟩
    intro a' ha' he
    rcases List.mem_cons.1 ha' with rfl | ha'
    · by_cases hu : v = u
      · subst hu
        have mem := full he
        subst ha
        exact .inr (.inr ⟨rfl, rfl, mem, here⟩)
      · subst ha; exact .inr (.inl hu)
    · exact .inl ha'

omit v in
/-- What a leader finds out holds of all that lead later terms already. -/
theorem after {c : Cert V C} (hc : Found s c) :
    ∀ n, ∀ e ∈ s.elections, e.req.term = n → c.term < n → s.Safe c e.req := by
  intro n
  induction n using Nat.strongRecOn with
  | ind n ih =>
    intro e he ht lt
    subst ht
    have we := h.won e he
    exact h.toWorld.core hc (h.asked _ we.req) we.cast we.elects (fun h1 => h1.2 e he rfl) lt
      (fun z hz _ hlt => h.safe z hz e he hlt)
      (fun e' he' h1 h2 => ih _ h2 e' he' rfl h1)

omit v in
theorem finds {c : Cert V C} (hc : Found s c) (no : c.no = s.certs.length)
    (founded : ∀ u, (s.rep u).memory = .founding → (s.rep u).log = []) :
    Inv initial { s with certs := c :: s.certs } := by
  have g : Adds s { s with certs := c :: s.certs } :=
    ⟨rfl, rfl, rfl, rfl, rfl, fun _ => id, fun _ => id, fun _ => id,
      fun _ => List.mem_cons_of_mem _, by simp⟩
  refine g.inv h (h.toWorld.goes g.goes (g.ruled h.toWorld) .same .same .same (.inl rfl)
    (fun _ => .inl) (fun _ => .inl) (fun _ => .inl) ?_ h.alone ?_)
    (fun u => Quiet.none h g u rfl rfl rfl rfl) (fun _ => .inl) (.inl founded)
  · intro c' hc'
    rcases List.mem_cons.1 hc' with rfl | hc'
    · exact .inr ⟨by simp [no], g.goes.found h.toWorld hc⟩
    · exact .inl hc'
  · intro c' hc' e he lt
    rcases List.mem_cons.1 hc' with rfl | hc'
    · exact .inr ((g.goes.safe hc).2 (h.after hc _ e he rfl lt))
    · exact .inl ⟨hc', he⟩

/-- What a leader finds out by acknowledgements of its term. -/
theorem finding {n : Nat} {G : V → Bool} {f : Finding V} (role : (s.rep v).role = .leader)
    (own : lastTerm ((s.rep v).log.take n) = (s.rep v).term) (long : n ≤ (s.rep v).log.length)
    (acked : ∀ u, G u = true → ∃ a ∈ s.acks,
      a.who = u ∧ a.term = (s.rep v).term ∧ n ≤ a.index ∧ a.empty = false)
    (commit : f = .commit → (members (s.rep v).log).quorum G)
    (vouch : ∀ u k, f = .vouch u k → k ≤ s.born (s.rep v).term n u ∧
      (members (s.rep v).log).blocked G) :
    Found s ⟨s.certs.length, (s.rep v).term, n, f, G, (s.rep v).log⟩ := by
  obtain ⟨h1, h2, h3, h4⟩ := h.leads v role
  refine { seen := h1 ▸ List.prefix_refl _, won := ?_, led := h2
           own := ⟨h.led_pos h2, h1 ▸ long, h1 ▸ own⟩, upto := long
           chain := h1 ▸ h.chain _, commit := commit, vouch := vouch, held := ?_ }
  · intro e he ht
    obtain ⟨tail, h5, -⟩ := (h.won e he).log
    simp only at ht ⊢
    rw [h1, ← ht, h5]; exact List.prefix_append _ _
  · intro w hw
    obtain ⟨a, ha, h5, h6, h7, h8⟩ := acked w hw
    exact ⟨a, ha, h8, h5, h6, h7, (h.told a ha h8).no⟩

theorem commits {n : Nat} {G : V → Bool} (role : (s.rep v).role = .leader)
    (own : lastTerm ((s.rep v).log.take n) = (s.rep v).term) (long : n ≤ (s.rep v).log.length)
    (quorum : (members (s.rep v).log).quorum G)
    (acked : ∀ u, G u = true → ∃ a ∈ s.acks,
      a.who = u ∧ a.term = (s.rep v).term ∧ n ≤ a.index ∧ a.empty = false) :
    Inv initial { s.put v { s.rep v with commit := max (s.rep v).commit n } with
      certs := ⟨s.certs.length, (s.rep v).term, n, .commit, G, (s.rep v).log⟩ :: s.certs } := by
  obtain ⟨h1, h2, h3, h4⟩ := h.leads v role
  have some : ∃ u, G u = true := by
    have l0 : [first initial] <+: (s.rep v).log := h.zero ▸ (h.each v).logFirst h3
    have h5 := (members_ne (h1 ▸ h.links _) l0 rfl).1
    obtain ⟨u, -, h6⟩ := quorum.1.blocks.some h5
    exact ⟨u, h6⟩
  obtain ⟨u, hu⟩ := some
  obtain ⟨a, ha, -, -, -, full⟩ := acked u hu
  have h' := h.finds (h.finding v (f := .commit) role own long acked (fun _ => quorum) (by simp))
    rfl (h.answered ha full)
  have l := h'.each v
  refine h'.calm v (r := { s.rep v with commit := max (s.rep v).commit n })
    (l.move h'.toWorld { l.toShape with commitLe := ?_, commit := ?_, settled := ?_ } rfl rfl rfl
      (Nat.le_refl _) (.inl rfl) (Nat.le_refl _) (fun _ => .inl rfl) id .inl id
      (fun h1 h2 => ⟨h2, .inl h1⟩) (fun _ => id) l.bare (fun _ _ => id) ?_)
    (fun h => ⟨h, rfl, rfl⟩) (fun h1 h2 => ⟨h1, h2⟩) (fun h1 h2 _ _ => ⟨h1, h2⟩)
  · exact Nat.max_le.2 ⟨l.commitLe, long⟩
  · intro h0
    simp only at h0 ⊢
    rcases Nat.le_total (s.rep v).commit n with h5 | h5
    · rw [Nat.max_eq_right h5]
      exact .inr ⟨_, List.mem_cons_self, rfl, by simp only; rw [h1]; exact List.prefix_refl _⟩
    · rw [Nat.max_eq_left h5] at h0 ⊢; exact l.commit h0
  · intro _
    simp only
    rcases Nat.le_total (s.rep v).commit n with h5 | h5
    · rw [Nat.max_eq_right h5]
      exact fun _ _ => ⟨_, List.mem_cons_self, rfl, Nat.le_refl _,
        by simp only; rw [h1]; exact List.prefix_refl _⟩
    · rw [Nat.max_eq_left h5]; exact l.settled role
  · intro hh
    obtain ⟨t', m⟩ := l.mends hh
    exact ⟨t', m.move rfl rfl rfl (Nat.le_refl _) (List.take_prefix _ _)⟩

theorem vouches {u : V} {k n : Nat} {B : V → Bool} (role : (s.rep v).role = .leader)
    (founded : (s.rep v).memory ≠ .founding)
    (own : lastTerm ((s.rep v).log.take n) = (s.rep v).term) (long : n ≤ (s.rep v).log.length)
    (since : k ≤ s.born (s.rep v).term n u) (blocks : (members (s.rep v).log).blocked B)
    (acked : ∀ w, B w = true → ∃ a ∈ s.acks,
      a.who = w ∧ a.term = (s.rep v).term ∧ n ≤ a.index ∧ a.empty = false) :
    Inv initial { s with certs :=
      ⟨s.certs.length, (s.rep v).term, n, .vouch u k, B, (s.rep v).log⟩ :: s.certs } := by
  obtain ⟨h1, h2, h3, h4⟩ := h.leads v role
  refine h.finds (h.finding v (f := .vouch u k) role own long acked (by simp) ?_) rfl
    (h.unheard v h3 founded)
  intro u' k' e
  simp only [Finding.vouch.injEq] at e
  obtain ⟨rfl, rfl⟩ := e
  exact ⟨since, blocks⟩

theorem snap {m : Snapshot V C} (role : (s.rep v).role = .leader)
    (founded : (s.rep v).memory ≠ .founding) (term : m.term = (s.rep v).term) {n : Nat}
    (some : 0 < n) (known : n ≤ (s.rep v).commit) (state : m.state = (s.rep v).log.take n) :
    Inv initial { s with snaps := m :: s.snaps } := by
  have l := h.each v
  obtain ⟨h1, h2, h3, h4⟩ := h.leads v role
  have g : Adds s { s with snaps := m :: s.snaps } :=
    ⟨rfl, rfl, rfl, rfl, rfl, fun _ => id, fun _ => id, fun _ => id, fun _ => id, Nat.le_refl _⟩
  refine g.inv h (h.toWorld.goes g.goes (g.ruled h.toWorld) .same .same .same (.inl rfl)
    (fun _ => .inl) (fun _ => .inl) ?_ (fun _ => .inl) h.alone
    fun c hc e he _ => .inl ⟨hc, he⟩) (fun u => Quiet.none h g u rfl rfl rfl rfl)
    (fun _ => .inl) (.inl (h.unheard v h3 founded))
  intro m' hm'
  rcases List.mem_cons.1 hm' with rfl | hm'
  · refine .inr ⟨term ▸ h2, ?_, ?_, ?_⟩
    · rw [state]; intro h5
      have := congrArg List.length h5
      have := List.length_pos_iff.2 h3
      simp only [List.length_take, List.length_nil] at *; omega
    · rw [state, term, ← h1]; exact List.take_prefix _ _
    · rw [state]
      exact (l.commit (by omega)).of_prefix
        (prefix_of_le (List.take_prefix _ _) (List.take_prefix _ _) (by simp; omega))
  · exact .inl hm'

end Inv
end Raft
