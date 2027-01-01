import Raft.Since

/-!
# What the fast path asks of the rest

- A log never ends among the writes that a new leader took back
  (`Firm.sealed`).
- A vote that a replica cast before it acknowledged a leader of an earlier term
  elects nobody (`Firm.early`).
- One that is whole after it lost something has all that the leader it
  acknowledged before had, when that one heard of the loss, or follows a later
  one (`Firm.whole`).
-/

set_option linter.unusedSectionVars false

namespace Raft
variable {V C : Type} [DecidableEq V] {initial : List V} {s s' : State V C}

/-- The leader of `t` sent `v` its log up to `n`, once it knew of an incarnation
after `k`. -/
def State.Brought (s : State V C) (v : V) (t k n : Nat) : Prop :=
  ∃ m ∈ s.apps, m.to = v ∧ m.term = t ∧ (∃ j, m.name = some j ∧ k < j) ∧
    m.whole = true ∧ m.prev + m.entries.length = n

/-- What `P` reaches is of a later term than `t`, or all that its leader sent
`v` once it knew of an incarnation after `k`. -/
def State.Regains (s : State V C) (v : V) (t k : Nat) (P : Mark → Prop) : Prop :=
  P ⟨t + 1, 0⟩ ∨ ∃ n, s.Brought v t k n ∧ P ⟨t, n⟩

theorem State.Regains.imp {v : V} {t k : Nat} {P P' : Mark → Prop} (r : s.Regains v t k P)
    (apps : ∀ m ∈ s.apps, m ∈ s'.apps) (h : ∀ m, P m → P' m) : s'.Regains v t k P' :=
  Or.imp (h _) (fun ⟨n, ⟨m, hm, h1⟩, h2⟩ => ⟨n, ⟨m, apps m hm, h1⟩, h _ h2⟩) r

structure Firm (s : State V C) : Prop where
  blank : ∀ t, s.Led t → ⟨t, .blank⟩ ∈ s.led t
  trunk : ∀ e ∈ s.elections, e.req.log ++ e.back <+: s.led e.req.term ∧
    ∀ x ∈ e.back, ∃ c, x.payload = .command c
  sealed : ∀ v, Sealed (s.rep v).log ∧ Sealed (s.rep v).disk
  reqs : ∀ q ∈ s.reqs, Sealed q.log
  apps : ∀ m ∈ s.apps, Sealed ((s.led m.term).take (m.prev + m.entries.length))
  snaps : ∀ m ∈ s.snaps, Sealed m.state
  loss : ∀ b ∈ s.votes, b.loss ≤ (s.rep b.voter).loss ∧ b.loss ≤ b.inc
  early : ∀ a ∈ s.acks, a.empty = false → ∀ b ∈ s.votes, b.voter = a.who → a.term < b.req.term →
    b.inc < a.inc → s.Doomed b.req a.term a.no ∨ s.Dead b.req
  heals : ∀ v, 0 < (s.rep v).healing → ∀ a ∈ s.acks, a.empty = false → a.who = v →
    a.inc < (s.rep v).loss → a.term = lastTerm ((s.rep v).log.take (s.rep v).healing) →
    s.Brought v a.term a.inc (s.rep v).healing
  whole : ∀ v, (s.rep v).memory = .whole → ∀ a ∈ s.acks, a.empty = false → a.who = v →
    a.inc < (s.rep v).loss → s.Regains v a.term a.inc (s.rep v).Past
  votes : ∀ b ∈ s.votes, b.hurt = false → ∀ a ∈ s.acks, a.empty = false → a.who = b.voter →
    a.inc < b.loss → s.Regains b.voter a.term a.inc (· ≤ ending b.req.log)

theorem Sealed.first : Sealed [first initial (C := C)] := .inl rfl
theorem Sealed.nil : Sealed ([] : Log V C) := .inl rfl

theorem State.put_all {P : Replica V C → Prop} {v : V} {r : Replica V C} (h : ∀ u, P (s.rep u))
    (hr : P r) (u : V) : P ((s.put v r).rep u) := by
  by_cases hu : u = v
  · subst hu; rw [s.put_same]; exact hr
  · rw [s.put_other _ hu]; exact h u

variable [DecidableEq C]

theorem Firm.start (known : V → Bool) : Firm (State.start initial known : State V C) where
  blank t := by rintro ⟨e, he, -⟩; simp [State.start] at he
  trunk := by simp [State.start]
  sealed _ := ⟨.nil, .nil⟩
  reqs := by simp [State.start]
  apps := by simp [State.start]
  snaps := by simp [State.start]
  loss := by simp [State.start]
  early := by simp [State.start]
  heals := by simp [State.start]
  whole := by simp [State.start]
  votes := by simp [State.start]

namespace Firm
variable (f : Firm s) (h : Inv initial s) (h' : Inv initial s') (st : Step initial s s')
include f h h' st

/-- The leader's log holds its blank. -/
theorem lead {v : V} (role : (s.rep v).role = .leader) :
    ⟨(s.rep v).term, .blank⟩ ∈ (s.rep v).log := by
  rw [(h.leads v role).1]; exact f.blank _ (h.leads v role).2.1

theorem step_blank : ∀ t, s'.Led t → ⟨t, .blank⟩ ∈ s'.led t := by
  have g := st.since h
  have old : ∀ t, s.Led t → ⟨t, .blank⟩ ∈ s'.led t := fun t ht =>
    (g.led t).subset (f.blank t ht)
  cases st
  case elect v r bs back writes sent who role term inc cast won =>
    rintro t ⟨e, he, ht⟩
    rcases List.mem_cons.1 he with rfl | he
    · simp only at ht; subst ht
      simp [State.leads]
    · exact old t ⟨e, he, ht⟩
  all_goals exact old

theorem step_trunk : ∀ e ∈ s'.elections, e.req.log ++ e.back <+: s'.led e.req.term ∧
    ∀ x ∈ e.back, ∃ c, x.payload = .command c := by
  have g := st.since h
  have old : ∀ e ∈ s.elections, e.req.log ++ e.back <+: s'.led e.req.term ∧
      ∀ x ∈ e.back, ∃ c, x.payload = .command c := fun e he =>
    ⟨(f.trunk e he).1.trans (g.led _), (f.trunk e he).2⟩
  cases st
  case elect v r bs back writes sent who role term inc cast won =>
    intro e he
    rcases List.mem_cons.1 he with rfl | he
    · refine ⟨?_, fun x hx => (writes x hx).2⟩
      obtain ⟨q, hq, h1, h2, h3, h4⟩ := (h.each v).stood role
      have : q = r := h.key q hq r sent (h1.trans who.symm) (h2.trans term) (h3.trans inc)
      subst this
      simp only [State.leads, ite_true]
      rw [h4, ← List.append_assoc]; exact List.prefix_append _ _
    · exact old e he
  all_goals exact old

theorem step_sealed : ∀ v, Sealed (s'.rep v).log ∧ Sealed (s'.rep v).disk := by
  have g := f.sealed
  have all : ∀ {v : V} {r : Replica V C}, Sealed r.log ∧ Sealed r.disk →
      ∀ u, Sealed ((s.put v r).rep u).log ∧ Sealed ((s.put v r).rep u).disk :=
    fun hr => State.put_all (P := fun r => Sealed r.log ∧ Sealed r.disk) g hr
  cases st with
  | found v u seedless => exact all ⟨.first, (g v).2⟩
  | sprout v start once bare _ => exact all ⟨.first, .first⟩
  | elect v r bs back writes sent who role term inc cast won =>
    refine all ⟨.inr ?_, (g v).2⟩
    simp only [← List.append_assoc, lastTerm_concat]; simp
  | extend v e role term change =>
    refine all ⟨.inr ?_, (g v).2⟩
    simp only [lastTerm_concat]; rw [term]
    exact List.mem_append_left _ (f.lead h h' (.extend v e role term change) role)
  | take v m sent to term prev prevTerm keeps later =>
    refine all ⟨?_, (g v).2⟩
    have h1 := graft_sent h.toWorld (h.each v).toShape (h.sent m sent) term prev prevTerm
    simp only [Replica.takes]; rw [h1]; split
    · exact (g v).1
    · rw [← term]; exact f.apps m sent
  | sync v => exact all ⟨(g v).1, (g v).1⟩
  | land v n sealed => exact all ⟨(g v).1, sealed⟩
  | install v m sent term => exact all ⟨f.snaps m sent, f.snaps m sent⟩
  | crash v c known held => exact all ⟨(g v).2, (g v).2⟩
  | damage v n j c fresh known held sealed => exact all ⟨sealed, sealed⟩
  | wipe v n j c t fresh known held sealed term => exact all ⟨sealed, sealed⟩
  | drop v j fresh => exact all ⟨.nil, .nil⟩
  | send => exact g
  | ack => exact g
  | vouch => exact g
  | snap => exact g
  | ask => exact g
  | _ => exact all (g _)

theorem step_reqs : ∀ q ∈ s'.reqs, Sealed q.log := by
  cases st
  case stand v r term who inc log founding at_ named self some regained whole =>
    intro q hq
    rcases List.mem_cons.1 hq with rfl | hq
    · rw [log]; exact (f.sealed v).1
    · exact f.reqs q hq
  all_goals exact f.reqs

theorem step_apps : ∀ m ∈ s'.apps, Sealed ((s'.led m.term).take (m.prev + m.entries.length)) := by
  have g := st.since h
  have old : ∀ m ∈ s.apps, Sealed ((s'.led m.term).take (m.prev + m.entries.length)) := by
    intro m hm
    rw [take_of_prefix (g.led _) (h.sent m hm).long]; exact f.apps m hm
  cases st
  case send v m n role founded term some prev long prevTerm entries sealed whole commit name =>
    intro x hx
    rcases List.mem_cons.1 hx with rfl | hx
    · have h1 := h.leads v role
      have h2 : x.prev + x.entries.length = n := by
        rw [entries, List.length_drop, List.length_take]; omega
      simp only
      rw [term, ← h1.1, h2]; exact sealed
    · exact old x hx
  all_goals exact old

theorem step_snaps : ∀ m ∈ s'.snaps, Sealed m.state := by
  cases st
  case snap v m role founded term n some known sealed state =>
    intro x hx
    rcases List.mem_cons.1 hx with rfl | hx
    · rw [state]; exact sealed
    · exact f.snaps x hx
  all_goals exact f.snaps

theorem step_loss : ∀ b ∈ s'.votes, b.loss ≤ (s'.rep b.voter).loss ∧ b.loss ≤ b.inc := by
  have g := st.since h
  intro b hb
  have l := (h.each b.voter).loss
  rcases g.vote b hb with h1 | h1
  · have := f.loss b h1
    have := g.loss b.voter
    omega
  · have := h1.loss; have := h1.losses; have := h1.inc
    omega

theorem step_early : ∀ a ∈ s'.acks, a.empty = false → ∀ b ∈ s'.votes, b.voter = a.who →
    a.term < b.req.term → b.inc < a.inc → s'.Doomed b.req a.term a.no ∨ s'.Dead b.req := by
  have g := st.since h
  intro a ha he b hb hw ht hi
  rcases g.ack a ha with h1 | ⟨h1, h2, h6, h3⟩
  · rcases g.vote b hb with h4 | h4
    · exact (f.early a h1 he b h4 hw ht hi).imp (g.doomed h.toWorld)
        (g.dead _ (h.cast b h4).req)
    · have := (h.each a.who).ackInc a h1 he rfl
      have := h4.inc; rw [hw] at this; omega
  · -- A new one: the replica recalls its votes since it forgot any.
    have l := h'.each a.who
    rw [h3] at l
    have := l.life; have := l.loss
    have hv := l.ackLife a ha he rfl (by omega)
    rcases Nat.lt_or_ge b.inc (s.rep a.who).life with h4 | h4
    · have hP : ∀ m, (s.rep a.who).Past m → m.term ≤ (s.rep a.who).term := fun m p =>
        p.term_le l.toShape
      rcases l.old hv b hb hw h4 with h5 | ⟨h5, -⟩ | h5 | h5 | h5
      · omega
      · omega
      · have := hP _ h5; simp only at this; omega
      · left; rw [h1, h6]; exact h5
      · exact .inr h5
    · have := (l.vote b hb hw h4).1; omega

/-- What a replica acknowledged before it last lost something is not new. -/
theorem acked {a : Ack V} (ha : a ∈ s'.acks) (hi : a.inc < (s'.rep a.who).loss) : a ∈ s.acks := by
  rcases (st.since h).ack a ha with h1 | ⟨-, h2, -, h3⟩
  · exact h1
  · have := (h.each a.who).loss; rw [h3] at hi; omega

theorem step_votes : ∀ b ∈ s'.votes, b.hurt = false → ∀ a ∈ s'.acks, a.empty = false →
    a.who = b.voter → a.inc < b.loss → s'.Regains b.voter a.term a.inc (· ≤ ending b.req.log) := by
  have g := st.since h
  intro b hb hs a ha he hw hi
  have ha : a ∈ s.acks := f.acked h h' st ha (by
    have := (f.step_loss h h' st b hb).1; rw [hw]; omega)
  rcases g.vote b hb with h1 | h1
  · exact (f.votes b h1 hs a ha he hw hi).imp g.apps fun _ => id
  · rw [h1.loss] at hi
    rcases h1.sound hs with h2 | ⟨h2, h3, h4⟩
    · cases hm : (s.rep b.voter).memory with
      | whole => exact (f.whole _ hm a ha he hw hi).imp g.apps h1.past
      | founding => exact (((h.each b.voter).clean (.inl hm)).1 a ha he hw).elim
      | damaged => rw [hm] at h2; simp [Recall.lost] at h2
      | empty => rw [hm] at h2; simp [Recall.lost] at h2
    · have h5 := (h.invites _ h2 h3).2 a ha he
      have h6 := (h.asked _ h2).named b.voter
      have := (h.each b.voter).loss
      have := h1.inc
      rw [hw] at h5; omega

theorem step_heals : ∀ v, 0 < (s'.rep v).healing → ∀ a ∈ s'.acks, a.empty = false → a.who = v →
    a.inc < (s'.rep v).loss →
    a.term = lastTerm ((s'.rep v).log.take (s'.rep v).healing) →
    s'.Brought v a.term a.inc (s'.rep v).healing := by
  have g := st.since h
  intro u due a ha he hw hi ht
  have ha : a ∈ s.acks := f.acked h h' st ha (by rw [hw]; exact hi)
  have was : (s'.rep u).healing = (s.rep u).healing → (s'.rep u).loss = (s.rep u).loss →
      (s'.rep u).log.take (s.rep u).healing = (s.rep u).log.take (s.rep u).healing →
      s'.Brought u a.term a.inc (s'.rep u).healing := by
    intro h1 h2 h3
    rw [h1] at due ht ⊢; rw [h2] at hi; rw [h3] at ht
    obtain ⟨m, hm, h4⟩ := f.heals u due a ha he hw hi ht
    exact ⟨m, g.apps m hm, h4⟩
  have put : ∀ {v : V} {r : Replica V C}, s'.rep = (s.put v r).rep →
      (0 < r.healing → r.healing = (s.rep v).healing ∧ r.loss = (s.rep v).loss ∧
        r.log.take (s.rep v).healing = (s.rep v).log.take (s.rep v).healing) →
      s'.Brought u a.term a.inc (s'.rep u).healing := by
    intro v r h1 h2
    by_cases hu : u = v
    · subst hu
      have h3 : s'.rep u = r := by rw [h1, s.put_same]
      rw [h3] at due
      obtain ⟨h4, h5, h6⟩ := h2 due
      exact was (h3 ▸ h4) (h3 ▸ h5) (h3 ▸ h6)
    · have h3 : s'.rep u = s.rep u := by rw [h1, s.put_other _ hu]
      exact was (by rw [h3]) (by rw [h3]) (by rw [h3])
  cases st with
  | grant v r sent term once current recent named invited invite may =>
    refine put rfl fun h1 => ?_
    by_cases h2 : invited = true
    · simp [h2] at h1
    · exact ⟨by simp [h2], rfl, rfl⟩
  | extend v e role term change =>
    refine put rfl fun h1 => ⟨rfl, rfl, ?_⟩
    obtain ⟨t, m⟩ := (h.each v).mends h1
    have h2 := m.log.length_le
    have h3 := m.own.2.1
    rw [List.length_take] at h2
    exact List.take_append_of_le_length (by omega)
  | take v m sent to term prev prevTerm keeps later =>
    by_cases hu : u = v
    · subst hu
      have M := h.sent m sent
      have same : (s.put u ((s.rep u).takes m)).rep u = (s.rep u).takes m := s.put_same _ _
      rw [show State.rep _ u = _ from same] at due hi ht ⊢
      simp only [Replica.takes] at due hi ht ⊢
      have h1 : (s.rep u).heals m (graft (s.rep u).log m.prev m.entries) = (s.rep u).healing ∧
          (graft (s.rep u).log m.prev m.entries).take (s.rep u).healing
            = (s.rep u).log.take (s.rep u).healing ∨
          (s.rep u).heals m (graft (s.rep u).log m.prev m.entries) = m.prev + m.entries.length ∧
            m.whole = true ∧ m.name = some (s.rep u).inc := by
        unfold Replica.heals at due ⊢
        split at due
        · simp at due
        · next h2 =>
          rw [ite_eq_right h2]
          split at due
          · next h3 => rw [ite_eq_left h3]; exact .inl ⟨rfl, h3.2⟩
          · next h3 =>
            rw [ite_eq_right h3]
            split at due
            · next h4 => rw [ite_eq_left h4]; exact .inr ⟨rfl, h4⟩
            · simp at due
      rcases h1 with ⟨h1, h2⟩ | ⟨h1, h2⟩
      · rw [h1] at due ht ⊢; rw [h2] at ht
        exact f.heals u due a ha he hw hi ht
      · rw [h1] at ht ⊢
        have h3 : (graft (s.rep u).log m.prev m.entries).take (m.prev + m.entries.length)
            = (s.led m.term).take (m.prev + m.entries.length) := by
          rw [graft_sent h.toWorld (h.each u).toShape M term prev prevTerm, ← term]
          split
          · next h4 =>
            have := M.long
            rw [take_of_prefix h4 (by rw [List.length_take]; omega), List.take_take, Nat.min_self]
          · rw [List.take_take, Nat.min_self]
        rw [h3, (M.own h2.1).2.2] at ht
        have := (h.each u).loss
        exact ⟨m, sent, to, ht.symm, ⟨_, h2.2, by omega⟩, h2.1, rfl⟩
    · have h3 : (s.put v ((s.rep v).takes m)).rep u = s.rep u := s.put_other _ hu
      exact was (by rw [h3]) (by rw [h3]) (by rw [h3])
  | affirm v n role own long may =>
    by_cases hu : u = v
    · subst hu
      have same : (s.put u { s.rep u with healing := n }).rep u = { s.rep u with healing := n } :=
        s.put_same _ _
      rw [show State.rep _ u = _ from same] at hi ht
      simp only at hi ht
      rw [own] at ht
      obtain ⟨-, e, he', h1, h2, h3⟩ := (h.each u).lead role
      have := (h.told a ha he).won e he' (by omega)
      rw [hw] at this; omega
    · have h3 : (s.put v { s.rep v with healing := n }).rep u = s.rep u := s.put_other _ hu
      exact was (by rw [h3]) (by rw [h3]) (by rw [h3])
  | send => exact was rfl rfl rfl
  | ack => exact was rfl rfl rfl
  | vouch => exact was rfl rfl rfl
  | snap => exact was rfl rfl rfl
  | ask => exact was rfl rfl rfl
  | found | sprout | elect | install | crash | damage | wipe | drop | heal | settle | relapse =>
    exact put rfl fun h1 => by
      simp [Replica.installs, Replica.restart, Replica.damaged, Replica.wiped, Replica.drops] at h1
  | _ => exact put rfl fun _ => ⟨rfl, rfl, rfl⟩

theorem step_whole : ∀ v, (s'.rep v).memory = .whole → ∀ a ∈ s'.acks, a.empty = false →
    a.who = v → a.inc < (s'.rep v).loss → s'.Regains v a.term a.inc (s'.rep v).Past := by
  have g := st.since h
  intro u hm a ha he hw hi
  have ha : a ∈ s.acks := f.acked h h' st ha (by rw [hw]; exact hi)
  -- It was whole before, or never acknowledged anything, or gets well.
  have was : (s.rep u).memory = .whole → (s'.rep u).loss = (s.rep u).loss →
      s'.Regains u a.term a.inc (s'.rep u).Past := fun h1 h2 =>
    (f.whole u h1 a ha he hw (h2 ▸ hi)).imp g.apps (g.past u h2)
  have put : ∀ {v : V} {r : Replica V C}, s'.rep = (s.put v r).rep →
      (r.memory = .whole → (s.rep v).memory = .whole ∧ r.loss = (s.rep v).loss) →
      s'.Regains u a.term a.inc (s'.rep u).Past := by
    intro v r h1 h2
    by_cases hu : u = v
    · subst hu
      have h3 : s'.rep u = r := by rw [h1, s.put_same]
      rw [h3] at hm
      exact was (h2 hm).1 (by rw [h3]; exact (h2 hm).2)
    · have h3 : s'.rep u = s.rep u := by rw [h1, s.put_other _ hu]
      exact was (h3 ▸ hm) (by rw [h3])
  -- A replica that acknowledged nothing before it lost something.
  have none : ∀ {v : V} {r : Replica V C}, s'.rep = (s.put v r).rep → r.loss = (s.rep v).loss →
      ((s.rep v).memory = .founding ∨
        (∀ a ∈ s.acks, a.empty = false → a.who = v → (s.rep v).loss ≤ a.inc)) →
      s'.Regains u a.term a.inc (s'.rep u).Past := by
    intro v r h1 h3 h2
    by_cases hu : u = v
    · subst hu
      rw [h1, s.put_same, h3] at hi
      rcases h2 with h2 | h2
      · exact (((h.each u).clean (.inl h2)).1 a ha he hw).elim
      · have := h2 a ha he hw; omega
    · have h3 : s'.rep u = s.rep u := by rw [h1, s.put_other _ hu]
      exact was (h3 ▸ hm) (by rw [h3])
  cases st with
  | found v un seedless => exact put rfl (by simp)
  | sprout v start once bare empty =>
    refine none (v := v) rfl rfl (.inr fun x hx hy hz => ?_)
    rcases start with h1 | h1
    · exact (((h.each v).clean (.inr ⟨h1, once, empty⟩)).1 x hx hy hz).elim
    · rw [(h.nothing h1).2.2.2.1 x hx] at hy; simp at hy
  | grant v r sent term once current recent named invited invite may =>
    by_cases h1 : invited = true
    · refine none (v := v) rfl rfl (.inr fun x hx hy hz => ?_)
      obtain ⟨h2, -, h4⟩ := invite h1
      have h5 := (h.invites _ sent h2).2 x hx hy
      have h6 := (h.asked _ sent).named v
      have := (h.each v).loss
      rw [hz] at h5; omega
    · exact put rfl (by simp [h1])
  | take v m sent to term prev prevTerm keeps later =>
    refine put rfl fun h1 => ⟨?_, rfl⟩
    simp only [Replica.takes] at h1
    cases h2 : (s.rep v).memory <;> simp [h2, Recall.following] at h1 ⊢
  | install v m sent term =>
    refine put rfl fun h1 => ⟨?_, rfl⟩
    simp only [Replica.installs] at h1
    cases h2 : (s.rep v).memory <;> simp [h2, Recall.following] at h1 ⊢
  | learn v m sent term held =>
    refine put rfl fun h1 => ⟨?_, rfl⟩
    cases h2 : (s.rep v).memory <;> simp [h2, Recall.following] at h1 ⊢
  | heal v due long held =>
    by_cases hu : u = v
    · subst hu
      have l := h.each u
      obtain ⟨t, m⟩ := l.mends due
      have same : (s.put u { s.rep u with memory := .whole, healing := 0, vetted := true }).rep u
          = { s.rep u with memory := .whole, healing := 0, vetted := true } := s.put_same _ _
      rw [show State.rep _ u = _ from same] at hi ⊢
      have h2 := h.lost u m a ha he hw hi
      have h3 : (s.led t).take (s.rep u).healing = (s.rep u).log.take (s.rep u).healing := by
        rw [take_of_prefix m.log (by rw [List.length_take]; have := m.own.2.1; omega),
          List.take_take, Nat.min_self]
      have h4 : lastTerm ((s.rep u).log.take (s.rep u).healing) = t := h3 ▸ m.own.2.2
      have h5 : ending ((s.rep u).log.take (s.rep u).healing) = ⟨t, (s.rep u).healing⟩ := by
        simp only [ending, h4, List.length_take]; congr 1; omega
      have h6 : (s.rep u).Past ⟨t, (s.rep u).healing⟩ :=
        .inl ⟨h5 ▸ l.further h.toWorld (List.take_prefix _ _),
          h5 ▸ l.disk.ending_mono h.capped held⟩
      rcases Nat.lt_or_ge a.term t with h7 | h7
      · left
        have h8 : Mark.mk (a.term + 1) 0 ≤ ⟨t, (s.rep u).healing⟩ := by
          simp only [Mark.le_def]; omega
        exact h6.imp (fun h9 => ⟨Mark.trans h8 h9.1, Mark.trans h8 h9.2⟩) (Mark.trans h8)
      · have h8 : a.term = t := by omega
        right
        obtain h9 := f.heals u due a ha he hw hi (h8.trans h4.symm)
        exact ⟨_, h9, h8 ▸ h6⟩
    · refine was ?_ ?_
      · rwa [show State.rep _ u = _ from s.put_other _ hu] at hm
      · rw [show State.rep _ u = _ from s.put_other _ hu]
  | settle v founding => exact none (v := v) rfl rfl (.inl founding)
  | relapse v was' lost whole =>
    refine put rfl fun h1 => ?_
    simp only at h1; rw [h1] at lost; simp [Recall.lost] at lost
  | damage v n j c fresh known held sealed =>
    refine put rfl fun h1 => ?_
    simp only [Replica.damaged] at h1; split at h1 <;> simp at h1
  | wipe v n j c t fresh known held sealed term =>
    exact put rfl fun h1 => by simp [Replica.wiped] at h1
  | send => exact was hm rfl
  | ack => exact was hm rfl
  | vouch => exact was hm rfl
  | snap => exact was hm rfl
  | ask => exact was hm rfl
  | _ => exact put rfl fun h1 => ⟨h1, rfl⟩

theorem step : Firm s' where
  blank := f.step_blank h h' st
  trunk := f.step_trunk h h' st
  sealed := f.step_sealed h h' st
  reqs := f.step_reqs h h' st
  apps := f.step_apps h h' st
  snaps := f.step_snaps h h' st
  loss := f.step_loss h h' st
  early := f.step_early h h' st
  heals := f.step_heals h h' st
  whole := f.step_whole h h' st
  votes := f.step_votes h h' st

end Firm

theorem Reachable.firm (some : initial ≠ []) (r : Reachable initial s) : Firm s := by
  induction r with
  | start known => exact .start known
  | step r st ih => exact ih.step (r.inv some) ((r.inv some).step st) st

end Raft
