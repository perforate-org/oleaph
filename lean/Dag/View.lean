import Dag.History

/-!
# Two views decide alike

No run and no time here: any two sets of blocks that members may hold decide
a slot alike, as soon as both decide it.
-/

namespace Dag
variable {K : Committee} {B : Type} [DecidableEq B] {C : Content K B}

/-- The blocks made, as far as safety needs to know of them. -/
structure World (C : Content K B) (faulty : Fin K.n → Bool) (made : B → Prop) : Prop where
  few : count faulty ≤ K.f
  /-- An honest member makes one block a round. -/
  single : ∀ x y, made x → made y → faulty (C.author x) = false →
    C.author x = C.author y → C.round x = C.round y → x = y
  /-- Each of its blocks comes after its last. -/
  chain : ∀ x y, made x → made y → faulty (C.author x) = false →
    C.author x = C.author y → C.round y < C.round x →
    ∃ q ∈ C.refs x, C.author q = C.author x ∧ C.round y ≤ C.round q

/-- A claim that some member checked before it took in the block with it. -/
def Shown (C : Content K B) (made : B → Prop) (s : Slot) (c : Claim B) : Prop :=
  ∃ E : List B, (∀ x ∈ E, made x) ∧ (∀ x ∈ E, Sound C x) ∧ shows C E s c = true

/-- What a member holds, complete from round `m` on: the blocks of earlier
rounds may be missing. -/
structure View (C : Content K B) (made : B → Prop) (m : Nat) (D : List B) : Prop where
  known : ∀ x ∈ D, made x
  sound : ∀ x ∈ D, Sound C x
  closed : ∀ x ∈ D, ∀ q ∈ C.refs x, m ≤ C.round q → q ∈ D
  claims : ∀ x ∈ D, ∀ s : Slot, ∀ c, m ≤ s.round → s.rank < K.ranks →
    claims C s c x = true → Shown C made s c

variable {faulty : Fin K.n → Bool} {made : B → Prop}

theorem votes_iff {t x : B} :
    votes C t x = true ↔ C.round x = C.round t + 1 ∧ t ∈ C.refs x := by
  simp [votes]

omit [DecidableEq B] in
theorem inSlot_iff {s : Slot} {b : B} :
    inSlot C s b = true ↔ C.round b = s.round ∧ C.author b = K.leader s.round s.rank := by
  simp [inSlot]

/-- Two blocks of a slot that enough members' blocks vote for are one: some
honest member votes for both, in one block, which refers to one block of an
author and round. -/
theorem one_voted (W : World C faulty made) {s : Slot} {t t' : B} {E E' : List B}
    (hE : ∀ x ∈ E, made x) (hE' : ∀ x ∈ E', made x) (sound : ∀ x ∈ E', Sound C x)
    (ht : inSlot C s t = true) (ht' : inSlot C s t' = true)
    (enough : K.n + K.f < tally C E (votes C t) + tally C E' (votes C t')) : t = t' := by
  obtain ⟨v, h, h', hv⟩ := meet (c := faulty) (by have := W.few; exact Nat.lt_of_le_of_lt (by omega) enough)
  obtain ⟨x, hx, xa, xv⟩ := by'_iff.mp h
  obtain ⟨y, hy, ya, yv⟩ := by'_iff.mp h'
  rw [votes_iff] at xv yv
  rw [inSlot_iff] at ht ht'
  have : x = y := W.single x y (hE x hx) (hE' y hy) (by rw [xa]; exact hv) (by rw [xa, ya])
    (by omega)
  subst this
  exact (sound x hy).once xv.2 yv.2 (by rw [ht.2, ht'.2]) (by omega)

/-- Enough members do not both vote for a block of a slot and to skip it. -/
theorem not_both (W : World C faulty made) {s : Slot} {t : B} {E E' : List B}
    (hE : ∀ x ∈ E, made x) (hE' : ∀ x ∈ E', made x) (ht : inSlot C s t = true)
    (enough : K.n + K.f < tally C E (votes C t) + tally C E' (skips C s)) : False := by
  obtain ⟨v, h, h', hv⟩ := meet (c := faulty) (by have := W.few; exact Nat.lt_of_le_of_lt (by omega) enough)
  obtain ⟨x, hx, xa, xv⟩ := by'_iff.mp h
  obtain ⟨y, hy, ya, yv⟩ := by'_iff.mp h'
  rw [votes_iff] at xv
  simp only [skips, Bool.and_eq_true, beq_iff_eq, List.all_eq_true, Bool.not_eq_true'] at yv
  have := (inSlot_iff.mp ht).1
  have : x = y := W.single x y (hE x hx) (hE' y hy) (by rw [xa]; exact hv) (by rw [xa, ya])
    (by omega)
  subst this
  have := yv.2 t xv.2
  simp [ht] at this

theorem Shown.commit {s : Slot} {t : B} (h : Shown C made s (.commit t)) :
    ∃ E : List B, (∀ x ∈ E, made x) ∧ (∀ x ∈ E, Sound C x) ∧ inSlot C s t = true ∧
      K.quorum ≤ tally C E (votes C t) := by
  obtain ⟨E, h1, h2, h⟩ := h
  simp only [shows, Bool.and_eq_true, decide_eq_true_eq] at h
  exact ⟨E, h1, h2, h.1.2, h.2⟩

theorem Shown.skip {s : Slot} (h : Shown C made s (.skip : Claim B)) :
    ∃ E : List B, (∀ x ∈ E, made x) ∧ K.quorum ≤ tally C E (skips C s) := by
  obtain ⟨E, h1, _, h⟩ := h
  simp only [shows, decide_eq_true_eq] at h
  exact ⟨E, h1, h⟩

theorem one_shown (W : World C faulty made) {s : Slot} {t t' : B}
    (h : Shown C made s (.commit t)) (h' : Shown C made s (.commit t')) : t = t' := by
  obtain ⟨E, h1, _, h3, h4⟩ := h.commit
  obtain ⟨E', h1', h2', h3', h4'⟩ := h'.commit
  exact one_voted W h1 h1' h2' h3 h3' (by have := K.quorums; omega)

theorem not_both_shown (W : World C faulty made) {s : Slot} {t : B}
    (h : Shown C made s (.commit t)) (h' : Shown C made s (.skip : Claim B)) : False := by
  obtain ⟨E, h1, _, h3, h4⟩ := h.commit
  obtain ⟨E', h1', h4'⟩ := h'.skip
  exact not_both W h1 h1' h3 (by have := K.quorums; omega)

/-! ## What settles a slot at once -/

/-- What decides a slot without an anchor, seen from outside: it binds every
member, whatever it holds. -/
inductive Firm (C : Content K B) (made : B → Prop) (s : Slot) : Decision B → Prop
  /-- `n - p` members' blocks vote for `t`, whoever holds them. -/
  | fast (t : B) (E : List B) (hE : ∀ x ∈ E, made x) (ht : inSlot C s t = true)
      (enough : K.fastQuorum ≤ tally C E (votes C t)) : Firm C made s (.commit t)
  /-- A quorum's blocks claim that `t` is committed. -/
  | slow (t : B) (E : List B) (hE : ∀ x ∈ E, made x) (shown : Shown C made s (.commit t))
      (enough : K.quorum ≤ tally C E (claims C s (.commit t))) : Firm C made s (.commit t)
  /-- A quorum's blocks claim that the slot is skipped. -/
  | skip (E : List B) (hE : ∀ x ∈ E, made x) (shown : Shown C made s (.skip : Claim B))
      (enough : K.quorum ≤ tally C E (claims C s .skip)) : Firm C made s .skip

/-- The votes that a firm commit rests on. -/
theorem Firm.voted {s : Slot} {t : B} (h : Firm C made s (.commit t)) :
    ∃ E : List B, (∀ x ∈ E, made x) ∧ inSlot C s t = true ∧
      K.n + K.f < tally C E (votes C t) + K.quorum := by
  cases h with
  | fast t E hE ht enough =>
    exact ⟨E, hE, ht, by have := K.fast_and_quorum; omega⟩
  | slow t E hE shown _ =>
    obtain ⟨E', h1, _, h3, h4⟩ := shown.commit
    exact ⟨E', h1, h3, by have := K.quorums; omega⟩

theorem Firm.of_shown (W : World C faulty made) {s : Slot} {t t' : B}
    (h : Firm C made s (.commit t)) (h' : Shown C made s (.commit t')) : t = t' := by
  obtain ⟨E, h1, h2, h3⟩ := h.voted
  obtain ⟨E', h1', h2', h3', h4'⟩ := h'.commit
  exact one_voted W h1 h1' h2' h2 h3' (by omega)

theorem Firm.not_skip (W : World C faulty made) {s : Slot} {t : B}
    (h : Firm C made s (.commit t)) (h' : Shown C made s (.skip : Claim B)) : False := by
  obtain ⟨E, h1, h2, h3⟩ := h.voted
  obtain ⟨E', h1', h4'⟩ := h'.skip
  exact not_both W h1 h1' h2 (by omega)

/-! ## What an anchor's history holds -/

/-- An honest member's block of round `r` is in the history of each block that
reaches a later one of that member. -/
theorem down (W : World C faulty made) {m : Nat} {D : List B} (V : View C made m D) {a y : B}
    (ha : a ∈ D) (hy : made y) (honest : faulty (C.author y) = false) (hm : m ≤ C.round y) :
    ∀ k z, C.round z ≤ k → Reach C D a z → C.author z = C.author y → C.round y ≤ C.round z →
      Reach C D a y := by
  intro k
  induction k with
  | zero =>
    intro z hk hz hza hr
    have := W.single z y (V.known z (hz.mem ha)) hy (by rw [hza]; exact honest) hza (by omega)
    exact this ▸ hz
  | succ k ih =>
    intro z hk hz hza hr
    have hD := hz.mem ha
    by_cases h : C.round z = C.round y
    · have := W.single z y (V.known z hD) hy (by rw [hza]; exact honest) hza h
      exact this ▸ hz
    · obtain ⟨q, hq, hqa, hqr⟩ := W.chain z y (V.known z hD) hy (by rw [hza]; exact honest) hza
        (by omega)
      have := (V.sound z hD).earlier hq
      exact ih q (by omega) (.ref hz hq (V.closed z hD q hq (by omega))) (by rw [hqa, hza]) hqr

/-- An anchor of `s`: a leader block, three rounds after it or later. -/
structure Anchor (C : Content K B) (D : List B) (s : Slot) (a : B) : Prop where
  mem : a ∈ D
  later : s.round + 3 ≤ C.round a
  leads : leads C a = true

/-- An anchor's history holds the block of an honest member among any of
enough of them, of a round between. -/
theorem in_history (W : World C faulty made) {m : Nat} {D : List B} (V : View C made m D)
    {s : Slot} {a : B} (A : Anchor C D s a) (hm : m ≤ s.round) {E : List B}
    (hE : ∀ x ∈ E, made x) {q : B → Bool} {r : Nat} (hr : ∀ x, q x = true → C.round x = r)
    (low : s.round ≤ r) (high : r ≤ s.round + 2)
    (enough : K.n + K.f < tally C E q + K.quorum) :
    ∃ x, x ∈ history C D a ∧ q x = true ∧ faulty (C.author x) = false ∧ made x := by
  have later := A.later
  have F : Formed C a := by
    rcases V.sound a A.mem with h | ⟨h, _⟩
    · exact h
    · omega
  have sweep := F.sweep A.leads (by omega)
  obtain ⟨v, h, h', hv⟩ := meet (a := by' C E q)
    (b := by' C (C.refs a) fun q => C.round q + 1 == C.round a) (c := faulty)
    (by have := W.few; simp only [tally] at enough sweep; omega)
  obtain ⟨x, hx, xa, xq⟩ := by'_iff.mp h
  obtain ⟨z, hz, za, zr⟩ := by'_iff.mp h'
  simp only [beq_iff_eq] at zr
  have := hr x xq
  refine ⟨x, (mem_history A.mem V.sound).mpr ?_, xq, by rw [xa]; exact hv, hE x hx⟩
  exact down W V A.mem (hE x hx) (by rw [xa]; exact hv) (by omega) _ z (Nat.le_refl _)
    (.ref .self hz (V.closed a A.mem z hz (by omega))) (by rw [za, xa]) (by omega)

/-- What an anchor's history shows is true. -/
theorem history_shown {m : Nat} {D : List B} (V : View C made m D) {s : Slot} {a : B}
    (ha : a ∈ D) (hm : m ≤ s.round) (hk : s.rank < K.ranks) {c : Claim B}
    (h : (history C D a).any (claims C s c) = true) : Shown C made s c := by
  obtain ⟨x, hx, hc⟩ := List.any_eq_true.mp h
  exact V.claims x (((mem_history ha V.sound).mp hx).mem ha) s c hm hk hc

/-- A block that a firm commit rests on is in every anchor's history. -/
theorem firm_in_history (W : World C faulty made) {m : Nat} {D : List B} (V : View C made m D)
    {s : Slot} {a t : B} (A : Anchor C D s a) (hm : m ≤ s.round)
    (F : Firm C made s (.commit t)) : t ∈ history C D a := by
  obtain ⟨E, hE, ht, enough⟩ := F.voted
  have htr := (inSlot_iff.mp ht).1
  obtain ⟨x, hx, xq, _, _⟩ := in_history W V A hm hE (r := s.round + 1)
    (fun x hx => by rw [(votes_iff.mp hx).1, htr]) (by omega) (by omega) enough
  rw [mem_history A.mem V.sound] at hx ⊢
  have ref := (votes_iff.mp xq).2
  exact .ref hx ref (V.closed x (hx.mem A.mem) t ref (by omega))

/-- A block with the votes of the fast path is never eliminated: only `f + p`
members can seem not to vote for it, the leader among them if it made two
blocks. -/
theorem not_eliminated (W : World C faulty made) {s : Slot} {t : B} {E H : List B}
    (hE : ∀ x ∈ E, made x) (hH : ∀ x ∈ H, made x) (tm : made t) (ht : inSlot C s t = true)
    (enough : K.fastQuorum ≤ tally C E (votes C t)) : eliminated C H s t = false := by
  have htr := inSlot_iff.mp ht
  -- An honest member that votes for `t` never shows otherwise.
  have against : ∀ v, by' C H (opposes C s t) v = true → by' C E (votes C t) v = true →
      faulty v = true := by
    intro v h h'
    cases hv : faulty v
    · obtain ⟨x, hx, xa, xo⟩ := by'_iff.mp h
      obtain ⟨y, hy, ya, yv⟩ := by'_iff.mp h'
      rw [votes_iff] at yv
      simp only [opposes, passes, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq,
        Bool.not_eq_true', decide_eq_true_eq, List.all_eq_true, bne_iff_ne] at xo
      rcases xo with ⟨xr, no⟩ | ⟨xr, no⟩
      · have : x = y := W.single x y (hH x hx) (hE y hy) (by rw [xa]; exact hv)
          (by rw [xa, ya]) (by omega)
        subst this
        simp [yv.2] at no
      · obtain ⟨q, hq, qa, qr⟩ := W.chain x y (hH x hx) (hE y hy) (by rw [xa]; exact hv)
          (by rw [xa, ya]) (by omega)
        rcases no q hq with h | h
        · exact absurd qa h
        · omega
    · rfl
  have few := W.few
  have third := K.third
  have spare := K.spare
  have most := count_outside against
  simp only [tally, Committee.fastQuorum] at enough
  simp only [eliminated, Bool.or_eq_false_iff, decide_eq_false_iff_not, Bool.and_eq_false_iff]
  refine ⟨by omega, ?_⟩
  cases two : H.any fun d => inSlot C s d && d != t
  · exact .inl rfl
  · right
    obtain ⟨d, hd, h⟩ := List.any_eq_true.mp two
    simp only [Bool.and_eq_true, bne_iff_ne] at h
    have hdr := inSlot_iff.mp h.1
    have liar : faulty (K.leader s.round s.rank) = true := by
      cases hl : faulty (K.leader s.round s.rank)
      · exact absurd (W.single d t (hH d hd) tm (by rw [hdr.2]; exact hl) (by rw [hdr.2, htr.2])
          (by omega)) h.2
      · rfl
    have less := count_except liar
    have := count_outside (a := fun v => by' C H (opposes C s t) v && v != K.leader s.round s.rank)
      (b := by' C E (votes C t)) (c := fun v => faulty v && v != K.leader s.round s.rank)
      fun v h h' => by
        simp only [Bool.and_eq_true] at h ⊢
        exact ⟨against v h.1 h', h.2⟩
    omega

/-- An anchor settles a slot as what binds it says, or leaves it. -/
theorem anchored_firm (W : World C faulty made) {m : Nat} {D : List B} (V : View C made m D)
    {s : Slot} {a : B} (A : Anchor C D s a) (hm : m ≤ s.round) (hk : s.rank < K.ranks)
    {d : Decision B} (F : Firm C made s d) :
    anchored C (history C D a) s = some d ∨ anchored C (history C D a) s = none := by
  have true' : ∀ c, (history C D a).any (claims C s c) = true → Shown C made s c :=
    fun c => history_shown V A.mem hm hk
  have hH : ∀ x ∈ history C D a, made x := fun x hx =>
    V.known x (((mem_history A.mem V.sound).mp hx).mem A.mem)
  have claimed : ∀ {E : List B} {c : Claim B}, (∀ x ∈ E, made x) →
      K.quorum ≤ tally C E (claims C s c) → (history C D a).any (claims C s c) = true := by
    intro E c hE enough
    obtain ⟨x, hx, xq, _⟩ := in_history W V A hm hE (r := s.round + 2) (q := claims C s c)
      (fun x hx => by simp only [claims, Bool.and_eq_true, beq_iff_eq] at hx; exact hx.1)
      (by omega) (by omega) (by have := K.quorums; omega)
    exact List.any_eq_true.mpr ⟨x, hx, xq⟩
  cases d with
  | undecided => cases F
  | skip =>
    cases F with
    | skip E hE shown enough =>
      left
      unfold anchored
      split
      · next t h =>
        have := List.find?_some h
        simp only [Bool.and_eq_true] at this
        exact (not_both_shown W (true' _ this.2) shown).elim
      · simp [claimed hE enough]
  | commit t =>
    have tH := firm_in_history W V A hm F
    obtain ⟨_, _, ht, _⟩ := F.voted
    unfold anchored
    split
    · next t' h =>
      have := List.find?_some h
      simp only [Bool.and_eq_true] at this
      rw [F.of_shown W (true' _ this.2)]
      exact .inl rfl
    · next h =>
      split
      · next h' => exact (F.not_skip W (true' _ h')).elim
      · cases F with
        | slow _ E hE shown enough =>
          have := List.find?_eq_none.mp h t tH
          simp [ht, claimed hE enough] at this
        | fast _ E hE _ enough =>
          have kept : t ∈ (history C D a).filter fun t =>
              inSlot C s t && !eliminated C (history C D a) s t := by
            simp [tH, ht, not_eliminated W hE hH (hH t tH) ht enough]
          split
          · next h => simp [h] at kept
          · next u more h =>
            rw [h] at kept
            split
            · next all =>
              left
              rcases List.mem_cons.mp kept with h | h
              · rw [h]
              · have := List.all_eq_true.mp all t h
                simp only [beq_iff_eq] at this
                rw [this]
            · exact .inr rfl

/-! ## The decisions of a view -/

theorem slotAt_mono (K : Committee) {i j : Nat} (h : i ≤ j) :
    (slotAt K i).round ≤ (slotAt K j).round := by
  have := Nat.div_le_div_right (c := K.ranks) h
  simp only [slotAt]; omega

theorem slotAt_rank (K : Committee) (i : Nat) : (slotAt K i).rank < K.ranks :=
  Nat.mod_lt _ K.ranks_pos

omit [DecidableEq B] in
theorem leads_of_inSlot {i : Nat} {b : B} (h : inSlot C (slotAt K i) b = true) :
    leads C b = true := by
  obtain ⟨hr, ha⟩ := inSlot_iff.mp h
  simp only [leads, Bool.and_eq_true, decide_eq_true_eq, List.any_eq_true, List.mem_range,
    beq_iff_eq]
  refine ⟨by rw [hr]; exact Nat.le_add_right 1 _, (slotAt K i).rank, slotAt_rank K i, ?_⟩
  rw [hr, ha]

/-- Each commit among the decisions `L` of the slots from `j` on is of a block
of `D` of its slot. -/
def Placed (C : Content K B) (D : List B) (j : Nat) (L : List (Decision B)) : Prop :=
  ∀ x a, L[x]? = some (.commit a) → a ∈ D ∧ inSlot C (slotAt K (j + x)) a = true

omit [DecidableEq B] in
theorem Placed.tail {D : List B} {j : Nat} {d : Decision B} {L : List (Decision B)}
    (h : Placed C D j (d :: L)) : Placed C D (j + 1) L := by
  intro x a hx
  have := h (x + 1) a (by simpa using hx)
  rwa [show j + (x + 1) = j + 1 + x by omega] at this

omit [DecidableEq B] in
theorem Placed.anchor {D : List B} {s : Slot} {j : Nat} {a : B} {L : List (Decision B)}
    (h : Placed C D j (.commit a :: L)) (later : ¬(slotAt K j).round < s.round + 3) :
    Anchor C D s a := by
  obtain ⟨mem, ha⟩ := h 0 a (by simp)
  have := (inSlot_iff.mp ha).1
  exact ⟨mem, by simp only [Nat.add_zero] at this; omega, leads_of_inSlot ha⟩

theorem anchored_placed {D : List B} (sound : ∀ x ∈ D, Sound C x) {s : Slot} {a t : B}
    (ha : a ∈ D) (h : anchored C (history C D a) s = some (.commit t)) :
    t ∈ D ∧ inSlot C s t = true := by
  have sub : ∀ x ∈ history C D a, x ∈ D := fun x hx => ((mem_history ha sound).mp hx).mem ha
  unfold anchored at h
  split at h
  · next u hu =>
    have := List.find?_some hu
    simp only [Bool.and_eq_true] at this
    simp only [Option.some.injEq, Decision.commit.injEq] at h
    subst h
    exact ⟨sub _ (List.mem_of_find?_eq_some hu), this.1⟩
  · split at h
    · simp at h
    · split at h
      · simp at h
      · next u more hu =>
        split at h
        · simp only [Option.some.injEq, Decision.commit.injEq] at h
          subst h
          have : u ∈ (history C D a).filter fun t =>
              inSlot C s t && !eliminated C (history C D a) s t := by rw [hu]; simp
          simp only [List.mem_filter, Bool.and_eq_true] at this
          exact ⟨sub _ this.1, this.2.1⟩
        · simp at h

theorem indirect_placed {D : List B} (sound : ∀ x ∈ D, Sound C x) {s : Slot} {t : B}
    (L : List (Decision B)) : ∀ j, Placed C D j L → indirect C D s j L = .commit t →
      t ∈ D ∧ inSlot C s t = true := by
  induction L with
  | nil => intro j _ h; simp [indirect] at h
  | cons d L ih =>
    intro j hL h
    unfold indirect at h
    split at h
    · exact ih _ hL.tail h
    · next later =>
      split at h
      · exact ih _ hL.tail h
      · simp at h
      · next a =>
        have A := hL.anchor later
        split at h
        · next d' hd => subst h; exact anchored_placed sound A.mem hd
        · exact ih _ hL.tail h

/-- How `decideAt` comes to what it does: by what binds the slot, or else by
the anchors. -/
theorem decideAt_cases {m : Nat} {D : List B} (V : View C made m D) {i : Nat}
    (hm : m ≤ (slotAt K i).round) (L : List (Decision B)) :
    (Firm C made (slotAt K i) (decideAt C D i L) ∧
      ∀ t, decideAt C D i L = .commit t → t ∈ D ∧ inSlot C (slotAt K i) t = true) ∨
    decideAt C D i L = indirect C D (slotAt K i) (i + 1) L := by
  have claimed : ∀ c, K.quorum ≤ tally C D (claims C (slotAt K i) c) →
      Shown C made (slotAt K i) c := by
    intro c h
    obtain ⟨v, hv⟩ := exists_of_count_pos (Nat.lt_of_lt_of_le K.quorum_pos h)
    obtain ⟨x, hx, _, hc⟩ := by'_iff.mp hv
    exact V.claims x hx _ c hm (slotAt_rank K i) hc
  unfold decideAt
  simp only
  split
  · next t h =>
    have := List.find?_some h
    simp only [Bool.and_eq_true, decide_eq_true_eq] at this
    refine .inl ⟨.fast t D V.known this.1 this.2, fun u hu => ?_⟩
    simp only [Decision.commit.injEq] at hu
    exact hu ▸ ⟨List.mem_of_find?_eq_some h, this.1⟩
  · split
    · next t h =>
      have := List.find?_some h
      simp only [Bool.and_eq_true, decide_eq_true_eq] at this
      refine .inl ⟨.slow t D V.known (claimed _ this.2) this.2, fun u hu => ?_⟩
      simp only [Decision.commit.injEq] at hu
      exact hu ▸ ⟨List.mem_of_find?_eq_some h, this.1⟩
    · split
      · next h => exact .inl ⟨.skip D V.known (claimed _ h) h, by simp⟩
      · exact .inr rfl

theorem decisions_placed {m : Nat} {D : List B} (V : View C made m D) (k : Nat) :
    ∀ i, m ≤ (slotAt K i).round → Placed C D i (decisions C D i k) := by
  induction k with
  | zero => intro i _ x a h; simp [decisions] at h
  | succ k ih =>
    intro i hm x a h
    have rest := ih (i + 1) (Nat.le_trans hm (slotAt_mono K (by omega)))
    simp only [decisions] at h
    cases x with
    | zero =>
      simp only [List.getElem?_cons_zero, Option.some.injEq] at h
      rcases decideAt_cases V hm (decisions C D (i + 1) k) with ⟨_, h'⟩ | h'
      · exact h' a h
      · exact indirect_placed V.sound _ _ rest (h' ▸ h)
    | succ x =>
      have := rest x a (by simpa using h)
      rwa [show i + 1 + x = i + (x + 1) by omega] at this

theorem decided_placed {m : Nat} {D : List B} (V : View C made m D) {i k : Nat}
    (hm : m ≤ (slotAt K i).round) {t : B} (h : decided C D i k = .commit t) :
    t ∈ D ∧ inSlot C (slotAt K i) t = true :=
  decisions_placed V (k + 1) i hm 0 t (by simpa [decisions, decided] using h)

/-- What binds a slot, the anchors of every view decide, if they decide it. -/
theorem indirect_firm (W : World C faulty made) {m : Nat} {D : List B} (V : View C made m D)
    {s : Slot} (hm : m ≤ s.round) (hk : s.rank < K.ranks) {d : Decision B}
    (F : Firm C made s d) (L : List (Decision B)) : ∀ j, Placed C D j L →
      indirect C D s j L = d ∨ indirect C D s j L = .undecided := by
  induction L with
  | nil => intro j _; exact .inr rfl
  | cons e L ih =>
    intro j hL
    unfold indirect
    split
    · exact ih _ hL.tail
    · next later =>
      split
      · exact ih _ hL.tail
      · exact .inr rfl
      · have := anchored_firm W V (hL.anchor later) hm hk F
        split
        · next h => rw [h] at this; simp at this; exact .inl this
        · exact ih _ hL.tail

/-- What binds a slot is what every view decides, if it decides it. -/
theorem firm_binds (W : World C faulty made) {m : Nat} {D : List B} (V : View C made m D)
    {i : Nat} (hm : m ≤ (slotAt K i).round) {d : Decision B}
    (F : Firm C made (slotAt K i) d) (k : Nat) :
    decided C D i k = d ∨ decided C D i k = .undecided := by
  have rest := decisions_placed V k (i + 1) (Nat.le_trans hm (slotAt_mono K (by omega)))
  have ind := indirect_firm W V hm (slotAt_rank K i) F _ _ rest
  unfold decided decideAt
  simp only
  split
  · next t h =>
    have ht := List.find?_some h
    simp only [Bool.and_eq_true, decide_eq_true_eq] at ht
    left
    cases d with
    | undecided => cases F
    | skip =>
      cases F with
      | skip E hE shown _ =>
        exact ((Firm.fast t D V.known ht.1 ht.2).not_skip W shown).elim
    | commit u =>
      obtain ⟨E, hE, hu, enough⟩ := F.voted
      have : K.quorum ≤ K.fastQuorum := by
        have := K.spare; simp only [Committee.quorum, Committee.fastQuorum]; omega
      rw [one_voted W hE V.known V.sound hu ht.1 (by omega)]
  · have shown : ∀ c, K.quorum ≤ tally C D (claims C (slotAt K i) c) →
        Shown C made (slotAt K i) c := by
      intro c h
      obtain ⟨v, hv⟩ := exists_of_count_pos (Nat.lt_of_lt_of_le K.quorum_pos h)
      obtain ⟨x, hx, _, hc⟩ := by'_iff.mp hv
      exact V.claims x hx _ c hm (slotAt_rank K i) hc
    split
    · next t h =>
      have ht := List.find?_some h
      simp only [Bool.and_eq_true, decide_eq_true_eq] at ht
      left
      cases d with
      | undecided => cases F
      | skip =>
        cases F with
        | skip _ _ shown' _ => exact (not_both_shown W (shown _ ht.2) shown').elim
      | commit u => rw [F.of_shown W (shown _ ht.2)]
    · split
      · next h =>
        left
        cases d with
        | undecided => cases F
        | skip => rfl
        | commit u => exact (F.not_skip W (shown _ h)).elim
      · exact ind

/-! ## Two views -/

/-- An anchor reaches the same in two views, as far down as both are
complete. -/
theorem same_history {m : Nat} {D D' : List B} (V : View C made m D) (V' : View C made m D')
    {a x : B} (ha : a ∈ D) (ha' : a ∈ D') (hr : m ≤ C.round x) (h : x ∈ history C D a) :
    x ∈ history C D' a := by
  rw [mem_history ha V.sound] at h
  rw [mem_history ha' V'.sound]
  induction h with
  | self => exact .self
  | @ref y x hy hxy _ ih =>
    have := (V.sound y (hy.mem ha)).earlier hxy
    have hy' := ih (by omega)
    exact .ref hy' hxy (V'.closed y (hy'.mem ha') x hxy hr)

/-- Two histories that hold the same blocks from the round of `s` on settle
it alike. -/
theorem anchored_congr {s : Slot} {H H' : List B}
    (same : ∀ x, s.round ≤ C.round x → (x ∈ H ↔ x ∈ H'))
    (one : ∀ t t', H.any (claims C s (.commit t)) = true →
      H.any (claims C s (.commit t')) = true → t = t') :
    anchored C H s = anchored C H' s := by
  have any_eq : ∀ q : B → Bool, (∀ x, q x = true → s.round ≤ C.round x) → H.any q = H'.any q := by
    intro q hq
    rw [Bool.eq_iff_iff, List.any_eq_true, List.any_eq_true]
    exact ⟨fun ⟨x, hx, h⟩ => ⟨x, (same x (hq x h)).mp hx, h⟩,
      fun ⟨x, hx, h⟩ => ⟨x, (same x (hq x h)).mpr hx, h⟩⟩
  have claims_eq : ∀ c, H.any (claims C s c) = H'.any (claims C s c) := fun c =>
    any_eq _ fun x h => by simp only [claims, Bool.and_eq_true, beq_iff_eq] at h; omega
  have elim_eq : ∀ t, eliminated C H s t = eliminated C H' s t := by
    intro t
    have : by' C H (opposes C s t) = by' C H' (opposes C s t) := by
      funext v
      refine any_eq _ fun x h => ?_
      simp only [opposes, passes, Bool.or_eq_true, Bool.and_eq_true, beq_iff_eq,
        decide_eq_true_eq] at h
      rcases h.2 with h | h <;> omega
    have two : (H.any fun d => inSlot C s d && d != t) = H'.any fun d => inSlot C s d && d != t :=
      any_eq _ fun x h => by
        simp only [Bool.and_eq_true] at h
        have := (inSlot_iff.mp h.1).1; omega
    simp only [eliminated, this, two]
  have find_eq : (H.find? fun t => inSlot C s t && H.any (claims C s (.commit t))) =
      H'.find? fun t => inSlot C s t && H'.any (claims C s (.commit t)) := by
    have : (fun t => inSlot C s t && H.any (claims C s (.commit t))) =
        fun t => inSlot C s t && H'.any (claims C s (.commit t)) := by
      funext t; rw [claims_eq]
    rw [this]
    generalize hq : (fun t => inSlot C s t && H'.any (claims C s (.commit t))) = q
    have low : ∀ t, q t = true → s.round ≤ C.round t := by
      intro t ht; subst hq
      simp only [Bool.and_eq_true] at ht
      have := (inSlot_iff.mp ht.1).1; omega
    have uniq : ∀ t t', q t = true → q t' = true → t = t' := by
      intro t t' ht ht'; subst hq
      simp only [Bool.and_eq_true] at ht ht'
      exact one t t' (by rw [claims_eq]; exact ht.2) (by rw [claims_eq]; exact ht'.2)
    cases h : H.find? q with
    | none =>
      symm; rw [List.find?_eq_none]
      intro t ht hqt
      exact List.find?_eq_none.mp h t ((same t (low t hqt)).mpr ht) hqt
    | some t =>
      have hqt := List.find?_some h
      cases h' : H'.find? q with
      | none =>
        exact absurd hqt (List.find?_eq_none.mp h' t
          ((same t (low t hqt)).mp (List.mem_of_find?_eq_some h)))
      | some t' => rw [uniq t t' hqt (List.find?_some h')]
  unfold anchored
  rw [find_eq, claims_eq]
  split
  · rfl
  · split
    · rfl
    · have left_iff : ∀ t, t ∈ (H.filter fun t => inSlot C s t && !eliminated C H s t) ↔
          t ∈ H'.filter fun t => inSlot C s t && !eliminated C H' s t := by
        intro t
        simp only [List.mem_filter, elim_eq]
        constructor
        · rintro ⟨h, h'⟩
          simp only [Bool.and_eq_true] at h'
          have := (inSlot_iff.mp h'.1).1
          exact ⟨(same t (by omega)).mp h, by simpa using h'⟩
        · rintro ⟨h, h'⟩
          simp only [Bool.and_eq_true] at h'
          have := (inSlot_iff.mp h'.1).1
          exact ⟨(same t (by omega)).mpr h, by simpa using h'⟩
      generalize (H.filter fun t => inSlot C s t && !eliminated C H s t) = S at left_iff
      generalize (H'.filter fun t => inSlot C s t && !eliminated C H' s t) = S' at left_iff
      cases S with
      | nil =>
        cases S' with
        | nil => rfl
        | cons t' S' => exact absurd ((left_iff t').mpr List.mem_cons_self) (by simp)
      | cons t S =>
        cases S' with
        | nil => exact absurd ((left_iff t).mp List.mem_cons_self) (by simp)
        | cons t' S' =>
          simp only [List.all_eq_true, beq_iff_eq]
          by_cases h : ∀ x ∈ S, x = t
          · have all : ∀ x ∈ t' :: S', x = t := fun x hx =>
              (List.mem_cons.mp ((left_iff x).mpr hx)).elim id (h x)
            have e := all t' List.mem_cons_self
            subst e
            rw [ite_eq_left h, ite_eq_left fun x hx => all x (List.mem_cons_of_mem _ hx)]
          · rw [ite_eq_right h, ite_eq_right]
            intro h'
            have all : ∀ x ∈ t :: S, x = t' := fun x hx =>
              (List.mem_cons.mp ((left_iff x).mp hx)).elim id (h' x)
            exact h fun x hx => (all x (List.mem_cons_of_mem _ hx)).trans
              (all t List.mem_cons_self).symm

/-- Two lists of decisions that do not contradict each other. -/
def Alike (L L' : List (Decision B)) : Prop :=
  ∀ (x : Nat) (d d' : Decision B), L[x]? = some d → L'[x]? = some d' → d ≠ Decision.undecided → d' ≠ Decision.undecided → d = d'

omit [DecidableEq B] in
theorem Alike.tail {d d' : Decision B} {L L' : List (Decision B)} (h : Alike (d :: L) (d' :: L')) :
    Alike L L' := fun x e e' he he' => h (x + 1) e e' (by simpa using he) (by simpa using he')

theorem indirect_alike (W : World C faulty made) {m : Nat} {D D' : List B}
    (V : View C made m D) (V' : View C made m D') {s : Slot} (hm : m ≤ s.round)
    (hk : s.rank < K.ranks) (L : List (Decision B)) :
    ∀ L' j, Placed C D j L → Placed C D' j L' → Alike L L' →
      indirect C D s j L ≠ .undecided → indirect C D' s j L' ≠ .undecided →
      indirect C D s j L = indirect C D' s j L' := by
  induction L with
  | nil => intro L' j _ _ _ h; simp [indirect] at h
  | cons d L ih =>
    intro L' j hL hL' alike h h'
    cases L' with
    | nil => simp [indirect] at h'
    | cons d' L' =>
      unfold indirect at h h' ⊢
      by_cases early : (slotAt K j).round < s.round + 3
      · simp only [ite_eq_left early] at h h' ⊢
        exact ih _ _ hL.tail hL'.tail alike.tail h h'
      · simp only [ite_eq_right early] at h h' ⊢
        have hd : d ≠ .undecided := by rintro rfl; simp at h
        have hd' : d' ≠ .undecided := by rintro rfl; simp at h'
        have e := alike 0 d d' (by simp) (by simp) hd hd'
        subst e
        cases d with
        | undecided => exact absurd rfl hd
        | skip => exact ih _ _ hL.tail hL'.tail alike.tail h h'
        | commit a =>
          have A := hL.anchor early
          have A' := hL'.anchor early
          have e : anchored C (history C D a) s = anchored C (history C D' a) s :=
            anchored_congr
              (fun x hx => ⟨same_history V V' A.mem A'.mem (by omega),
                same_history V' V A'.mem A.mem (by omega)⟩)
              fun t t' ht ht' => one_shown W (history_shown V A.mem hm hk ht)
                (history_shown V A.mem hm hk ht')
          simp only [e] at h h' ⊢
          cases hq : anchored C (history C D' a) s with
          | some d => rfl
          | none =>
            simp only [hq] at h h' ⊢
            exact ih _ _ hL.tail hL'.tail alike.tail h h'

/-- Two views decide alike each slot that both decide. -/
theorem decisions_alike (W : World C faulty made) {m : Nat} {D D' : List B}
    (V : View C made m D) (V' : View C made m D') (k : Nat) :
    ∀ k' i, m ≤ (slotAt K i).round → Alike (decisions C D i k) (decisions C D' i k') := by
  induction k with
  | zero => intro k' i _ x d d' h; simp [decisions] at h
  | succ k ih =>
    intro k' i hm x d d' h h' hd hd'
    cases k' with
    | zero => simp [decisions] at h'
    | succ k' =>
      have hm' : m ≤ (slotAt K (i + 1)).round := Nat.le_trans hm (slotAt_mono K (by omega))
      have rest := ih k' (i + 1) hm'
      cases x with
      | succ x => exact rest x d d' (by simpa [decisions] using h) (by simpa [decisions] using h') hd hd'
      | zero =>
        simp only [decisions, List.getElem?_cons_zero, Option.some.injEq] at h h'
        rcases decideAt_cases V hm (decisions C D (i + 1) k) with ⟨F, _⟩ | e
        · rw [h] at F
          rcases firm_binds W V' hm F k' with e | e
          · exact e.symm.trans h'
          · exact absurd (h'.symm.trans e) hd'
        · rcases decideAt_cases V' hm (decisions C D' (i + 1) k') with ⟨F, _⟩ | e'
          · rw [h'] at F
            rcases firm_binds W V hm F k with e | e
            · exact h.symm.trans e
            · exact absurd (h.symm.trans e) hd
          · rw [← h, ← h', e, e']
            exact indirect_alike W V V' hm (slotAt_rank K i) _ _ _
              (decisions_placed V k _ hm') (decisions_placed V' k' _ hm') rest
              (by rw [← e, h]; exact hd) (by rw [← e', h']; exact hd')

end Dag
