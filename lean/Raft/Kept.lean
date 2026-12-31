import Raft.Lead

/-!
# What was answered is never lost

`Reachable.inv` says that the invariant holds after any steps, whatever is
lost, late or repeated. The rest of the file says what follows for a client.
-/

set_option linter.unusedSectionVars false

namespace Raft
variable {V C : Type} [DecidableEq V] {initial : List V} {s s' : State V C}

theorem Inv.start (some : initial ≠ []) (known : V → Bool) :
    Inv initial (State.start initial known : State V C) := by
  have led : ∀ t : Nat, t ≠ 0 → (State.start initial known : State V C).led t = [] := by
    intro t ht; simp [State.start, ht]
  have zero : (State.start initial known : State V C).led 0 = [first initial] := rfl
  have one : ∀ (p : Log V C) e, p ++ [e] <+: [first initial] → p = [] ∧ e = first initial := by
    intro p e h
    cases p with
    | nil => simpa using h
    | cons a p => have := h.length_le; simp at this
  exact {
    zero := rfl
    fits := by
      intro t p e h
      by_cases ht : t = 0
      · subst ht; rw [zero] at h
        obtain ⟨rfl, rfl⟩ := one p e h
        exact List.prefix_refl _
      · rw [led t ht] at h; simp at h
    capped := by
      intro t e he
      by_cases ht : t = 0
      · subst ht; rw [zero] at he; simp only [List.mem_singleton] at he; subst he
        exact Nat.le_refl _
      · rw [led t ht] at he; simp at he
    led := by
      intro t h; by_cases ht : t = 0
      · exact .inl ht
      · exact (h (led t ht)).elim
    firsts := by
      intro t h; by_cases ht : t = 0
      · subst ht; exact List.prefix_refl _
      · exact (h (led t ht)).elim
    chain := by
      intro t p x q y h
      by_cases ht : t = 0
      · subst ht; have := h.length_le; rw [zero] at this; simp at this; omega
      · rw [led t ht] at h; simp at h
    links := by
      intro t p e m h hm
      by_cases ht : t = 0
      · subst ht; rw [zero] at h
        obtain ⟨rfl, rfl⟩ := one p e h
        simp only [first, Payload.change.injEq] at hm; subst hm
        exact ⟨some, some, by simp⟩
      · rw [led t ht] at h; simp at h
    one := by simp [State.start], won := by simp [State.start], asked := by simp [State.start]
    key := by simp [State.start], order := by simp [State.start], cast := by simp [State.start]
    told := by simp [State.start], sent := by simp [State.start], snaps := by simp [State.start]
    certNo := by simp [State.start], found := by simp [State.start], same := by simp [State.start]
    older := by simp [State.start], rel := by simp [State.start], invites := by simp [State.start]
    alone := by simp [State.start], safe := by simp [State.start]
    each := fun v => {
      log := Fits.nil, disk := Fits.nil, logTerm := Nat.le_refl _, diskTerm := Nat.le_refl _
      endedTerm := Nat.le_refl _, logFirst := by simp [State.start]
      diskFirst := by simp [State.start], lead := by simp [State.start]
      stood := by simp [State.start], verified := by simp [State.start]
      commitLe := Nat.le_refl _, commit := by simp [State.start], settled := by simp [State.start]
      life := Nat.le_refl _, loss := Nat.le_refl _, sound := by simp only [State.start]; cases known v <;> simp
      reqAt := by simp [State.start], reqTerm := by simp [State.start]
      born := by simp [State.start], voteInc := by simp [State.start]
      vote := by simp [State.start], ackInc := by simp [State.start]
      ackLoss := by simp [State.start], ackLife := by simp [State.start]
      name := by simp [State.start], asked := by simp [State.start]
      ackTerm := by simp [State.start], past := by simp [State.start]
      old := by simp [State.start], mends := by simp [State.start]
      clean := by simp [State.start], bare := by simp [State.start]
      founds := by simp [State.start] } }

variable [DecidableEq C]

theorem Inv.step (h : Inv initial s) (st : Step initial s s') : Inv initial s' := by
  cases st with
  | found v u seedless => exact h.founds v u seedless
  | sprout v start once _ empty =>
    rcases start with h1 | h1
    · have := h.sprout v h1 once empty
      have e : s = { s with sown := true } := by cases s; simp only at h1; subst h1; rfl
      rw [e] at this ⊢; exact this
    · exact (h.sow h1).sprout v rfl once empty
  | hear v t later => exact h.hear v later
  | stand v r term who inc log founding at_ named self some regained whole =>
    exact h.stand v term who inc log founding at_ named self some regained whole
  | grant v r sent _ term once current recent named invited invite may =>
    exact h.grant v sent term once current recent named invited invite may
  | elect v r bs back writes sent who role term inc cast won =>
    exact h.elect v writes sent who role term inc cast won
  | extend v e role term change => exact h.extend v role term change
  | send v m role founded term prev prevTerm entries commit name =>
    exact h.send v role founded term prev prevTerm entries commit name
  | take v m sent to term prev prevTerm keeps => exact h.take v sent to term prev prevTerm keeps
  | begin v some => exact h.begin v some
  | affirm v n role own long _ may => exact h.affirm v role own long may
  | sync v => exact h.sync v
  | heal v due _ held => exact h.heal v due held
  | settle v founding _ => exact h.settle v founding
  | ack v j heard founded has long held => exact h.ack v heard founded has long held
  | commit v n G role own long _ quorum acked => exact h.commits v role own long quorum acked
  | vouch v u k n B role founded own long _ since blocks acked =>
    exact h.vouches v role founded own long since blocks acked
  | snap v m role founded term n some known _ state =>
    exact h.snap v role founded term some known state
  | install v m sent _ term => exact h.install v sent term
  | learn v m sent _ term _ held => exact h.learn v sent term held
  | crash v c known held => exact h.crash v known held
  | relapse v was lost whole => exact h.relapse v lost whole
  | damage v n j c fresh known held _ => exact h.damage v fresh known held
  | wipe v n j c t fresh known held _ term => exact h.wipe v fresh known held term
  | drop v j fresh => exact h.drop v fresh
  | yield v => exact h.yield v
  | ask v => exact h.ask v

/-- The invariant holds in every state. -/
theorem Reachable.inv (some : initial ≠ []) (r : Reachable initial s) : Inv initial s := by
  induction r with
  | start known => exact .start some known
  | step _ st ih => exact ih.step st

/-! ## From one state to a later one -/

/-- `s'` is `s` or comes some steps after it. -/
inductive Later (initial : List V) (s : State V C) : State V C → Prop
  | refl : Later initial s s
  | step {t u : State V C} : Later initial s t → Step initial t u → Later initial s u

theorem Later.reachable (l : Later initial s s') (r : Reachable initial s) : Reachable initial s' := by
  induction l with
  | refl => exact r
  | step _ st ih => exact .step ih st

/-- What a leader found out, and what it had, stays. -/
theorem Step.keeps (h : Inv initial s) (st : Step initial s s') :
    (∀ c ∈ s.certs, c ∈ s'.certs) ∧ ∀ t, s.led t <+: s'.led t := by
  have same : ∀ {s' : State V C}, (∀ c ∈ s.certs, c ∈ s'.certs) → s'.led = s.led →
      (∀ c ∈ s.certs, c ∈ s'.certs) ∧ ∀ t, s.led t <+: s'.led t :=
    fun h1 h2 => ⟨h1, fun t => by rw [h2]; exact List.prefix_refl _⟩
  cases st
  case elect v r bs back writes sent who role term inc cast won =>
    refine ⟨fun _ => id, fun t => ?_⟩
    simp only [State.leads, State.put]
    split
    · next ht =>
      subst ht
      have h' := h.elect v writes sent who role term inc cast won
      apply Classical.byContradiction; intro h1
      have h2 : s.led r.term ≠ [] := by intro h2; rw [h2] at h1; exact h1 (List.nil_prefix)
      rcases h.led _ h2 with h3 | ⟨e, he, h3⟩
      · have := (h.asked r sent).term; omega
      · have := h'.one e (List.mem_cons_of_mem _ he) _ List.mem_cons_self h3
        subst this
        exact (h.won _ he).over ⟨who ▸ role, who ▸ term, who ▸ inc⟩
    · exact List.prefix_refl _
  case extend v e role term change =>
    refine ⟨fun _ => id, fun t => ?_⟩
    simp only [State.leads, State.put]
    split
    · next ht => subst ht; rw [term, ← (h.leads v role).1]; exact List.prefix_append _ _
    · exact List.prefix_refl _
  case commit => exact same (fun _ => List.mem_cons_of_mem _) rfl
  case vouch => exact same (fun _ => List.mem_cons_of_mem _) rfl
  all_goals exact same (fun _ => id) rfl

theorem Later.keeps (some : initial ≠ []) (r : Reachable initial s) (l : Later initial s s') :
    (∀ c ∈ s.certs, c ∈ s'.certs) ∧ ∀ t, s.led t <+: s'.led t := by
  induction l with
  | refl => exact ⟨fun _ => id, fun _ => List.prefix_refl _⟩
  | step l st ih =>
    have := st.keeps ((l.reachable r).inv some)
    exact ⟨fun c hc => this.1 c (ih.1 c hc), fun t => (ih.2 t).trans (this.2 t)⟩

theorem State.Committed.lasts (some : initial ≠ []) (r : Reachable initial s)
    (l : Later initial s s') {a : Log V C} (h : s.Committed a) : s'.Committed a := by
  have k := l.keeps some r
  rcases h with h | ⟨c, hc, h1, h2⟩
  · exact .inl (h.trans (k.2 0))
  refine .inr ⟨c, k.1 c hc, h1, ?_⟩
  rw [take_of_prefix (k.2 c.term) ((r.inv some).found c hc).own.2.1]; exact h2

/-! ## What a client may rely on -/

/-- A leader of a term no earlier than the one that found `c` holds it. -/
theorem Inv.holds (h : Inv initial s) {c : Cert V C} (hc : c ∈ s.certs) (hf : c.finding = .commit)
    {u : V} (role : (s.rep u).role = .leader) (term : c.term ≤ (s.rep u).term) :
    (s.led c.term).take c.upto <+: (s.rep u).log := by
  obtain ⟨h1, e, he, h2, -⟩ := (h.each u).lead role
  rw [h1]
  rcases Nat.lt_or_eq_of_le term with h3 | h3
  · have := h.safe c hc e he (by omega)
    unfold State.Safe at this
    rw [hf] at this
    obtain ⟨tail, h4, -⟩ := (h.won e he).log
    rw [h2] at h4
    exact this.trans ⟨tail, h4.symm⟩
  · rw [← h3]; exact List.take_prefix _ _

/-- **A write that was answered is never lost.** Once a leader found out that
its log up to some entry is committed, and answered the clients of it, every
leader of that term or a later one holds this at every later time, whichever
replicas crashed, lost their disks, came or went. -/
theorem never_lost (some : initial ≠ []) (r : Reachable initial s) (l : Later initial s s')
    {c : Cert V C} (hc : c ∈ s.certs) (hf : c.finding = .commit) {u : V}
    (role : (s'.rep u).role = .leader) (term : c.term ≤ (s'.rep u).term) :
    (s.led c.term).take c.upto <+: (s'.rep u).log := by
  have k := l.keeps some r
  rw [← take_of_prefix (k.2 c.term) ((r.inv some).found c hc).own.2.1]
  exact ((l.reachable r).inv some).holds (k.1 c hc) hf role term

theorem Inv.agree (h : Inv initial s) {a b : Log V C} (ha : s.Committed a) (hb : s.Committed b) :
    a <+: b ∨ b <+: a := by
  have low : ∀ c ∈ s.certs, s.led 0 <+: (s.led c.term).take c.upto := by
    intro c hc
    have h1 := (h.found c hc).own
    have h2 := h1.pos
    have h3 := h1.2.1
    refine prefix_of_le (h.firsts _ ?_) (List.take_prefix _ _) (by rw [h.zero]; simp; omega)
    rintro h4; rw [h4] at h3; simp at h3; omega
  rcases ha with ha | ⟨c, hc, h1, h2⟩
  · rcases hb with hb | ⟨d, hd, h3, h4⟩
    · exact List.prefix_or_prefix_of_prefix ha hb
    · exact List.prefix_or_prefix_of_prefix (ha.trans (low d hd)) h4
  rcases hb with hb | ⟨d, hd, h3, h4⟩
  · exact List.prefix_or_prefix_of_prefix h2 (hb.trans (low c hc))
  have key : ∀ c ∈ s.certs, ∀ d ∈ s.certs, c.finding = .commit → c.term ≤ d.term →
      (s.led c.term).take c.upto <+: s.led d.term := by
    intro c hc d hd h1 h2
    rcases Nat.lt_or_eq_of_le h2 with h3 | h3
    · obtain ⟨e, he, h5⟩ := (h.found d hd).led
      have := h.safe c hc e he (by omega)
      unfold State.Safe at this
      rw [h1] at this
      obtain ⟨tail, h4, -⟩ := (h.won e he).log
      rw [h5] at h4
      exact this.trans ⟨tail, h4.symm⟩
    · rw [h3]; exact List.take_prefix _ _
  have : ∃ l, a <+: l ∧ b <+: l := by
    rcases Nat.le_total c.term d.term with h5 | h5
    · exact ⟨_, h2.trans (key c hc d hd h1 h5), h4.trans (List.take_prefix _ _)⟩
    · exact ⟨_, h2.trans (List.take_prefix _ _), h4.trans (key d hd c hc h3 h5)⟩
  obtain ⟨l, h5, h6⟩ := this
  exact List.prefix_or_prefix_of_prefix h5 h6

/-- **There is one history.** What any two replicas know committed, at any two
times, is one the start of the other: no entry that one applied is another at
that place, ever. -/
theorem one_history (some : initial ≠ []) (r : Reachable initial s) (l : Later initial s s')
    (u v : V) :
    (s.rep u).log.take (s.rep u).commit <+: (s'.rep v).log.take (s'.rep v).commit ∨
    (s'.rep v).log.take (s'.rep v).commit <+: (s.rep u).log.take (s.rep u).commit := by
  have h := r.inv some
  have h' := (l.reachable r).inv some
  rcases Nat.eq_zero_or_pos (s.rep u).commit with h1 | h1
  · left; rw [h1]; exact List.nil_prefix
  rcases Nat.eq_zero_or_pos (s'.rep v).commit with h2 | h2
  · right; rw [h2]; exact List.nil_prefix
  exact h'.agree (((h.each u).commit h1).lasts some r l) ((h'.each v).commit h2)

/-- An append that would cut what `v` knows is committed shows it: it ends within
that, in an entry of a later term than the last of it. The code no longer has
the entries that its snapshot covers, and has to tell by this. -/
theorem Inv.shows (h : Inv initial s) {v : V} {m : Append V C} (sent : m ∈ s.apps)
    (term : m.term = (s.rep v).term) (prev : m.prev ≤ (s.rep v).log.length)
    (prevTerm : m.prevTerm = lastTerm ((s.rep v).log.take m.prev))
    (within : m.prev + m.entries.length ≤ (s.rep v).commit)
    (old : m.term ≤ lastTerm ((s.rep v).log.take (s.rep v).commit)) :
    graft (s.rep v).log m.prev m.entries = (s.rep v).log := by
  have l := h.each v
  have M := h.sent m sent
  have pos := M.own.pos
  have hc := l.commitLe
  rw [graft_sent h.toWorld l.toShape M term prev prevTerm]
  refine ite_eq_left ?_
  have hf := l.log.of_prefix (List.take_prefix (s.rep v).commit _)
  have ne : (s.rep v).log.take (s.rep v).commit ≠ [] := by
    intro h1; have := congrArg List.length h1; simp only [List.length_take, List.length_nil] at this; omega
  have h1 := l.log.lastTerm_mono h.capped (List.take_prefix (s.rep v).commit _)
  have h2 := l.logTerm
  have h3 := hf.last ne
  rw [show lastTerm ((s.rep v).log.take (s.rep v).commit) = (s.rep v).term by omega] at h3
  exact (prefix_of_le (List.take_prefix _ _) h3 (by simp; omega)).trans (List.take_prefix _ _)

/-- Two leaders of one term are one. -/
theorem one_leader (some : initial ≠ []) (r : Reachable initial s) {u v : V}
    (hu : (s.rep u).role = .leader) (hv : (s.rep v).role = .leader)
    (term : (s.rep u).term = (s.rep v).term) : u = v := by
  have h := r.inv some
  obtain ⟨-, e, he, h1, h2, -⟩ := (h.each u).lead hu
  obtain ⟨-, d, hd, h3, h4, -⟩ := (h.each v).lead hv
  rw [← h2, ← h4, h.one e he d hd (by omega)]

/-- **What is answered is on the disks of a quorum**, of the members that the
leader's log named then: each of them told so, and still holds it on its disk,
unless this lost something since, or it dropped a log that went as far. -/
theorem on_disk (some : initial ≠ []) (r : Reachable initial s) {c : Cert V C} (hc : c ∈ s.certs)
    (hf : c.finding = .commit) : (members c.seen).quorum c.holders ∧
      ∀ w, c.holders w = true → ∃ a ∈ s.acks, a.who = w ∧ a.term = c.term ∧
        (a.inc < (s.rep w).loss ∨ ⟨c.term, c.upto⟩ ≤ (s.rep w).ended ∨
          (s.led c.term).take c.upto <+: (s.rep w).disk) := by
  have h := r.inv some
  have hF := h.found c hc
  refine ⟨hF.commit hf, fun w hw => ?_⟩
  obtain ⟨a, ha, h1, h2, h3, h4, -⟩ := hF.held w hw
  refine ⟨a, ha, h2, h3, ?_⟩
  rcases Nat.lt_or_ge a.inc (s.rep w).loss with h5 | h5
  · exact .inl h5
  right
  have l := h.each w
  have own : s.Own a.term a.index := by
    rw [h3]
    have h6 := (h.told a ha h1).index
    rw [h3] at h6
    refine ⟨hF.own.1, h6, Nat.le_antisymm ?_ ?_⟩
    · have := (h.fits c.term).lastTerm_mono h.capped (List.take_prefix a.index _)
      obtain ⟨x, hx, h7⟩ : ∃ x ∈ (s.led c.term).take a.index,
          x.term = lastTerm ((s.led c.term).take a.index) := by
        apply lastTerm_mem
        intro h8
        have := congrArg List.length h8
        have := hF.own.pos
        simp only [List.length_take, List.length_nil] at *; omega
      exact h7 ▸ h.capped _ _ (List.mem_of_mem_take hx)
    · have h7 : (s.led c.term).take c.upto <+: (s.led c.term).take a.index :=
        prefix_of_le (List.take_prefix _ _) (List.take_prefix _ _) (by simp; omega)
      have := ((h.fits c.term).of_prefix (List.take_prefix a.index _)).lastTerm_mono h.capped h7
      rw [hF.own.2.2] at this; exact this
  have low : Mark.mk c.term c.upto ≤ ⟨a.term, a.index⟩ := .inr ⟨h3.symm, h4⟩
  rcases l.past a ha h1 h2 own (.inr h5) with ⟨-, h6⟩ | h6
  · right
    have h6 := Mark.trans low h6
    simp only [Mark.le_def, ending_term, ending_index] at h6
    have pos := hF.own.1
    have hn : (s.rep w).disk ≠ [] := by
      rintro h7; rw [h7] at h6; simp at h6; omega
    have h7 := l.disk.last hn
    rcases h6 with h6 | ⟨h6, h8⟩
    · obtain ⟨e, he, h9⟩ := h.led_of_last l.disk (by omega)
      have h10 := h.safe c hc e he (by omega)
      unfold State.Safe at h10
      rw [hf] at h10
      exact h10.trans (h.holds_won he l.disk h9.symm).1
    · rw [← h6] at h7
      exact prefix_of_le (List.take_prefix _ _) h7 (by simp; omega)
  · exact .inl (Mark.trans low h6)

end Raft
