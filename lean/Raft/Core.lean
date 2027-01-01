import Raft.Invariant

/-!
# Why a later leader holds what an earlier one found out

`World.core`: the votes that elect a leader and the acknowledgements that an
earlier one counted share a replica, and that one voted for no log that lacks
what it acknowledged. `World.only`: two candidates of one term are not both
elected.
-/

namespace Raft
variable {V C : Type}

/-! ## Two logs with a set of members in common -/

/-- Each change of members goes from the new ones of the last. -/
def Linked (l : Log V C) : Prop :=
  ∀ p e m, p ++ [e] <+: l → e.payload = .change m →
    m.old ≠ [] ∧ m.new ≠ [] ∧ (p ≠ [] → m.old = (members p).new)

theorem Linked.of_prefix {l l' : Log V C} (h : Linked l) (hp : l' <+: l) : Linked l' :=
  fun p e m he => h p e m (he.trans hp)

theorem split_common {α : Type} : ∀ a b : List α, ∃ p a' b', a = p ++ a' ∧ b = p ++ b' ∧
    ∀ x, ¬ (p ++ [x] <+: a ∧ p ++ [x] <+: b)
  | [], b => ⟨[], [], b, by simp, by simp, by simp⟩
  | a, [] => ⟨[], a, [], by simp, by simp, by simp⟩
  | x :: a, y :: b => by
    rcases Classical.em (x = y) with rfl | h
    · obtain ⟨p, a', b', rfl, rfl, hn⟩ := split_common a b
      exact ⟨x :: p, a', b', by simp, by simp, by simpa using hn⟩
    · refine ⟨[], x :: a, y :: b, by simp, by simp, ?_⟩
      intro z ⟨h1, h2⟩
      simp at h1 h2
      exact h (h1.symm.trans h2)

theorem split_change : ∀ l : Log V C, (∀ e ∈ l, e.isChange = false) ∨
    ∃ a x b, l = a ++ [x] ++ b ∧ (∀ e ∈ a, e.isChange = false) ∧ x.isChange = true
  | [] => .inl (by simp)
  | y :: l => by
    cases hy : y.isChange
    · rcases split_change l with h | ⟨a, x, b, rfl, ha, hx⟩
      · left; intro e he
        rcases List.mem_cons.1 he with rfl | he
        · exact hy
        · exact h e he
      · right
        refine ⟨y :: a, x, b, by simp, ?_, hx⟩
        intro e he
        rcases List.mem_cons.1 he with rfl | he
        · exact hy
        · exact ha e he
    · exact .inr ⟨[], y, l, by simp, by simp, hy⟩

theorem isChange_iff {e : Entry V C} : e.isChange = true ↔ ∃ m, e.payload = .change m := by
  unfold Entry.isChange; split <;> simp_all

theorem members_change {p : Log V C} {e : Entry V C} {m : Members V} (h : e.payload = .change m) :
    members (p ++ [e]) = m := by simp [members_concat, Members.after, h]

/-- The members after a log that goes on from `p` with one change at most. -/
theorem members_one {p l : Log V C} (hl : Linked (p ++ l)) (hp : p ≠ [])
    (one : ∀ a x q y, p ++ a ++ [x] ++ q ++ [y] <+: p ++ l → x.isChange = true →
      y.isChange = true → False) :
    members (p ++ l) = members p ∨ (members (p ++ l)).old = (members p).new := by
  rcases split_change l with h | ⟨a, x, b, rfl, ha, hx⟩
  · exact .inl (members_append_calm p h)
  · right
    have hb : ∀ e ∈ b, e.isChange = false := by
      intro y hy
      cases h : y.isChange
      · rfl
      · obtain ⟨q, r, rfl⟩ := List.append_of_mem hy
        exact (one a x q y ⟨r, by simp⟩ hx h).elim
    obtain ⟨m, hm⟩ := isChange_iff.1 hx
    have e1 : p ++ (a ++ [x] ++ b) = (p ++ a) ++ [x] ++ b := by simp
    have := (hl (p ++ a) x m ⟨b, by simp⟩ hm).2.2 (by simp [hp])
    rw [e1, members_append_calm _ hb, members_change hm, this, members_append_calm _ ha]

theorem members_ne {l : Log V C} (hl : Linked l) {f : Entry V C} {m : Members V}
    (hf : [f] <+: l) (hm : f.payload = .change m) :
    (members l).old ≠ [] ∧ (members l).new ≠ [] := by
  have key : ∀ (b a : Log V C), a ++ b = l →
      ((members a).old ≠ [] ∧ (members a).new ≠ []) →
      (members l).old ≠ [] ∧ (members l).new ≠ [] := by
    intro b
    induction b with
    | nil => intro a h; simp at h; subst h; exact id
    | cons e b ih =>
      intro a h ha
      refine ih (a ++ [e]) (by simpa using h) ?_
      cases he : e.isChange
      · rw [members_append_calm a (by simpa using he)]; exact ha
      · obtain ⟨m', hm'⟩ := isChange_iff.1 he
        have := hl a e m' ⟨b, by simpa using h⟩ hm'
        rw [members_change hm']; exact ⟨this.1, this.2.1⟩
  obtain ⟨b, hb⟩ := hf
  refine key b [f] hb ?_
  have := hl [] f m (by simpa using ⟨b, hb⟩) hm
  rw [show [f] = [] ++ [f] from rfl, members_change hm]
  exact ⟨this.1, this.2.1⟩

/-- Two logs of one shard name some set of members both, if whatever each
holds up to a change that is not its last the other holds too. -/
theorem shared {a b : Log V C} {f : Entry V C} {m : Members V} (ha : Linked a) (hb : Linked b)
    (fa : [f] <+: a) (fb : [f] <+: b) (hm : f.payload = .change m)
    (hab : ∀ p x q y, p ++ [x] ++ q ++ [y] <+: a → x.isChange = true → y.isChange = true →
      p ++ [x] <+: b)
    (hba : ∀ p x q y, p ++ [x] ++ q ++ [y] <+: b → x.isChange = true → y.isChange = true →
      p ++ [x] <+: a) :
    ∃ g, g ≠ [] ∧ (g = (members a).old ∨ g = (members a).new) ∧
      (g = (members b).old ∨ g = (members b).new) := by
  obtain ⟨p, a', b', rfl, rfl, hn⟩ := split_common a b
  have hp : p ≠ [] := by
    rintro rfl
    exact hn f ⟨by simpa using fa, by simpa using fb⟩
  have fp : [f] <+: p := by
    have : [f].length ≤ p.length := by
      have := List.length_pos_iff.2 hp; simp; omega
    exact prefix_of_le fa (List.prefix_append _ _) this
  -- Whatever goes on from `p` in one goes on in the other: there is nothing.
  have stop : ∀ (l l' q : Log V C) x, (∀ z, ¬ (p ++ [z] <+: p ++ l ∧ p ++ [z] <+: p ++ l')) →
      p ++ q ++ [x] <+: p ++ l → p ++ q ++ [x] <+: p ++ l' → False := by
    intro l l' q x hz h1 h2
    cases q with
    | nil => exact hz x ⟨by simpa using h1, by simpa using h2⟩
    | cons y q =>
      have : p ++ [y] <+: p ++ (y :: q) ++ [x] := ⟨q ++ [x], by simp⟩
      exact hz y ⟨this.trans h1, this.trans h2⟩
  have h1 := members_one ha hp fun c x q y h hx hy =>
    stop a' b' c x hn (.trans ⟨q ++ [y], by simp⟩ h) (hab (p ++ c) x q y h hx hy)
  have h2 := members_one hb hp fun c x q y h hx hy =>
    stop a' b' c x hn (hba (p ++ c) x q y h hx hy) (.trans ⟨q ++ [y], by simp⟩ h)
  refine ⟨(members p).new, (members_ne (ha.of_prefix (List.prefix_append _ _)) fp hm).2, ?_, ?_⟩
  · rcases h1 with h | h
    · right; rw [h]
    · left; rw [h]
  · rcases h2 with h | h
    · right; rw [h]
    · left; rw [h]

/-! ## What the votes say -/

variable [DecidableEq V]

theorem sound_iff {bs : List (Vote V C)} {v : V} :
    sound bs v = true ↔ ∃ b ∈ bs, b.voter = v ∧ b.hurt = false := by
  simp [sound]

theorem Elects.blocks {q : Request V C} {bs : List (Vote V C)} (h : Elects q bs) {g : List V}
    (hg : g = (members q.log).old ∨ g = (members q.log).new) : Blocks g (sound bs) := by
  have := h.2
  split at this
  · rcases hg with rfl | rfl
    · exact this.1.1
    · exact this.1.2
  · rcases hg with rfl | rfl
    · exact this.1.blocks
    · exact this.2.blocks

theorem Elects.kinds {q : Request V C} {bs : List (Vote V C)} (h : Elects q bs) {g : List V}
    (hg : g = (members q.log).old ∨ g = (members q.log).new) :
    Majority g (sound bs) ∨ (q.revive = true ∧ ∀ v ∈ g, ∃ b ∈ bs, b.voter = v) := by
  have := h.2
  split at this
  · next hr =>
    refine .inr ⟨hr, fun v hv => this.2 v ?_⟩
    rcases hg with rfl | rfl
    · exact .inl hv
    · exact .inr hv
  · rcases hg with rfl | rfl
    · exact .inl this.1
    · exact .inl this.2

namespace World
variable {initial : List V} {s : State V C}

theorem linked (w : World initial s) {q : Request V C} (hq : Asked s q) : Linked q.log := by
  have : q.log ≠ [] := by
    intro h; have := hq.first; rw [w.zero, h] at this; simp at this
  exact Linked.of_prefix (w.links _) (hq.log.last this)

theorem led_pos (w : World initial s) {t : Nat} (h : s.Led t) : 0 < t := by
  obtain ⟨e, he, rfl⟩ := h
  have := (w.asked _ (w.won e he).req).term; omega

/-- A log whose last entry is of term `t` holds all that the leader of `t`
stood with. -/
theorem holds_won (w : World initial s) {e : Election V C} (he : e ∈ s.elections) {l : Log V C}
    (hl : Fits s.led l) (ht : lastTerm l = e.req.term) :
    e.req.log <+: l ∧ e.req.log.length < l.length := by
  have hn : l ≠ [] := by
    rintro rfl
    have := w.led_pos ⟨e, he, rfl⟩
    simp at ht; omega
  have h1 := hl.last hn
  rw [ht] at h1
  obtain ⟨tail, h2, -, -⟩ := (w.won e he).log
  have h3 : e.req.log <+: s.led e.req.term := ⟨tail, h2.symm⟩
  have : e.req.log.length < l.length := by
    rcases Nat.lt_or_ge e.req.log.length l.length with h | h
    · exact h
    · have h4 := prefix_of_le h1 h3 h
      have h5 := (w.asked _ (w.won e he).req)
      have := h5.log.lastTerm_mono w.capped h4
      have := h5.term
      omega
  exact ⟨prefix_of_le h3 h1 (Nat.le_of_lt this), this⟩

/-- A term that a log has an entry of had a leader. -/
theorem led_of_last (w : World initial s) {l : Log V C} (hl : Fits s.led l)
    (h : 0 < lastTerm l) : s.Led (lastTerm l) := by
  have hn : l ≠ [] := by rintro rfl; simp at h
  have h1 := hl.last hn
  have h2 : s.led (lastTerm l) ≠ [] := by
    intro h2; rw [h2] at h1; exact hn (List.prefix_nil.1 h1)
  exact (w.led _ h2).resolve_left (by omega)

/-- What `c` found holds of `q`, if it holds of the leader of the last entry
in the log of `q`. -/
theorem safe_of_last (w : World initial s) {c : Cert V C} {q : Request V C}
    (hq : Asked s q) {e : Election V C} (he : e ∈ s.elections)
    (ht : e.req.term = lastTerm q.log) (h : s.Safe c e.req) : s.Safe c q := by
  have h1 := w.holds_won he hq.log ht.symm
  unfold State.Safe at *
  split at h
  · exact h.trans h1.1
  · next u k _ =>
    refine Nat.le_trans h ?_
    have hn : q.log ≠ [] := by rintro h; rw [h] at h1; simp at h1
    obtain ⟨p, x, hx⟩ := concat_of_ne hn
    have h2 := hq.born p x (by rw [hx]; exact List.prefix_refl _) u
    have hxt : x.term = e.req.term := by rw [ht, hx, lastTerm_concat]
    have hlen : q.log.length = p.length + 1 := by rw [hx]; simp
    have h3 := (hq.log.last hn).length_le
    rw [← ht] at h3
    have := (w.won e he).born (p.length + 1) (by omega) (by omega) u
    rw [hxt] at h2; omega

omit [DecidableEq V] in
/-- What `c` found holds of `q`, if the log of `q` runs up to there. -/
theorem safe_of_holds {c : Cert V C} (hc : Found s c) {q : Request V C}
    (hq : Asked s q) (h : (s.led c.term).take c.upto <+: q.log) : s.Safe c q := by
  unfold State.Safe
  split
  · exact h
  · next u k hf =>
    refine Nat.le_trans (hc.vouch u k hf).1 ?_
    have hn : (s.led c.term).take c.upto ≠ [] := by
      intro h0; have := hc.own.2.2; have := hc.own.1; rw [h0] at *; simp at *; omega
    obtain ⟨p, x, hx⟩ := concat_of_ne hn
    have h1 : x.term = c.term := by have := hc.own.2.2; rw [hx, lastTerm_concat] at this; exact this
    have h2 := hq.born p x (hx ▸ h) u
    have h3 : c.upto = p.length + 1 := by
      have := congrArg List.length hx
      have h4 := hc.own.2.1
      simp only [List.length_take, List.length_append, List.length_singleton] at this
      omega
    rw [h1] at h2; rw [h3]; exact h2

/-- `q`, whose log ends before `c`, and what the leader of `c` had, name some
set of members both. -/
theorem overlap (w : World initial s) {c : Cert V C} (hc : Found s c) {q : Request V C}
    (hq : Asked s q) (lt : c.term < q.term) (last : lastTerm q.log ≤ c.term)
    (unsafe_ : ¬ s.Safe c q)
    (older : ∀ z ∈ s.certs, z.no < c.no → z.term < q.term → s.Safe z q) :
    ∃ g, g ≠ [] ∧ (g = (members c.seen).old ∨ g = (members c.seen).new) ∧
      (g = (members q.log).old ∨ g = (members q.log).new) := by
  obtain ⟨e, he, het⟩ := hc.led
  have hD : e.req.log <+: c.seen := hc.won e he het
  have f0 : [first initial] <+: e.req.log := w.zero ▸ (w.asked _ (w.won e he).req).first
  refine shared (f := first initial) (Linked.of_prefix (w.links _) hc.seen) (w.linked hq)
    (f0.trans hD) (w.zero ▸ hq.first) rfl ?_ ?_
  · intro p x r y h hx hy
    obtain ⟨z, hz, hno, hf, hzt, hp⟩ := hc.chain p x r y h hx hy
    have hyt : y.term ≤ c.term := w.capped _ _ (hc.seen.subset (h.subset (by simp)))
    have := older z hz hno (by omega)
    unfold State.Safe at this
    rw [hf] at this
    exact hp.trans this
  · intro p x r y h hx hy
    have hn : q.log ≠ [] := by rintro h0; rw [h0] at h; simp at h
    have hyt : y.term ≤ lastTerm q.log := hq.log.le_last w.capped (h.subset (by simp))
    obtain ⟨z, hz, -, hf, hzt, hp⟩ :=
      w.chain _ p x r y (h.trans (hq.log.last hn)) hx hy
    rcases Nat.lt_or_ge z.term c.term with hlt | hge
    · have := w.safe z hz e he (by omega)
      unfold State.Safe at this
      rw [hf] at this
      exact hp.trans (this.trans hD)
    · have hzc : z.term = c.term := by omega
      have h1 : p ++ [x] <+: s.led c.term := hzc ▸ hp.trans (List.take_prefix _ _)
      rcases Nat.le_total (p ++ [x]).length c.seen.length with hl | hl
      · exact prefix_of_le h1 hc.seen hl
      · refine absurd (safe_of_holds hc hq ?_) unsafe_
        have h2 : c.seen <+: q.log :=
          (prefix_of_le hc.seen h1 hl).trans (.trans ⟨r ++ [y], by simp⟩ h)
        have h3 : (s.led c.term).take c.upto <+: c.seen :=
          prefix_of_le (List.take_prefix _ _) hc.seen (by have := hc.upto; simp; omega)
        exact h3.trans h2

/-- A replica that acknowledged what `c` found, and voted for `q` after that or
before it forgot the vote. -/
theorem core_meet (w : World initial s) {c : Cert V C} (hc : Found s c) {q : Request V C}
    (hq : Asked s q) (alive : ¬ s.Dead q) (last : lastTerm q.log ≤ c.term)
    (older : ∀ z ∈ s.certs, z.no < c.no → z.term < q.term → s.Safe z q)
    {a : Ack V} (ha : a ∈ s.acks) (full : a.empty = false) (at_ : a.term = c.term)
    (ai : c.upto ≤ a.index) (ano : a.no ≤ c.no) {b : Vote V C} (hb : b ∈ s.votes)
    (hbq : b.req = q) (who : b.voter = a.who) (lt : c.term < q.term)
    (h : b.hurt = false ∨ b.inc ≤ a.inc) : s.Safe c q := by
  have told := w.told a ha full
  have own : s.Own a.term a.index := by
    refine ⟨at_ ▸ hc.own.1, told.index, ?_⟩
    rw [at_]
    refine Nat.le_antisymm ?_ ?_
    · obtain ⟨e, he, ht⟩ : ∃ e ∈ (s.led c.term).take a.index,
          e.term = lastTerm ((s.led c.term).take a.index) := by
        apply lastTerm_mem
        intro h0
        have := congrArg List.length h0
        have h1 := hc.own.2.1
        have h2 : c.upto ≠ 0 := by
          intro h2; have := hc.own.2.2; have := hc.own.1; rw [h2] at *; simp at *; omega
        simp only [List.length_take, List.length_nil] at this
        omega
      exact ht ▸ w.capped _ _ (List.mem_of_mem_take he)
    · have h1 := hc.own.2.2
      have h2 : (s.led c.term).take c.upto <+: (s.led c.term).take a.index :=
        prefix_of_le (List.take_prefix _ _) (List.take_prefix _ _) (by simp; omega)
      have := ((w.fits c.term).of_prefix (List.take_prefix a.index _)).lastTerm_mono w.capped h2
      omega
  subst hbq
  rcases w.rel a ha full own b hb who (by omega) h with h | ⟨z, hz, h1, h2, h3, h4⟩ | h
  · have ht : lastTerm b.req.log = c.term := by
      simp only [Mark.le_def, ending_term] at h; omega
    have hl : a.index ≤ b.req.log.length := by
      simp only [Mark.le_def, ending_term, ending_index] at h; omega
    have hn : b.req.log ≠ [] := by
      intro h0; have := hc.own.1; rw [h0] at ht; simp at ht; omega
    have := hq.log.last hn
    rw [ht] at this
    exact safe_of_holds hc hq
      (prefix_of_le (List.take_prefix _ _) this (by simp; omega))
  · exact absurd (older z hz (by omega) h3) h4
  · exact absurd h alive

/-- **What a leader found out holds of whoever is elected later.** -/
theorem core (w : World initial s) {c : Cert V C} (hc : Found s c) {q : Request V C}
    (hq : Asked s q) {bs : List (Vote V C)} (cast : ∀ b ∈ bs, b ∈ s.votes) (won : Elects q bs)
    (alive : ¬ s.Dead q) (lt : c.term < q.term)
    (older : ∀ z ∈ s.certs, z.no < c.no → z.term < q.term → s.Safe z q)
    (mid : ∀ e ∈ s.elections, c.term < e.req.term → e.req.term < q.term → s.Safe c e.req) :
    s.Safe c q := by
  apply Classical.byContradiction
  intro bad
  rcases Nat.lt_or_ge c.term (lastTerm q.log) with last | last
  · obtain ⟨e, he, het⟩ := w.led_of_last hq.log (by omega)
    have := hq.term
    exact bad (w.safe_of_last hq he het (mid e he (by omega) (by omega)))
  obtain ⟨g, hg, gc, gq⟩ := w.overlap hc hq lt last bad older
  -- A holder that voted for `q` settles it.
  have settle : ∀ v, c.holders v = true → ∀ b ∈ bs, b.voter = v →
      (b.hurt = false ∨ ∀ a ∈ s.acks, a.empty = false → a.who = v → a.term = c.term →
        c.upto ≤ a.index → b.inc ≤ a.inc) → False := by
    intro v hv b hb hbv h
    obtain ⟨a, ha, h1, h2, h3, h4, h5⟩ := hc.held v hv
    exact bad (w.core_meet hc hq alive last older ha h1 h3 h4 h5 (cast b hb) (won.1 b hb)
      (hbv.trans h2.symm) lt (h.imp id fun h => h a ha h1 h2 h3 h4))
  have meets : Majority g c.holders → False := fun h => by
    obtain ⟨v, -, h1, h2⟩ := meet h (won.blocks gq)
    obtain ⟨b, hb, h3, h4⟩ := sound_iff.1 h2
    exact settle v h1 b hb h3 (.inl h4)
  cases hf : c.finding with
  | commit =>
    have := hc.commit hf
    rcases gc with rfl | rfl
    · exact meets this.1
    · exact meets this.2
  | vouch u k =>
    obtain ⟨hk, hbl⟩ := hc.vouch u k hf
    have hbl : Blocks g c.holders := by
      rcases gc with rfl | rfl
      · exact hbl.1
      · exact hbl.2
    have before : q.at_ u < k := by
      unfold State.Safe at bad; rw [hf] at bad; simpa using bad
    rcases won.kinds gq with h | ⟨hr, all⟩
    · obtain ⟨v, -, h1, h2⟩ := meet h hbl
      obtain ⟨b, hb, h3, h4⟩ := sound_iff.1 h1
      exact settle v h2 b hb h3 (.inl h4)
    · -- A holder in the revival voted in the incarnation that `q` names, which
      -- is no later than its acknowledgement.
      obtain ⟨v, hv, h1⟩ := hbl.some hg
      obtain ⟨b, hb, h2⟩ := all v hv
      refine settle v h1 b hb h2 (.inr ?_)
      intro a ha full who term index
      have hbq := won.1 b hb
      have h3 := (w.cast b (cast b hb)).named (hbq ▸ hr)
      have h4 := hq.named v
      have h0 : 0 < c.upto := by
        rcases Nat.eq_zero_or_pos c.upto with h | h
        · have := hc.own.2.2; have := hc.own.1; rw [h] at *; simp at *; omega
        · exact h
      have h5 := (w.told a ha full).born c.upto h0 index
      have h6 := hq.order c.term c.upto h0 hc.own.2.1
      have h7 : q.at_ v ≤ s.born c.term c.upto v := by
        rcases h6 with h6 | h6
        · exact h6 v
        · have := h6 u; omega
      rw [hbq, h2] at h3; rw [term, who] at h5
      omega

/-- **No two candidates of one term are elected.** -/
theorem only (w : World initial s) {q : Request V C} (hqs : q ∈ s.reqs)
    {bs : List (Vote V C)} (cast : ∀ b ∈ bs, b ∈ s.votes) (won : Elects q bs)
    (alive : ¬ s.Dead q) (safe : ∀ z ∈ s.certs, z.term < q.term → s.Safe z q)
    {e : Election V C} (he : e ∈ s.elections) (term : e.req.term = q.term) : e.req = q := by
  apply Classical.byContradiction
  intro ne
  have we := w.won e he
  have hq := w.asked q hqs
  have hr := w.asked _ we.req
  have chains : ∀ {r r' : Request V C}, Asked s r → r.term = r'.term →
      (∀ z ∈ s.certs, z.term < r'.term → s.Safe z r') →
      ∀ p x l y, p ++ [x] ++ l ++ [y] <+: r.log → x.isChange = true → y.isChange = true →
        p ++ [x] <+: r'.log := by
    intro r r' ar ht hs p x l y h hx hy
    have hn : r.log ≠ [] := by rintro h0; rw [h0] at h; simp at h
    have h1 : y.term ≤ lastTerm r.log := ar.log.le_last w.capped (h.subset (by simp))
    have h2 := ar.term
    obtain ⟨z, hz, -, hf, hzt, hp⟩ := w.chain _ p x l y (h.trans (ar.log.last hn)) hx hy
    have := hs z hz (by omega)
    unfold State.Safe at this
    rw [hf] at this
    exact hp.trans this
  have hse : ∀ z ∈ s.certs, z.term < e.req.term → s.Safe z e.req := fun z hz => w.safe z hz e he
  obtain ⟨g, hg, ge, gq⟩ := shared (f := first initial) (w.linked hr) (w.linked hq)
    (w.zero ▸ hr.first) (w.zero ▸ hq.first) rfl (chains hr term safe) (chains hq term.symm hse)
  -- Whoever voted for both did so in two incarnations, and lost much in the
  -- first: the earlier candidate never wins.
  have clash : ∀ b ∈ s.votes, ∀ b' ∈ s.votes, b.voter = b'.voter → b.inc < b'.inc →
      b'.hurt = false → (b.req = q ∧ b'.req = e.req ∨ b.req = e.req ∧ b'.req = q) → False := by
    intro b hb b' hb' hv hi hs hw
    have ht : b.req.term = b'.req.term := by
      rcases hw with ⟨h1, h2⟩ | ⟨h1, h2⟩ <;> rw [h1, h2] <;> omega
    rcases w.older b hb b' hb' hv ht hi hs with h | ⟨z, hz, -, -, h1, h2⟩ | h
    · rcases hw with ⟨h1, h2⟩ | ⟨h1, h2⟩
      · exact ne (by rw [← h1, ← h2, h])
      · exact ne (by rw [← h1, ← h2, h])
    · rcases hw with ⟨h3, -⟩ | ⟨h3, -⟩
      · rw [h3] at h1 h2; exact h2 (safe z hz h1)
      · rw [h3] at h1 h2; exact h2 (hse z hz h1)
    · rcases hw with ⟨h3, -⟩ | ⟨h3, -⟩
      · rw [h3] at h; exact alive h
      · rw [h3] at h; exact h.2 e he rfl
  have apart : ∀ b ∈ e.ballots, ∀ b' ∈ bs, b.voter = b'.voter → b.inc ≠ b'.inc := by
    intro b hb b' hb' hv hi
    have h1 := we.elects.1 b hb
    have h2 := won.1 b' hb'
    have h3 : b.req.term = b'.req.term := by rw [h1, h2, term]
    have h4 := w.same b (we.cast b hb) b' (cast b' hb') hv h3 hi
    exact ne (by rw [← h1, ← h2, h4])
  have both : ∀ v, sound e.ballots v = true → sound bs v = true → False := by
    intro v h1 h2
    obtain ⟨b, hb, h3, h4⟩ := sound_iff.1 h1
    obtain ⟨b', hb', h5, h6⟩ := sound_iff.1 h2
    have hv := h3.trans h5.symm
    rcases Nat.lt_or_gt_of_ne (apart b hb b' hb' hv) with h | h
    · exact clash b (we.cast b hb) b' (cast b' hb') hv h h6
        (.inr ⟨we.elects.1 b hb, won.1 b' hb'⟩)
    · exact clash b' (cast b' hb') b (we.cast b hb) hv.symm h h4
        (.inl ⟨won.1 b' hb', we.elects.1 b hb⟩)
  rcases we.elects.kinds ge with h | ⟨hre, alle⟩
  · obtain ⟨v, -, h1, h2⟩ := meet h (won.blocks gq)
    exact both v h1 h2
  rcases won.kinds gq with h | ⟨hrq, allq⟩
  · obtain ⟨v, -, h1, h2⟩ := meet h (we.elects.blocks ge)
    exact both v h2 h1
  -- Two revivals: each voter voted in the incarnation that both name.
  have named : ∀ {r : Request V C} {b : Vote V C}, Asked s r → b ∈ s.votes → b.req = r →
      r.revive = true → b.inc = r.at_ b.voter := by
    intro r b ar hb hbr hr
    have h1 := w.cast b hb
    have h2 := h1.named (hbr ▸ hr)
    have h3 := h1.at_
    have h4 := ar.named b.voter
    rw [hbr] at h2 h3; omega
  rcases w.order _ we.req q hqs with h | h
  · obtain ⟨v, hv, h1⟩ := (won.blocks gq).some hg
    obtain ⟨b', hb', h2, h3⟩ := sound_iff.1 h1
    obtain ⟨b, hb, h4⟩ := alle v hv
    have h5 := named hr (we.cast b hb) (we.elects.1 b hb) hre
    have h6 := named hq (cast b' hb') (won.1 b' hb') hrq
    have h7 := apart b hb b' hb' (h4.trans h2.symm)
    have h8 := h v
    rw [h4] at h5; rw [h2] at h6
    exact clash b (we.cast b hb) b' (cast b' hb') (h4.trans h2.symm) (by omega) h3
      (.inr ⟨we.elects.1 b hb, won.1 b' hb'⟩)
  · obtain ⟨v, hv, h1⟩ := (we.elects.blocks ge).some hg
    obtain ⟨b, hb, h2, h3⟩ := sound_iff.1 h1
    obtain ⟨b', hb', h4⟩ := allq v hv
    have h5 := named hr (we.cast b hb) (we.elects.1 b hb) hre
    have h6 := named hq (cast b' hb') (won.1 b' hb') hrq
    have h7 := apart b hb b' hb' (h2.trans h4.symm)
    have h8 := h v
    rw [h2] at h5; rw [h4] at h6
    exact clash b' (cast b' hb') b (we.cast b hb) (h4.trans h2.symm) (by omega) h3
      (.inl ⟨won.1 b' hb', we.elects.1 b hb⟩)

end World
end Raft
