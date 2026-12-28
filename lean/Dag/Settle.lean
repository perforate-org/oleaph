import Dag.View

/-!
# What settles every slot

No run and no time here: when a view that holds three rounds on end, led by
honest members whose blocks everybody saw, decides every slot before them.
-/

namespace Dag
variable {K : Committee} {B : Type} [DecidableEq B] {C : Content K B}
variable {faulty : Fin K.n → Bool} {made : B → Prop}

/-! ## Counting the honest -/

/-- The honest members are a quorum. -/
theorem honest_quorum (few : count faulty ≤ K.f) : K.quorum ≤ count fun v => !faulty v := by
  have := List.length_eq_countP_add_countP faulty (l := List.finRange K.n)
  simp only [List.length_finRange] at this
  have e : (List.finRange K.n).countP (fun a => decide ¬faulty a = true) =
      count fun v => !faulty v := by
    simp only [count]; congr 1
  rw [e] at this
  simp only [Committee.quorum, count] at few this ⊢
  omega

omit [DecidableEq B] in
/-- What holds of a block of each honest member holds of a quorum's. -/
theorem tally_honest (few : count faulty ≤ K.f) {D : List B} {q : B → Bool}
    (all : ∀ v, faulty v = false → ∃ x ∈ D, C.author x = v ∧ q x = true) :
    K.quorum ≤ tally C D q :=
  Nat.le_trans (honest_quorum few) (count_mono fun v hv => by'_iff.mpr (all v (by simpa using hv)))

omit [DecidableEq B] in
/-- A quorum has an honest member. -/
theorem quorum_honest (few : count faulty ≤ K.f) {D : List B} {q : B → Bool}
    (h : K.quorum ≤ tally C D q) : ∃ x ∈ D, faulty (C.author x) = false ∧ q x = true := by
  apply Classical.byContradiction
  intro no
  have := count_mono (a := by' C D q) (b := faulty) fun v hv => by
    obtain ⟨x, hx, rfl, hq⟩ := by'_iff.mp hv
    cases hf : faulty (C.author x)
    · exact absurd ⟨x, hx, hf, hq⟩ no
    · rfl
  have := K.third
  simp only [tally, Committee.quorum] at h
  omega

omit [DecidableEq B] in
theorem tally_mono {D D' : List B} {q q' : B → Bool}
    (h : ∀ x ∈ D, q x = true → x ∈ D' ∧ q' x = true) : tally C D q ≤ tally C D' q' :=
  count_mono fun _ hv =>
    let ⟨x, hx, xa, xq⟩ := by'_iff.mp hv
    by'_iff.mpr ⟨x, (h x hx xq).1, xa, (h x hx xq).2⟩

/-- `D` holds the blocks of a quorum of round `r`. -/
def Quorate (C : Content K B) (D : List B) (r : Nat) : Prop :=
  K.quorum ≤ tally C D fun q => C.round q == r

/-! ## An anchor that every honest member's blocks reach -/

/-- `t`, a leader block, refers to a block of the round before of every honest
member. -/
def Sweeping (C : Content K B) (faulty : Fin K.n → Bool) (t : B) : Prop :=
  ∀ v, faulty v = false → ∃ z ∈ C.refs t, C.author z = v ∧ C.round z + 1 = C.round t

/-- An honest member whose blocks a history holds shows there that it does not
vote for one of any two blocks of a slot. -/
theorem opposes_one (W : World C faulty made) {m : Nat} {D : List B} (V : View C made m D)
    {s : Slot} {t u u' : B} (tD : t ∈ D) (later : s.round + 3 ≤ C.round t) (hm : m ≤ s.round)
    (sweep : Sweeping C faulty t) (hu : inSlot C s u = true) (hu' : inSlot C s u' = true)
    (ne : u ≠ u') {v : Fin K.n} (hv : faulty v = false) :
    by' C (history C D t) (opposes C s u) v = true ∨
      by' C (history C D t) (opposes C s u') v = true := by
  obtain ⟨z, hz, za, zr⟩ := sweep v hv
  have zD : z ∈ D := V.closed t tD z hz (by omega)
  -- The first of its blocks past the leader block's round.
  have first : ∃ y, made y ∧ C.author y = v ∧ s.round < C.round y ∧ C.round y ≤ C.round z ∧
      ∀ y', made y' → C.author y' = v → s.round < C.round y' → C.round y ≤ C.round y' := by
    have : ∀ k y, C.round y ≤ k → made y → C.author y = v → s.round < C.round y →
        C.round y ≤ C.round z → ∃ y, made y ∧ C.author y = v ∧ s.round < C.round y ∧
          C.round y ≤ C.round z ∧
          ∀ y', made y' → C.author y' = v → s.round < C.round y' → C.round y ≤ C.round y' := by
      intro k
      induction k with
      | zero => intro y h _ _ h' _; omega
      | succ k ih =>
        intro y hk hy ya yr yz
        by_cases least : ∀ y', made y' → C.author y' = v → s.round < C.round y' →
            C.round y ≤ C.round y'
        · exact ⟨y, hy, ya, yr, yz, least⟩
        · simp only [Classical.not_forall] at least
          obtain ⟨y', hy', ya', yr', no⟩ := least
          exact ih y' (by omega) hy' ya' yr' (by omega)
    exact this _ z (Nat.le_refl _) (V.known z zD) za (by omega) (Nat.le_refl _)
  obtain ⟨y, hy, ya, yr, yz, least⟩ := first
  have reach : Reach C D t y :=
    down W V tD hy (by rw [ya]; exact hv) (by omega) _ z (Nat.le_refl _) (.ref .self hz zD)
      (by rw [za, ya]) yz
  have yH : y ∈ history C D t := (mem_history tD V.sound).mpr reach
  have yD := reach.mem tD
  have sy := V.sound y yD
  by_cases near : C.round y = s.round + 1
  · by_cases h : u ∈ C.refs y
    · right
      refine by'_iff.mpr ⟨y, yH, ya, ?_⟩
      have : u' ∉ C.refs y := fun h' => ne (sy.once h h'
        (by rw [(inSlot_iff.mp hu).2, (inSlot_iff.mp hu').2])
        (by rw [(inSlot_iff.mp hu).1, (inSlot_iff.mp hu').1]))
      simp [opposes, near, this]
    · left
      refine by'_iff.mpr ⟨y, yH, ya, ?_⟩
      simp [opposes, near, h]
  · left
    refine by'_iff.mpr ⟨y, yH, ya, ?_⟩
    have : passes C (s.round + 1) y = true := by
      simp only [passes, Bool.and_eq_true, decide_eq_true_eq, List.all_eq_true, Bool.or_eq_true,
        bne_iff_ne]
      refine ⟨by omega, fun q hq => ?_⟩
      by_cases qa : C.author q = C.author y
      · right
        apply Classical.byContradiction
        intro far
        have qD := V.closed y yD q hq (by omega)
        have := least q (V.known q qD) (qa.trans ya) (by omega)
        have := sy.earlier hq
        omega
      · exact .inl qa
    simp [opposes, this]

/-- Such an anchor leaves no slot to the next: with `n ≥ 3f + 2p - 1`, the
honest members cannot leave two blocks standing. -/
theorem anchored_settles (W : World C faulty made) {m : Nat} {D : List B} (V : View C made m D)
    (fast : 3 * K.f + 2 * K.p ≤ K.n + 1) {s : Slot} {t : B} (tD : t ∈ D)
    (later : s.round + 3 ≤ C.round t) (hm : m ≤ s.round) (sweep : Sweeping C faulty t) :
    ∃ d, anchored C (history C D t) s = some d ∧ d ≠ .undecided := by
  unfold anchored
  split
  · exact ⟨_, rfl, by simp⟩
  · split
    · exact ⟨_, rfl, by simp⟩
    · split
      · exact ⟨_, rfl, by simp⟩
      · next u more h =>
        split
        · exact ⟨_, rfl, by simp⟩
        · next two =>
          exfalso
          simp only [List.all_eq_true, beq_iff_eq, Classical.not_forall] at two
          obtain ⟨u', mem', ne⟩ := two
          have stands : ∀ x, x ∈ u :: more → x ∈ history C D t ∧ inSlot C s x = true ∧
              eliminated C (history C D t) s x = false := by
            intro x hx
            rw [← h] at hx
            simp only [List.mem_filter, Bool.and_eq_true, Bool.not_eq_true'] at hx
            exact ⟨hx.1, hx.2.1, hx.2.2⟩
          obtain ⟨uH, us, ue⟩ := stands u List.mem_cons_self
          obtain ⟨uH', us', ue'⟩ := stands u' (List.mem_cons_of_mem _ mem')
          have known : ∀ x ∈ history C D t, made x := fun x hx =>
            V.known x (((mem_history tD V.sound).mp hx).mem tD)
          have liar : faulty (K.leader s.round s.rank) = true := by
            cases hl : faulty (K.leader s.round s.rank)
            · exact absurd (W.single u' u (known _ uH') (known _ uH)
                (by rw [(inSlot_iff.mp us').2]; exact hl)
                (by rw [(inSlot_iff.mp us').2, (inSlot_iff.mp us).2])
                (by rw [(inSlot_iff.mp us').1, (inSlot_iff.mp us).1])) ne
            · rfl
          have few : ∀ x y, x ∈ history C D t → inSlot C s x = true → x ≠ y →
              eliminated C (history C D t) s y = false →
              count (fun v => by' C (history C D t) (opposes C s y) v &&
                v != K.leader s.round s.rank) < K.f + K.p := by
            intro x y hx xs xy he
            simp only [eliminated, Bool.or_eq_false_iff, Bool.and_eq_false_iff,
              decide_eq_false_iff_not] at he
            rcases he.2 with no | no
            · have := List.any_eq_false.mp no x hx
              simp [xs, xy] at this
            · omega
          have a := few u' u uH' us' ne ue
          have b := few u u' uH us (Ne.symm ne) ue'
          have both := count_outside
            (a := fun v => !by' C (history C D t) (opposes C s u) v || v == K.leader s.round s.rank)
            (b := fun v => !by' C (history C D t) (opposes C s u') v || v == K.leader s.round s.rank)
            (c := faulty) fun v h h' => by
              by_cases e : v = K.leader s.round s.rank
              · rw [e]; exact liar
              · cases hv : faulty v
                · rcases opposes_one W V tD later hm sweep us us' (Ne.symm ne) hv with o | o
                  · simp [o, e] at h
                  · simp [o, e] at h'
                · rfl
          have rest : ∀ y, count (fun v => !by' C (history C D t) (opposes C s y) v ||
              v == K.leader s.round s.rank) + count (fun v =>
              by' C (history C D t) (opposes C s y) v && v != K.leader s.round s.rank) = K.n := by
            intro y
            have := List.length_eq_countP_add_countP (l := List.finRange K.n) fun v =>
              by' C (history C D t) (opposes C s y) v && v != K.leader s.round s.rank
            simp only [List.length_finRange] at this
            rw [Nat.add_comm]
            simp only [count]
            refine Eq.trans ?_ this.symm
            congr 2
            funext v
            cases by' C (history C D t) (opposes C s y) v <;>
              by_cases e : v = K.leader s.round s.rank <;> simp [e]
          have r := rest u
          have r' := rest u'
          have := W.few
          omega

/-! ## Three such rounds on end -/

/-- A leader block that a view commits by itself, and that every honest
member's blocks reach: `t`, of the first slot of round `r`. -/
structure Crown (C : Content K B) (faulty : Fin K.n → Bool) (D : List B) (r : Nat) (t : B) :
    Prop where
  mem : t ∈ D
  slot : inSlot C ⟨r, 0⟩ t = true
  honest : faulty (C.author t) = false
  claimed : K.quorum ≤ tally C D (claims C ⟨r, 0⟩ (.commit t))
  sweep : Sweeping C faulty t

theorem slotAt_first (K : Committee) (q : Nat) : slotAt K (q * K.ranks) = ⟨1 + q, 0⟩ := by
  simp [slotAt, Nat.mul_div_cancel q K.ranks_pos]

theorem slotAt_before {q x : Nat} (h : x < q * K.ranks) : (slotAt K x).round ≤ q := by
  have := (Nat.div_lt_iff_lt_mul K.ranks_pos).mpr h
  simp only [slotAt]; omega

theorem before_slotAt {q x : Nat} (h : (slotAt K x).round ≤ q) : x < q * K.ranks := by
  refine (Nat.div_lt_iff_lt_mul K.ranks_pos).mp ?_
  simp only [slotAt] at h; omega

/-- A view commits such a block, whatever it makes of the slots after. -/
theorem Crown.decides (W : World C faulty made) {m : Nat} {D : List B} (V : View C made m D)
    {q : Nat} {t : B} (T : Crown C faulty D (1 + q) t) (hm : m ≤ 1 + q) (k : Nat) :
    decided C D (q * K.ranks) k = .commit t := by
  have ex : ∃ a, decided C D (q * K.ranks) k = .commit a := by
    unfold decided decideAt
    simp only [slotAt_first]
    split
    · exact ⟨_, rfl⟩
    · split
      · exact ⟨_, rfl⟩
      · next h =>
        have := List.find?_eq_none.mp h t T.mem
        simp [T.slot, T.claimed] at this
  obtain ⟨a, h⟩ := ex
  obtain ⟨aD, as⟩ := decided_placed V (by rw [slotAt_first]; exact hm) h
  rw [slotAt_first] at as
  have at' := inSlot_iff.mp T.slot
  have aa := inSlot_iff.mp as
  rw [h, W.single t a (V.known t T.mem) (V.known a aD) T.honest (by rw [at'.2, aa.2])
    (by rw [at'.1, aa.1])]

theorem decisions_cons (D : List B) {j N : Nat} (h : j < N) :
    decisions C D j (N - j) = decided C D j (N - (j + 1)) :: decisions C D (j + 1) (N - (j + 1)) := by
  have : N - j = (N - (j + 1)) + 1 := by omega
  rw [this]; rfl

/-- The anchors settle a slot once one of them does, with none undecided
before it. -/
theorem indirect_settles {D : List B} {s : Slot} {N h : Nat} {a : B} (hN : h < N)
    (later : s.round + 3 ≤ (slotAt K h).round) (ha : decided C D h (N - (h + 1)) = .commit a)
    (settles : ∃ d, anchored C (history C D a) s = some d ∧ d ≠ .undecided) :
    ∀ gap j, j + gap = h → (∀ x, j ≤ x → x < h → s.round + 3 ≤ (slotAt K x).round →
      decided C D x (N - (x + 1)) ≠ .undecided) →
      indirect C D s j (decisions C D j (N - j)) ≠ .undecided := by
  intro gap
  induction gap with
  | zero =>
    intro j hj _
    obtain rfl : j = h := by omega
    obtain ⟨d, hd, ne⟩ := settles
    rw [decisions_cons D hN, ha]
    unfold indirect
    rw [ite_eq_right (by omega)]
    simp only [hd]
    exact ne
  | succ gap ih =>
    intro j hj before
    have rest := ih (j + 1) (by omega) fun x hx => before x (by omega)
    rw [decisions_cons D (by omega : j < N)]
    unfold indirect
    split
    · exact rest
    · next far =>
      have own := before j (Nat.le_refl _) (by omega) (by omega)
      split
      · exact rest
      · next e => exact absurd e own
      · next b e =>
        split
        · next d hd =>
          intro no
          subst no
          exact absurd hd (by
            unfold anchored
            repeat' split
            all_goals simp)
        · exact rest

/-- A view that holds three such blocks on end decides every slot before
them. -/
theorem crowns_settle (W : World C faulty made) {m : Nat} {D : List B} (V : View C made m D)
    (fast : 3 * K.f + 2 * K.p ≤ K.n + 1) {q : Nat}
    (crowns : ∀ i, i < 3 → ∃ t, Crown C faulty D (1 + (q + i)) t) {N : Nat}
    (hN : (q + 2) * K.ranks < N) :
    ∀ gap j, j + gap = N → m ≤ (slotAt K j).round → (slotAt K j).round ≤ q →
      decided C D j (N - (j + 1)) ≠ .undecided := by
  intro gap
  induction gap using Nat.strongRecOn with
  | ind gap ih =>
    intro j hj hm hq
    -- The first of the three that is an anchor of the slot.
    obtain ⟨i, hi, far, near⟩ : ∃ i, i < 3 ∧ (slotAt K j).round + 3 ≤ 1 + (q + i) ∧
        (i = 0 ∨ (slotAt K j).round + 3 = 1 + (q + i)) := by
      by_cases h : (slotAt K j).round + 2 ≤ q
      · exact ⟨0, by omega, by omega, .inl rfl⟩
      · exact ⟨(slotAt K j).round + 2 - q, by omega, by omega, .inr (by omega)⟩
    obtain ⟨t, T⟩ := crowns i hi
    have hh : (q + i) * K.ranks < N :=
      Nat.lt_of_le_of_lt (Nat.mul_le_mul_right _ (by omega)) hN
    have jh : j < (q + i) * K.ranks :=
      Nat.lt_of_lt_of_le (before_slotAt hq) (Nat.mul_le_mul_right _ (by omega))
    have settles := anchored_settles W V fast (s := slotAt K j) T.mem
      (by rw [(inSlot_iff.mp T.slot).1]; exact far) hm T.sweep
    have ind := indirect_settles (C := C) (D := D) (s := slotAt K j) hh
      (by rw [slotAt_first]; exact far) (T.decides W V (by omega) _) settles
      ((q + i) * K.ranks - (j + 1)) (j + 1) (by omega) fun x hx hx' hr => by
        have low := slotAt_before hx'
        refine ih (N - x) (by omega) x (by omega) (by omega) ?_
        rcases near with rfl | e
        · simpa using low
        · omega
    unfold decided decideAt
    simp only
    split
    · simp
    · split
      · simp
      · split
        · simp
        · exact ind

/-! ## What stays decided -/

theorem indirect_stays (W : World C faulty made) {m : Nat} {D D' : List B}
    (V : View C made m D) (V' : View C made m D') {s : Slot} (hm : m ≤ s.round)
    (hk : s.rank < K.ranks) (L : List (Decision B)) :
    ∀ L' j, Placed C D j L → Placed C D' j L' →
      (∀ (x : Nat) (d : Decision B), L[x]? = some d → d ≠ .undecided → L'[x]? = some d) →
      indirect C D s j L ≠ .undecided → indirect C D' s j L' ≠ .undecided := by
  induction L with
  | nil => intro L' j _ _ _ h; simp [indirect] at h
  | cons d L ih =>
    intro L' j hL hL' stays h
    cases L' with
    | nil =>
      exfalso
      -- Nothing but undecided slots: no anchor among them.
      have none' : ∀ e ∈ d :: L, e = Decision.undecided := by
        intro e he
        apply Classical.byContradiction
        intro ne
        obtain ⟨x, hx, rfl⟩ := List.getElem_of_mem he
        have := stays x _ (List.getElem?_eq_getElem hx) ne
        simp at this
      apply h
      clear h stays hL' hL ih
      generalize d :: L = M at none'
      induction M generalizing j with
      | nil => rfl
      | cons e M ih =>
        unfold indirect
        rw [none' e List.mem_cons_self]
        split
        · exact ih _ fun e he => none' e (List.mem_cons_of_mem _ he)
        · rfl
    | cons d' L' =>
      have rest : ∀ (x : Nat) (e : Decision B), L[x]? = some e → e ≠ .undecided →
          L'[x]? = some e :=
        fun x e he ne => by simpa using stays (x + 1) e (by simpa using he) ne
      unfold indirect at h ⊢
      by_cases early : (slotAt K j).round < s.round + 3
      · simp only [ite_eq_left early] at h ⊢
        exact ih _ _ hL.tail hL'.tail rest h
      · simp only [ite_eq_right early] at h ⊢
        have hd : d ≠ .undecided := by rintro rfl; simp at h
        have e : d' = d := by simpa using stays 0 d (by simp) hd
        subst e
        cases d' with
        | undecided => exact absurd rfl hd
        | skip => exact ih _ _ hL.tail hL'.tail rest h
        | commit a =>
          have A := hL.anchor early
          have A' := hL'.anchor early
          have e : anchored C (history C D a) s = anchored C (history C D' a) s :=
            anchored_congr
              (fun x hx => ⟨same_history V V' A.mem A'.mem (by omega),
                same_history V' V A'.mem A.mem (by omega)⟩)
              fun t t' ht ht' => one_shown W (history_shown V A.mem hm hk ht)
                (history_shown V A.mem hm hk ht')
          simp only [e] at h ⊢
          cases hq : anchored C (history C D' a) s with
          | some d => simpa only [hq] using h
          | none =>
            simp only [hq] at h ⊢
            exact ih _ _ hL.tail hL'.tail rest h

/-- What a view decides, every view decides that holds its blocks. -/
theorem decisions_stay (W : World C faulty made) {m : Nat} {D D' : List B}
    (V : View C made m D) (V' : View C made m D')
    (more : ∀ x ∈ D, m ≤ C.round x → x ∈ D') (k : Nat) :
    ∀ i, m ≤ (slotAt K i).round → ∀ (x : Nat) (d : Decision B),
      (decisions C D i k)[x]? = some d → d ≠ .undecided → (decisions C D' i k)[x]? = some d := by
  induction k with
  | zero => intro i _ x d h; simp [decisions] at h
  | succ k ih =>
    intro i hm x d h ne
    have hm' : m ≤ (slotAt K (i + 1)).round := Nat.le_trans hm (slotAt_mono K (by omega))
    have rest := ih (i + 1) hm'
    cases x with
    | succ x =>
      have := rest x d (by simpa [decisions] using h) ne
      simpa [decisions] using this
    | zero =>
      suffices still : decideAt C D' i (decisions C D' (i + 1) k) ≠ .undecided by
        have := decisions_alike W V V' (k + 1) (k + 1) i hm 0 d _ h
          (by simp only [decisions, List.getElem?_cons_zero]) ne still
        simp only [decisions, List.getElem?_cons_zero]
        rw [this]
      simp only [decisions, List.getElem?_cons_zero, Option.some.injEq] at h
      have grows : ∀ q : B → Bool, (∀ y, q y = true → m ≤ C.round y) →
          tally C D q ≤ tally C D' q := fun q hq =>
        tally_mono fun y hy hqy => ⟨more y hy (hq y hqy), hqy⟩
      have claimed : ∀ c, tally C D (claims C (slotAt K i) c) ≤
          tally C D' (claims C (slotAt K i) c) := fun c => grows _ fun y hy => by
        simp only [claims, Bool.and_eq_true, beq_iff_eq] at hy; omega
      unfold decideAt at h ⊢
      simp only at h ⊢
      split
      · simp
      · next no =>
        split
        · simp
        · next no' =>
          split
          · simp
          · next no'' =>
            split at h
            · next t ht =>
              exfalso
              have mem := List.mem_of_find?_eq_some ht
              have := List.find?_some ht
              simp only [Bool.and_eq_true, decide_eq_true_eq] at this
              have r := (inSlot_iff.mp this.1).1
              have voted := grows (votes C t) fun y hy => by have := (votes_iff.mp hy).1; omega
              exact List.find?_eq_none.mp no t (more t mem (by omega))
                (by simp [this.1, Nat.le_trans this.2 voted])
            · split at h
              · next t ht =>
                exfalso
                have mem := List.mem_of_find?_eq_some ht
                have := List.find?_some ht
                simp only [Bool.and_eq_true, decide_eq_true_eq] at this
                have r := (inSlot_iff.mp this.1).1
                exact List.find?_eq_none.mp no' t (more t mem (by omega))
                  (by simp [this.1, Nat.le_trans this.2 (claimed (.commit t))])
              · split at h
                · have := claimed .skip
                  omega
                · exact indirect_stays W V V' hm (slotAt_rank K i) _ _ _
                    (decisions_placed V k _ hm') (decisions_placed V' k _ hm') rest
                    (by rw [h]; exact ne)

theorem decided_stays (W : World C faulty made) {m : Nat} {D D' : List B}
    (V : View C made m D) (V' : View C made m D')
    (more : ∀ x ∈ D, m ≤ C.round x → x ∈ D') {i k : Nat} (hm : m ≤ (slotAt K i).round)
    (h : decided C D i k ≠ .undecided) : decided C D' i k ≠ .undecided := by
  have := decisions_stay W V V' more (k + 1) i hm 0 (decided C D i k) (by simp [decisions, decided]) h
  simp only [decisions, List.getElem?_cons_zero, Option.some.injEq] at this
  unfold decided
  rw [this]
  exact h

/-! ## What a commit rests on -/

theorem indirect_anchor {D : List B} {s : Slot} {t : B} (L : List (Decision B)) :
    ∀ j, Placed C D j L → indirect C D s j L = .commit t → ∃ a, Anchor C D s a := by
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
      · exact ⟨_, hL.anchor later⟩

/-- A view that commits a block holds a quorum's blocks of a later round. -/
theorem commit_quorate {m : Nat} {D : List B} (V : View C made m D) {i k : Nat}
    (hm : m ≤ (slotAt K i).round) {t : B} (h : decided C D i k = .commit t) :
    ∃ r, C.round t < r ∧ Quorate C D r := by
  have at' := (inSlot_iff.mp (decided_placed V hm h).2).1
  have placed := decisions_placed V k (i + 1) (Nat.le_trans hm (slotAt_mono K (by omega)))
  unfold decided decideAt at h
  simp only at h
  split at h
  · next u hu =>
    have := List.find?_some hu
    simp only [Bool.and_eq_true, decide_eq_true_eq] at this
    simp only [Decision.commit.injEq] at h
    subst h
    refine ⟨C.round u + 1, by omega, Nat.le_trans ?_ (Nat.le_trans this.2
      (tally_mono fun x hx hv => ⟨hx, by simp [(votes_iff.mp hv).1]⟩))⟩
    have := K.spare; simp only [Committee.quorum, Committee.fastQuorum]; omega
  · split at h
    · next u hu =>
      have := List.find?_some hu
      simp only [Bool.and_eq_true, decide_eq_true_eq] at this
      refine ⟨(slotAt K i).round + 2, by omega, Nat.le_trans this.2
        (tally_mono fun x hx hv => ⟨hx, ?_⟩)⟩
      simp only [claims, Bool.and_eq_true] at hv
      exact hv.1
    · split at h
      · simp at h
      · obtain ⟨a, A⟩ := indirect_anchor _ _ placed h
        have later := A.later
        have F : Formed C a := by
          rcases V.sound a A.mem with h | ⟨h, _⟩
          · exact h
          · omega
        refine ⟨C.round a - 1, by omega, Nat.le_trans (F.sweep A.leads (by omega))
          (tally_mono fun x hx hr => ?_)⟩
        simp only [beq_iff_eq] at hr ⊢
        exact ⟨V.closed a A.mem x hx (by omega), by omega⟩

end Dag
