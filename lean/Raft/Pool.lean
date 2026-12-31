import Raft.Loss

/-! # Steps that send something, or by which a leader's log grows -/

set_option linter.unusedSectionVars false

namespace Raft
variable {V C : Type} [DecidableEq V] {initial : List V} {s s' : State V C}

/-- `s'` comes after `s`. -/
structure Goes (s s' : State V C) : Prop extends Grows s s' where
  zero : s'.led 0 = s.led 0
  tail : ∀ t, s.Led t → ∃ tail, s'.led t = s.led t ++ tail ∧ ∀ x ∈ tail, x.term = t
  newer : ∀ t i, (s.led t).length < i → i ≤ (s'.led t).length → ∀ q ∈ s.reqs, ∀ u,
    q.at_ u ≤ s'.born t i u
  over : ∀ q ∈ s.reqs, ¬ s.Live q → ¬ s'.Live q
  fresh : ∀ e ∈ s'.elections, e ∈ s.elections ∨ ¬ s.Led e.req.term

theorem State.Own.pos {t i : Nat} (h : s.Own t i) : 0 < i := by
  rcases Nat.eq_zero_or_pos i with rfl | h0
  · have := h.2.2; have := h.1; simp at *; omega
  · exact h0

namespace Goes
variable (g : Goes s s')
include g

theorem asked {q : Request V C} (hq : q ∈ s.reqs) (h : Asked s q) : Asked s' q where
  term := h.term
  log := g.fits h.log
  first := g.zero ▸ h.first
  self := h.self
  named := h.named
  born p e hp u := by
    have h1 := (h.log p e hp).length_le
    simp only [List.length_append, List.length_singleton] at h1
    rw [g.born _ _ (Nat.succ_pos _) h1]; exact h.born p e hp u
  order t i h0 hi := by
    rcases Nat.lt_or_ge (s.led t).length i with h1 | h1
    · exact .inl (g.newer t i h1 hi q hq)
    · rw [g.born t i h0 h1]; exact h.order t i h0 h1

theorem cast {b : Vote V C} (h : Cast s b) : Cast s' b := ⟨g.reqs _ h.req, h.at_, h.named, h.sound⟩

theorem told {a : Ack V} (h : Told s a) : Told s' a where
  led := g.isLed h.led
  index := Nat.le_trans h.index (g.led _).length_le
  no := Nat.le_trans h.no g.count
  won e he ht := by
    rcases g.fresh e he with he | he
    · exact h.won e he ht
    · exact (he (ht ▸ h.led)).elim
  born i h0 hi := by rw [g.born _ _ h0 (Nat.le_trans hi h.index)]; exact h.born i h0 hi

theorem sent (w : World initial s) {m : Append V C} (h : Sent s m)
    (acks : ∀ k, m.name = some k → ∀ a ∈ s'.acks, a ∉ s.acks → a.empty = false → a.who = m.to →
      a.term = m.term → a.inc + 1 < k → a.index ≤ m.prev + m.entries.length) : Sent s' m where
  led := g.isLed h.led
  own := g.own h.own
  entries := by rw [g.take h.own.2.1]; exact h.entries
  prevTerm := by
    rw [g.take (Nat.le_trans (Nat.le_add_right _ _) h.own.2.1)]; exact h.prevTerm
  commit h0 := by
    rw [g.take (Nat.le_trans h.short h.own.2.1)]; exact g.committed w (h.commit h0)
  settled := by
    rw [g.take (Nat.le_trans h.short h.own.2.1)]; exact g.settled w h.settled
  short := h.short
  acks k hk a ha he := by
    rcases Classical.em (a ∈ s.acks) with h1 | h1
    · exact h.acks k hk a h1 he
    · exact acks k hk a ha h1 he

theorem found (w : World initial s) {c : Cert V C} (h : Found s c) : Found s' c where
  seen := h.seen.trans (g.led _)
  won e he ht := by
    rcases g.fresh e he with he | he
    · exact h.won e he ht
    · exact (he (ht ▸ h.led)).elim
  led := g.isLed h.led
  own := g.own h.own
  upto := h.upto
  chain := g.chain w (Nat.le_refl _) h.chain
  commit := h.commit
  vouch u k hf := by
    rw [g.born _ _ h.own.pos h.own.2.1]; exact h.vouch u k hf
  held x hx := let ⟨a, ha, h1⟩ := h.held x hx; ⟨a, g.acks a ha, h1⟩

theorem won {e : Election V C} (he : e ∈ s.elections) (h : Won s e) : Won s' e where
  req := g.reqs _ h.req
  cast b hb := g.votes b (h.cast b hb)
  elects := h.elects
  over := g.over _ h.req h.over
  log := by
    obtain ⟨tail, h1, h2, h3⟩ := h.log
    obtain ⟨tail', h4, h5⟩ := g.tail e.req.term ⟨e, he, rfl⟩
    refine ⟨tail ++ tail', by rw [h4, h1, List.append_assoc], by simp [h2], ?_⟩
    intro x hx
    rcases List.mem_append.1 hx with hx | hx
    · exact h3 x hx
    · exact h5 x hx
  born i h0 hi u := by
    rcases Nat.lt_or_ge (s.led e.req.term).length i with h1 | h1
    · exact g.newer _ i h1 hi _ h.req u
    · rw [g.born _ _ (by omega) h1]; exact h.born i h0 h1 u

end Goes

/-- What has to hold of the new vote `b`, of a voter in its present
incarnation. -/
structure Voted (s s' : State V C) (b : Vote V C) : Prop where
  cast : Cast s' b
  present : ∀ b' ∈ s.votes, b'.voter = b.voter → b'.inc ≤ b.inc
  same : ∀ b' ∈ s.votes, b'.voter = b.voter → b'.req.term = b.req.term → b'.inc = b.inc →
    b'.req = b.req
  older : ∀ b' ∈ s.votes, b'.voter = b.voter → b'.req.term = b.req.term → b'.inc < b.inc →
    b.hurt = false →
    b'.req = b.req ∨ s'.Doomed b'.req b'.req.term s'.certs.length ∨ s'.Dead b'.req
  rel : ∀ a ∈ s.acks, a.empty = false → s.Own a.term a.index → b.voter = a.who →
    a.term < b.req.term → (b.hurt = false ∨ b.inc ≤ a.inc) →
    Mark.mk a.term a.index ≤ ending b.req.log ∨ s'.Doomed b.req a.term a.no ∨ s'.Dead b.req

/-- What has to hold of the new acknowledgement `a`. -/
structure Acked (s s' : State V C) (a : Ack V) : Prop where
  told : Told s' a
  sent : ∀ m ∈ s.apps, ∀ k, m.name = some k → a.who = m.to → a.term = m.term → ¬ a.inc + 1 < k
  rel : ∀ b ∈ s.votes, b.voter = a.who → a.term < b.req.term →
    (b.hurt = false ∨ b.inc ≤ a.inc) →
    Mark.mk a.term a.index ≤ ending b.req.log ∨ s'.Doomed b.req a.term a.no ∨ s'.Dead b.req
  invites : ∀ f ∈ s.reqs, f.at_ a.who ≤ a.inc

/-- What has to hold of the new request `q`. -/
structure Stood (s s' : State V C) (q : Request V C) : Prop where
  asked : Asked s' q
  key : ∀ q' ∈ s.reqs, q'.who = q.who → q'.term = q.term → q'.inc ≠ q.inc
  last : ∀ q' ∈ s.reqs, ∀ u, q'.at_ u ≤ q.at_ u
  invites : q.founding = true → (∀ q' ∈ s.reqs, s'.Dead q' ∨ q'.term < q.term) ∧
    ∀ a ∈ s'.acks, a.empty = false → q.at_ a.who ≤ a.inc

/-- `l'` is `l`, or that and one more, of which `P` holds. -/
def More {α : Type} (l l' : List α) (P : α → Prop) : Prop := l' = l ∨ ∃ x, l' = x :: l ∧ P x

theorem More.same {α : Type} {l : List α} {P : α → Prop} : More l l P := .inl rfl
theorem More.cons {α : Type} {l : List α} {x : α} {P : α → Prop} (h : P x) : More l (x :: l) P :=
  .inr ⟨x, rfl, h⟩

theorem More.cases {α : Type} {l l' : List α} {P : α → Prop} (m : More l l' P) {x : α}
    (h : x ∈ l') : x ∈ l ∨ P x := by
  rcases m with rfl | ⟨y, rfl, hy⟩
  · exact .inl h
  · rcases List.mem_cons.1 h with rfl | h
    · exact .inr hy
    · exact .inl h

/-- What holds of a state holds of the next, if it holds of what is new. -/
theorem World.goes (w : World initial s) (g : Goes s s') (ruled : Ruled initial s')
    (reqs : More s.reqs s'.reqs (Stood s s'))
    (votes : More s.votes s'.votes (Voted s s'))
    (acks : More s.acks s'.acks fun a => a.empty = false → Acked s s' a)
    (apart : s'.votes = s.votes ∨ s'.acks = s.acks)
    (won : ∀ e ∈ s'.elections, e ∈ s.elections ∨ Won s' e)
    (sent : ∀ m ∈ s'.apps, m ∈ s.apps ∨ Sent s' m)
    (snaps : ∀ m ∈ s'.snaps, m ∈ s.snaps ∨
      (s'.Led m.term ∧ m.state ≠ [] ∧ m.state <+: s'.led m.term ∧ s'.Committed m.state))
    (certs : ∀ c ∈ s'.certs, c ∈ s.certs ∨ (c.no < s'.certs.length ∧ Found s' c))
    (alone : ∀ v, (s'.rep v).memory = .founding → (s'.rep v).log ≠ [] →
      ∀ u, u ≠ v → (s'.rep u).log = [] ∧ (s'.rep u).disk = [])
    (safe : ∀ c ∈ s'.certs, ∀ e ∈ s'.elections, c.term < e.req.term →
      (c ∈ s.certs ∧ e ∈ s.elections) ∨ s'.Safe c e.req) : World initial s' where
  toRuled := ruled
  won e he := (won e he).elim (fun h => g.won h (w.won e h)) id
  asked q hq := (reqs.cases hq).elim (fun h => g.asked h (w.asked q h)) (·.asked)
  key := by
    rcases reqs with h | ⟨x, h, hx⟩ <;> rw [h]
    · exact w.key
    · intro q hq q' hq' h1 h2 h3
      rcases List.mem_cons.1 hq with rfl | k <;> rcases List.mem_cons.1 hq' with rfl | k'
      · rfl
      · exact (hx.key q' k' h1.symm h2.symm h3.symm).elim
      · exact (hx.key q k h1 h2 h3).elim
      · exact w.key q k q' k' h1 h2 h3
  order := by
    rcases reqs with h | ⟨x, h, hx⟩ <;> rw [h]
    · exact w.order
    · intro q hq q' hq'
      rcases List.mem_cons.1 hq with rfl | k <;> rcases List.mem_cons.1 hq' with rfl | k'
      · exact .inl fun _ => Nat.le_refl _
      · exact .inr (hx.last q' k')
      · exact .inl (hx.last q k)
      · exact w.order q k q' k'
  cast b hb := (votes.cases hb).elim (fun h => g.cast (w.cast b h)) (·.cast)
  told a ha he := (acks.cases ha).elim (fun h => g.told (w.told a h he)) (fun h => (h he).told)
  sent m hm := by
    rcases sent m hm with h | h
    · refine g.sent w (w.sent m h) ?_
      intro k hk a ha hn he h1 h2 h3
      exact (((acks.cases ha).resolve_left hn he).sent m h k hk h1 h2 h3).elim
    · exact h
  snaps m hm := by
    rcases snaps m hm with h | h
    · obtain ⟨h1, h2, h3, h4⟩ := w.snaps m h
      exact ⟨g.isLed h1, h2, h3.trans (g.led _), g.committed w h4⟩
    · exact h
  certNo c hc := by
    rcases certs c hc with h | h
    · exact Nat.lt_of_lt_of_le (w.certNo c h) g.count
    · exact h.1
  found c hc := (certs c hc).elim (fun h => g.found w (w.found c h)) (·.2)
  same := by
    rcases votes with h | ⟨x, h, hx⟩ <;> rw [h]
    · exact w.same
    · intro b hb b' hb' h1 h2 h3
      rcases List.mem_cons.1 hb with rfl | k <;> rcases List.mem_cons.1 hb' with rfl | k'
      · rfl
      · exact (hx.same b' k' h1.symm h2.symm h3.symm).symm
      · exact hx.same b k h1 h2 h3
      · exact w.same b k b' k' h1 h2 h3
  older := by
    rcases votes with h | ⟨x, h, hx⟩ <;> rw [h]
    · exact fun b hb b' hb' h1 h2 h3 h4 => (w.older b hb b' hb' h1 h2 h3 h4).imp id
        (.imp (g.doomed w (Nat.le_refl _) g.count) (g.dead _ (w.cast b hb).req))
    · intro b hb b' hb' h1 h2 h3 h4
      rcases List.mem_cons.1 hb with rfl | k <;> rcases List.mem_cons.1 hb' with rfl | k'
      · exact (Nat.lt_irrefl _ h3).elim
      · have := hx.present b' k' h1.symm; omega
      · exact hx.older b k h1 h2 h3 h4
      · exact (w.older b k b' k' h1 h2 h3 h4).imp id
          (.imp (g.doomed w (Nat.le_refl _) g.count) (g.dead _ (w.cast b k).req))
  rel := by
    intro a ha he ho b hb h1 h2 h3
    rcases Classical.em (a ∈ s.acks) with ha' | ha'
    · have ho := g.own_back (w.told a ha' he).index ho
      rcases votes.cases hb with hb' | hb'
      · exact (w.rel a ha' he ho b hb' h1 h2 h3).imp id
          (.imp (g.doomed w (Nat.le_refl _) (Nat.le_refl _)) (g.dead _ (w.cast b hb').req))
      · exact hb'.rel a ha' he ho h1 h2 h3
    · have hx := (acks.cases ha).resolve_left ha' he
      rcases Classical.em (b ∈ s.votes) with hb' | hb'
      · exact hx.rel b hb' h1 h2 h3
      · rcases apart with h | h
        · rw [h] at hb; exact absurd hb hb'
        · rw [h] at ha; exact absurd ha ha'
  invites := by
    have key : ∀ f ∈ s.reqs, f.founding = true → ∀ a ∈ s'.acks, a.empty = false →
        f.at_ a.who ≤ a.inc := by
      intro f hf h1 a ha he
      rcases acks.cases ha with h | h
      · exact (w.invites f hf h1).2 a h he
      · exact (h he).invites f hf
    intro f hf h1
    rcases reqs with h | ⟨x, h, hx⟩ <;> rw [h] at hf ⊢
    · exact ⟨fun q hq h2 => ((w.invites f hf h1).1 q hq h2).imp (g.dead q hq) id, key f hf h1⟩
    · rcases List.mem_cons.1 hf with rfl | k
      · refine ⟨fun q hq h2 => ?_, (hx.invites h1).2⟩
        rcases List.mem_cons.1 hq with rfl | hq
        · obtain ⟨u, h2⟩ := h2; omega
        · exact (hx.invites h1).1 q hq
      · refine ⟨fun q hq h2 => ?_, key f k h1⟩
        rcases List.mem_cons.1 hq with rfl | hq
        · obtain ⟨u, h2⟩ := h2; have := hx.last f k u; omega
        · exact ((w.invites f k h1).1 q hq h2).imp (g.dead q hq) id
  alone := alone
  safe c hc e he lt := by
    rcases safe c hc e he lt with ⟨h1, h2⟩ | h
    · exact (g.safe (w.found c h1)).2 (w.safe c h1 e h2 lt)
    · exact h

end Raft
