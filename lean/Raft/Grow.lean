import Raft.Core

/-! # What stays so as messages are added and leaders' logs grow -/

set_option linter.unusedSectionVars false

namespace Raft
variable {V C : Type} [DecidableEq V]

/-- `s'` has all that `s` has. -/
structure Grows (s s' : State V C) : Prop where
  led : ∀ t, s.led t <+: s'.led t
  born : ∀ t i, 0 < i → i ≤ (s.led t).length → s'.born t i = s.born t i
  reqs : ∀ q ∈ s.reqs, q ∈ s'.reqs
  votes : ∀ b ∈ s.votes, b ∈ s'.votes
  acks : ∀ a ∈ s.acks, a ∈ s'.acks
  certs : ∀ c ∈ s.certs, c ∈ s'.certs
  count : s.certs.length ≤ s'.certs.length
  elections : ∀ e ∈ s.elections, e ∈ s'.elections
  dead : ∀ q ∈ s.reqs, s.Dead q → s'.Dead q

variable {initial : List V} {s s' : State V C}

theorem take_of_prefix {α : Type} {l l' : List α} {n : Nat} (h : l <+: l') (hn : n ≤ l.length) :
    l'.take n = l.take n := by
  obtain ⟨t, rfl⟩ := h
  exact List.take_append_of_le_length hn

namespace Grows
variable (g : Grows s s')
include g

theorem isLed {t : Nat} (h : s.Led t) : s'.Led t :=
  let ⟨e, he, ht⟩ := h; ⟨e, g.elections e he, ht⟩

theorem take {t n : Nat} (h : n ≤ (s.led t).length) : (s'.led t).take n = (s.led t).take n :=
  take_of_prefix (g.led t) h

theorem own {t i : Nat} (h : s.Own t i) : s'.Own t i :=
  ⟨h.1, Nat.le_trans h.2.1 (g.led t).length_le, by rw [g.take h.2.1]; exact h.2.2⟩

theorem own_back {t i : Nat} (hi : i ≤ (s.led t).length) (h : s'.Own t i) : s.Own t i :=
  ⟨h.1, hi, by rw [← g.take hi]; exact h.2.2⟩

theorem safe {c : Cert V C} (hc : Found s c) {q : Request V C} : s'.Safe c q ↔ s.Safe c q := by
  unfold State.Safe
  split
  · rw [g.take hc.own.2.1]
  · exact Iff.rfl

theorem doomed (w : World initial s) {q : Request V C} {t t' n n' : Nat} (ht : t ≤ t')
    (hn : n ≤ n') (h : s.Doomed q t n) : s'.Doomed q t' n' := by
  obtain ⟨c, hc, h1, h2, h3, h4⟩ := h
  exact ⟨c, g.certs c hc, by omega, by omega, h3, fun h => h4 ((g.safe (w.found c hc)).1 h)⟩

theorem vouched {t n : Nat} {u : V} {k : Nat} (h : s.Vouched t n u k) : s'.Vouched t n u k :=
  let ⟨c, hc, h⟩ := h; ⟨c, g.certs c hc, h⟩

theorem committed (w : World initial s) {l : Log V C} (h : s.Committed l) : s'.Committed l := by
  rcases h with h | ⟨c, hc, h1, h2⟩
  · exact .inl (h.trans (g.led 0))
  · exact .inr ⟨c, g.certs c hc, h1, by rw [g.take (w.found c hc).own.2.1]; exact h2⟩

theorem settled (w : World initial s) {t : Nat} {l : Log V C} (h : s.Settled t l) :
    s'.Settled t l := by
  intro h0 h1
  obtain ⟨c, hc, h2, h3, h4⟩ := h h0 h1
  exact ⟨c, g.certs c hc, h2, h3, by rw [g.take (w.found c hc).own.2.1]; exact h4⟩

theorem chain (w : World initial s) {n n' : Nat} (hn : n ≤ n') {l : Log V C} (h : s.Chain n l) :
    s'.Chain n' l := by
  intro p x q y hp hx hy
  obtain ⟨c, hc, h1, h2, h3, h4⟩ := h p x q y hp hx hy
  exact ⟨c, g.certs c hc, by omega, h2, h3, by rw [g.take (w.found c hc).own.2.1]; exact h4⟩

theorem fits {l : Log V C} (h : Fits s.led l) : Fits s'.led l := h.mono g.led

end Grows

/-- What is new in `s'` is not about `u`, which is `r`, or says no more than
what `r` recalls. -/
structure Quiet (s s' : State V C) (u : V) (r : Replica V C) : Prop where
  zero : s'.led 0 = s.led 0
  reqs : ∀ q ∈ s'.reqs, q ∈ s.reqs ∨ (q.at_ u = r.inc ∧ (q.who = u → q.term ≤ r.term))
  votes : ∀ b ∈ s'.votes, b ∈ s.votes ∨ b.voter ≠ u ∨
    (b.inc = r.inc ∧ b.req.term = r.term ∧ r.voted = some (b.req.who, b.req.inc))
  acks : ∀ a ∈ s'.acks, a.empty = false → a ∈ s.acks ∨ a.who ≠ u ∨
    (a.inc = r.inc ∧ a.term = r.term ∧ (r.memory = .whole ∨ r.memory = .damaged) ∧
      (s'.Own a.term a.index → r.Past ⟨a.term, a.index⟩))
  asks : ∀ j, (u, j) ∈ s'.asks → (u, j) ∈ s.asks ∨ j = r.inc
  born : ∀ t i, s'.born t i u ≤ r.inc
  sown : s'.sown = s.sown

/-- What holds of a replica goes on to hold as others go on. -/
theorem Local.grow {u : V} {r : Replica V C} (h : Local s u r) (w : World initial s)
    (g : Grows s s') (n : Quiet s s' u r)
    (lead : r.role = .leader → s'.led r.term = s.led r.term)
    (name : ∀ m ∈ s'.apps, m.to = u → ∀ k, m.name = some k → k ≤ r.inc + 1 ∧
      (m.whole = true → r.inc = k →
        r.vetted = true ∨ s'.Vouched m.term (m.prev + m.entries.length) u k))
    (founds : r.memory = .founding → r.log ≠ [] →
      s'.sown = false ∧ s'.apps = [] ∧ s'.snaps = [] ∧ s'.certs = [] ∧
      (∀ a ∈ s'.acks, a.empty = true) ∧ ∀ q ∈ s'.reqs, s'.Dead q ∨ q.term ≤ r.term) :
    Local s' u r where
  log := g.fits h.log
  disk := g.fits h.disk
  logTerm := h.logTerm
  diskTerm := h.diskTerm
  endedTerm := h.endedTerm
  logFirst hn := n.zero ▸ h.logFirst hn
  diskFirst hn := n.zero ▸ h.diskFirst hn
  lead hr := by
    obtain ⟨h1, e, he, h2⟩ := h.lead hr
    exact ⟨h1.trans (lead hr).symm, e, g.elections e he, h2⟩
  stood hr := let ⟨q, hq, h1⟩ := h.stood hr; ⟨q, g.reqs q hq, h1⟩
  verified hv := let ⟨h1, h2, h3⟩ := h.verified hv; ⟨g.isLed h1, h2, h3.trans (g.led _)⟩
  life := h.life
  loss := h.loss
  commitLe := h.commitLe
  commit hc := g.committed w (h.commit hc)
  settled hr := g.settled w (h.settled hr)
  sound := h.sound
  reqAt q hq := by
    rcases n.reqs q hq with hq | hq
    · exact h.reqAt q hq
    · exact Nat.le_of_eq hq.1
  reqTerm q hq hw := by
    rcases n.reqs q hq with hq | hq
    · exact h.reqTerm q hq hw
    · exact fun _ => hq.2 hw
  born := n.born
  voteInc b hb hv := by
    rcases n.votes b hb with hb | hb | hb
    · exact h.voteInc b hb hv
    · exact absurd hv hb
    · exact Nat.le_of_eq hb.1
  vote b hb hv hi := by
    rcases n.votes b hb with hb | hb | hb
    · exact h.vote b hb hv hi
    · exact absurd hv hb
    · exact ⟨Nat.le_of_eq hb.2.1, fun _ => hb.2.2⟩
  ackInc a ha he hw := by
    rcases n.acks a ha he with ha | ha | ha
    · exact h.ackInc a ha he hw
    · exact absurd hw ha
    · exact Nat.le_of_eq ha.1
  ackLoss a ha he hw hi := by
    rcases n.acks a ha he with ha | ha | ha
    · exact h.ackLoss a ha he hw hi
    · exact absurd hw ha
    · have := h.loss; omega
  ackLife a ha he hw hi := by
    rcases n.acks a ha he with ha | ha | ha
    · exact h.ackLife a ha he hw hi
    · exact absurd hw ha
    · exact h.sound ha.2.2.1
  name := name
  asked j hj := by
    rcases n.asks j hj with hj | hj
    · exact h.asked j hj
    · exact ⟨Nat.le_of_eq hj, fun _ => by omega⟩
  ackTerm hv a ha he hw := by
    rcases n.acks a ha he with ha | ha | ha
    · exact h.ackTerm hv a ha he hw
    · exact absurd hw ha
    · exact Nat.le_of_eq ha.2.1
  past a ha he hw ho := by
    rcases n.acks a ha he with ha | ha | ha
    · exact h.past a ha he hw (g.own_back (w.told a ha he).index ho)
    · exact absurd hw ha
    · exact fun _ => ha.2.2.2 ho
  old hr b hb hv hi := by
    rcases n.votes b hb with hb | hb | hb
    · rcases h.old hr b hb hv hi with h1 | h1 | h1 | h1 | h1
      · exact .inl h1
      · exact .inr (.inl h1)
      · exact .inr (.inr (.inl h1))
      · exact .inr (.inr (.inr (.inl (g.doomed w (Nat.le_refl _) g.count h1))))
      · exact .inr (.inr (.inr (.inr (g.dead _ (w.cast b hb).req h1))))
    · exact absurd hv hb
    · have := h.life; have := h.loss; omega
  mends hh := by
    obtain ⟨t, m⟩ := h.mends hh
    have old : ∀ a ∈ s'.acks, a.empty = false → a.who = u → a.inc < r.loss → a ∈ s.acks := by
      intro a ha he hw hi
      rcases n.acks a ha he with ha | ha | ha
      · exact ha
      · exact absurd hw ha
      · have := h.loss; omega
    refine ⟨t, g.own m.own, m.term, by rw [g.take m.own.2.1]; exact m.log, ?_, ?_, ?_, ?_⟩
    · intro a ha he hw hi
      exact m.acks a (old a ha he hw hi) he hw hi
    · intro hv a ha he hw hi
      exact m.vetted hv a (old a ha he hw hi) he hw hi
    · intro hv b hb hw hi
      rcases n.votes b hb with hb | hb | hb
      · exact (m.votes hv b hb hw hi).imp id
          (.imp (g.doomed w (Nat.le_refl _) g.count) (g.dead _ (w.cast b hb).req))
      · exact absurd hw hb
      · have := h.life; have := h.loss; omega
    · intro hv; obtain ⟨k, hk, h1⟩ := m.vouched hv; exact ⟨k, hk, g.vouched h1⟩
  clean hm := by
    rw [n.sown] at hm
    refine ⟨fun a ha he hw => ?_, ?_⟩
    · rcases n.acks a ha he with ha | ha | ha
      · exact (h.clean hm).1 a ha he hw
      · exact absurd hw ha
      · rcases hm with hm | hm <;> rcases ha.2.2.1 with h1 | h1 <;> simp [h1] at hm
    · intro q hq hl
      rcases n.reqs q hq with hq | hq
      · exact g.dead q hq ((h.clean hm).2 q hq hl)
      · have := h.life; have := h.loss; omega
  bare := h.bare
  founds := founds

/-! ## A step of one replica that sends nothing -/

theorem live_of_put {v : V} {r : Replica V C}
    (live : r.role = .candidate → (s.rep v).role = .candidate ∧ (s.rep v).term = r.term ∧
      (s.rep v).inc = r.inc) {q : Request V C} (h : (s.put v r).Live q) : s.Live q := by
  unfold State.Live State.put at *
  simp only at h
  split at h
  · next hw =>
    rw [hw]; have := live h.1
    exact ⟨this.1, this.2.1.trans h.2.1, this.2.2.trans h.2.2⟩
  · exact h

theorem Grows.put {v : V} {r : Replica V C}
    (live : r.role = .candidate → (s.rep v).role = .candidate ∧ (s.rep v).term = r.term ∧
      (s.rep v).inc = r.inc) : Grows s (s.put v r) where
  led _ := List.prefix_refl _
  born _ _ _ _ := rfl
  reqs _ := id
  votes _ := id
  acks _ := id
  certs _ := id
  count := Nat.le_refl _
  elections _ := id
  dead _ _ h := ⟨fun h' => h.1 (live_of_put live h'), h.2⟩

theorem State.put_same (s : State V C) (v : V) (r : Replica V C) : (s.put v r).rep v = r := by
  simp [State.put]

theorem State.put_other (s : State V C) {v u : V} (r : Replica V C) (h : u ≠ v) :
    (s.put v r).rep u = s.rep u := by simp [State.put, h]

/-- What holds of messages and leaders does not turn on the replicas, but for
who may still win. -/
theorem World.put (w : World initial s) {v : V} {r : Replica V C}
    (live : r.role = .candidate → (s.rep v).role = .candidate ∧ (s.rep v).term = r.term ∧
      (s.rep v).inc = r.inc)
    (alone : ∀ u, ((s.put v r).rep u).memory = .founding → ((s.put v r).rep u).log ≠ [] →
      ∀ u', u' ≠ u → ((s.put v r).rep u').log = [] ∧ ((s.put v r).rep u').disk = []) :
    World initial (s.put v r) := by
  have g := Grows.put live
  exact {
    zero := w.zero, fits := w.fits, capped := w.capped, led := w.led, firsts := w.firsts
    chain := w.chain, links := w.links, one := w.one
    won := fun e he =>
      let h := w.won e he
      ⟨h.req, h.cast, h.elects, fun hl => h.over (live_of_put live hl), h.log, h.born⟩
    asked := fun q hq => let h := w.asked q hq; ⟨h.term, h.log, h.first, h.self, h.named, h.born, h.order⟩
    key := w.key, order := w.order
    cast := fun b hb => let h := w.cast b hb; ⟨h.req, h.at_, h.named, h.sound⟩
    told := fun a ha he => let h := w.told a ha he; ⟨h.led, h.index, h.no, h.won, h.born⟩
    sent := fun m hm => let h := w.sent m hm; ⟨h.led, h.pos, h.long, h.own, h.entries, h.prevTerm, h.commit, h.settled, h.short, h.acks⟩
    snaps := w.snaps, certNo := w.certNo
    found := fun c hc =>
      let h := w.found c hc
      ⟨h.seen, h.won, h.led, h.own, h.upto, h.chain, h.commit, h.vouch, h.held⟩
    same := w.same
    older := fun b hb b' hb' h1 h2 h3 h4 => (w.older b hb b' hb' h1 h2 h3 h4).imp id
      (.imp id (g.dead _ (w.cast b hb).req))
    rel := fun a ha h1 h2 b hb h3 h4 h5 => (w.rel a ha h1 h2 b hb h3 h4 h5).imp id
      (.imp id (g.dead _ (w.cast b hb).req))
    invites := fun f hf h => ⟨fun q hq h' => ((w.invites f hf h).1 q hq h').imp (g.dead q hq) id,
      (w.invites f hf h).2⟩
    alone := alone
    safe := w.safe }

/-- A state goes on to be sound if one replica changes soundly. -/
theorem Inv.put (h : Inv initial s) {v : V} {r : Replica V C} (loc : Local s v r)
    (live : r.role = .candidate → (s.rep v).role = .candidate ∧ (s.rep v).term = r.term ∧
      (s.rep v).inc = r.inc)
    (alone : r.memory = .founding → r.log ≠ [] →
      ∀ u, u ≠ v → (s.rep u).log = [] ∧ (s.rep u).disk = [])
    (other : ∀ u, u ≠ v → (s.rep u).memory = .founding → (s.rep u).log ≠ [] →
      r.log = [] ∧ r.disk = []) : Inv initial (s.put v r) := by
  have g := Grows.put live
  refine { toWorld := h.toWorld.put live ?_, each := ?_ }
  · intro u hu hl u' hne
    by_cases huv : u = v
    · subst huv
      rw [State.put_same] at hu hl
      rw [State.put_other _ _ hne]
      exact alone hu hl u' hne
    · rw [State.put_other _ _ huv] at hu hl
      by_cases h' : u' = v
      · subst h'; rw [State.put_same]; exact other u huv hu hl
      · rw [State.put_other _ _ h']; exact h.alone u hu hl u' hne
  · have key : ∀ u r', Local s u r' → Local (s.put v r) u r' := fun u r' l =>
      l.grow h.toWorld g
        ⟨rfl, fun _ => .inl, fun _ => .inl, fun _ h _ => .inl h, fun _ => .inl, l.born, rfl⟩
        (fun _ => rfl) l.name fun h1 h2 =>
          let ⟨a, b, c, d, e, f⟩ := l.founds h1 h2
          ⟨a, b, c, d, e, fun q hq => (f q hq).imp (g.dead q hq) id⟩
    intro u
    by_cases huv : u = v
    · subst huv; rw [State.put_same]; exact key _ _ loc
    · rw [State.put_other _ _ huv]; exact key _ _ (h.each u)

end Raft
