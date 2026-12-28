import Dag.Live
import Dag.Line

/-! # Why every slot is decided -/

namespace Dag
variable {K : Committee} {B : Type} [DecidableEq B] {C : Content K B}
variable {faulty : Fin K.n → Bool} {S : Nat → State K B} {clock : Nat → Nat} {T : Bounds}

/-- What holds of each honest member from some moment on holds of all at once
from some moment on. -/
theorem in_the_end {P : Fin K.n → Nat → Prop}
    (h : ∀ v, faulty v = false → ∃ i, ∀ j, i ≤ j → P v j) :
    ∃ i, ∀ j, i ≤ j → ∀ v, faulty v = false → P v j := by
  have : ∀ l : List (Fin K.n), ∃ i, ∀ j, i ≤ j → ∀ v ∈ l, faulty v = false → P v j := by
    intro l
    induction l with
    | nil => exact ⟨0, by simp⟩
    | cons v l ih =>
      obtain ⟨i, hi⟩ := ih
      cases hv : faulty v
      · obtain ⟨i', hi'⟩ := h v hv
        refine ⟨max i i', fun j hj w hw hf => ?_⟩
        rcases List.mem_cons.mp hw with rfl | hw
        · exact hi' j (by omega)
        · exact hi j (by omega) w hw hf
      · refine ⟨i, fun j hj w hw hf => ?_⟩
        rcases List.mem_cons.mp hw with rfl | hw
        · simp [hv] at hf
        · exact hi j hj w hw hf
  obtain ⟨i, hi⟩ := this (List.finRange K.n)
  exact ⟨i, fun j hj v hf => hi j hj v (List.mem_finRange v) hf⟩

/-! ## The last commit -/

omit [DecidableEq B] in
theorem lastOf_mem (L : List (Decision B)) : ∀ r, lastOf C r L = r ∨
    ∃ (n : Nat) (b : B), L[n]? = some (.commit b) ∧ C.round b = lastOf C r L := by
  induction L with
  | nil => intro r; exact .inl rfl
  | cons d L ih =>
    intro r
    have on : ∀ r', lastOf C r (d :: L) = lastOf C r' L →
        (∃ (n : Nat) (b : B), L[n]? = some (.commit b) ∧ C.round b = lastOf C r' L) →
        ∃ (n : Nat) (b : B), (d :: L)[n]? = some (.commit b) ∧
          C.round b = lastOf C r (d :: L) := fun r' e ⟨n, b, h, h'⟩ =>
      ⟨n + 1, b, by simpa using h, by rw [e]; exact h'⟩
    cases d with
    | commit b =>
      rcases ih (C.round b) with h | h
      · exact .inr ⟨0, b, by simp, by simpa [lastOf] using h.symm⟩
      · exact .inr (on _ rfl h)
    | skip => exact (ih r).imp id (on _ rfl)
    | undecided => exact (ih r).imp id (on _ rfl)

/-- What a member committed is of no later round than its last. -/
theorem Held.commit_le {made : B → Prop} {m : Member B} (H : Held C made m) {n : Nat} {b : B}
    (h : m.decided[n]? = some (.commit b)) : C.round b ≤ m.last := by
  have slot : ∀ {i : Nat} {c : B}, m.decided[i]? = some (.commit c) →
      C.round c = (slotAt K i).round := by
    intro i c hc
    obtain ⟨_, D, k, V, next⟩ := H.backed _ _ hc
    exact (inSlot_iff.mp (decided_placed V (Nat.le_refl _) next).2).1
  have cut : m.decided = m.decided.take (n + 1) ++ m.decided.drop (n + 1) :=
    (List.take_append_drop _ _).symm
  have top : lastOf C 0 (m.decided.take (n + 1)) = C.round b := by
    rw [List.take_add_one, h, lastOf_append]; rfl
  rw [H.latest, cut, lastOf_append, top]
  refine lastOf_le _ fun c hc => ?_
  obtain ⟨i, hi, e⟩ := List.getElem_of_mem hc
  have := slot (i := n + 1 + i) (c := c) (by
    rw [← List.getElem?_drop, List.getElem?_eq_getElem hi, e])
  rw [slot h, this]
  exact slotAt_mono K (by omega)

/-! ## The run -/

theorem Moves.made {i : Nat} {T : State K B} (h : Moves C faulty S i T) {b : B}
    (hb : (S i).made b) : T.made b := by
  cases h with
  | rest => exact hb
  | step h => cases h with
    | make => exact .inr hb
    | act => exact hb
  | over => exact hb

/-- What a member takes over, it could have decided itself. -/
theorem Moves.leaps {i j : Nat} (G : Good C faulty (S i)) {v w : Fin K.n}
    (H : Held C (S i).made ((S j).members w))
    (behind : ((S i).members v).decided.length ≤ ((S j).members w).decided.length) :
    ((S i).members v).decided <+: ((S j).members w).decided := by
  rcases (G.held v).alike G.world H with p | p
  · exact p
  · exact (p.eq_of_length_le behind) ▸ List.prefix_refl _

/-- What a member decided stands. -/
theorem Moves.longer {i : Nat} {T : State K B} (h : Moves C faulty S i T) (v : Fin K.n) :
    ((S i).members v).decided.length ≤ (T.members v).decided.length := by
  cases h with
  | rest => exact Nat.le_refl _
  | step h => exact ((Steps.refl (S i)).step h |>.grows v).1.length_le
  | over w w' _ j _ behind =>
    simp only [State.set]
    split
    · next e => subst e; exact behind
    · exact Nat.le_refl _

namespace Unfolds
variable (U : Unfolds C faulty S clock)
include U

theorem made {i j : Nat} (h : i ≤ j) {b : B} (hb : (S i).made b) : (S j).made b := by
  induction h with
  | refl => exact hb
  | step _ ih => exact (U.moves _).made ih

theorem good (i : Nat) : Good C faulty (S i) := by
  induction i using Nat.strongRecOn with
  | ind i ih =>
  cases i with
  | zero => obtain ⟨_, start⟩ := U.start; exact start.good U.few
  | succ i =>
    have G := ih i (Nat.lt_succ_self i)
    have move := U.moves i
    generalize S (i + 1) = N at move ⊢
    cases move with
    | rest => exact G
    | step h => exact h.good G
    | over v w _ j past behind =>
      have H := ((ih j (by omega)).held w).mono fun _ => U.made past
      exact G.set v ((G.held v).leap H ((G.held v).last_le H (Moves.leaps G H behind)))

theorem longer {i j : Nat} (h : i ≤ j) (v : Fin K.n) :
    ((S i).members v).decided.length ≤ ((S j).members v).decided.length := by
  induction h with
  | refl => exact Nat.le_refl _
  | step _ ih => exact Nat.le_trans ih ((U.moves _).longer v)

theorem later {i j : Nat} (h : i ≤ j) : clock i ≤ clock j := by
  induction h with
  | refl => exact Nat.le_refl _
  | step _ ih =>
    refine Nat.le_trans ih ?_
    rcases U.ticks _ with h | h
    · exact Nat.le_of_eq h.symm
    · exact Nat.le_trans (Nat.le_succ _) (Nat.le_of_eq h.symm)

/-- One thing after another: an earlier time is an earlier moment. -/
theorem sooner {i j : Nat} (h : clock i < clock j) : i < j := by
  apply Classical.byContradiction
  intro no
  have := U.later (Nat.le_of_not_lt no)
  omega

/-- The clock leaves out no tick. -/
theorem at_time (i : Nat) {t : Nat} (h : clock i ≤ t) : ∃ j, i ≤ j ∧ clock j = t := by
  have : ∀ k, t ≤ clock (i + k) → ∃ j, i ≤ j ∧ clock j = t := by
    intro k
    induction k with
    | zero => intro h'; exact ⟨i, Nat.le_refl _, by simp only [Nat.add_zero] at h'; omega⟩
    | succ k ih =>
      intro h'
      by_cases e : t ≤ clock (i + k)
      · exact ih e
      · have := U.ticks (i + k)
        rw [← Nat.add_assoc] at h'
        exact ⟨i + k + 1, by omega, by omega⟩
  obtain ⟨j, hj⟩ := U.passes t
  exact this j (Nat.le_trans hj (U.later (by omega)))

/-- A moment past two others and a time. -/
theorem past (i t : Nat) : ∃ j, i ≤ j ∧ t ≤ clock j := by
  obtain ⟨j, hj⟩ := U.passes t
  exact ⟨max i j, by omega, Nat.le_trans hj (U.later (by omega))⟩

/-- A block of a later round than the first was made at some moment. -/
theorem born {i : Nat} {b : B} (hb : (S i).made b) (hr : 0 < C.round b) :
    ∃ j, j < i ∧ New S j b := by
  induction i with
  | zero =>
    obtain ⟨_, start⟩ := U.start
    obtain ⟨v, rfl⟩ := (start.made b).mp hb
    have := start.round v
    omega
  | succ i ih =>
    by_cases h : (S i).made b
    · obtain ⟨j, hj, h⟩ := ih h
      exact ⟨j, by omega, h⟩
    · exact ⟨i, by omega, h, hb⟩

/-- The rounds reached by some moment. -/
theorem top (i : Nat) : ∃ r, ∀ b, (S i).made b → C.round b ≤ r := by
  induction i with
  | zero =>
    obtain ⟨_, start⟩ := U.start
    refine ⟨0, fun b hb => ?_⟩
    obtain ⟨v, rfl⟩ := (start.made b).mp hb
    exact Nat.le_of_eq (start.round v)
  | succ i ih =>
    obtain ⟨r, hr⟩ := ih
    have move := U.moves i
    generalize S (i + 1) = N at move ⊢
    cases move with
    | rest => exact ⟨r, hr⟩
    | step h => cases h with
      | make b _ =>
        refine ⟨max r (C.round b), fun c hc => ?_⟩
        rcases hc with rfl | hc
        · omega
        · have := hr c hc; omega
      | act => exact ⟨r, hr⟩
    | over => exact ⟨r, hr⟩

/-- An honest member's new block is of a later round than its others. -/
theorem rises {i : Nat} {b c : B} (new : New S i b) (honest : faulty (C.author b) = false)
    (hc : (S i).made c) (ha : C.author c = C.author b) : C.round c < C.round b := by
  have move := U.moves i
  obtain ⟨no, yes⟩ := new
  generalize S (i + 1) = N at move yes
  cases move with
  | rest => exact absurd yes no
  | step h => cases h with
    | make b' follows =>
      rcases yes with rfl | h
      · exact (follows honest).1 c hc ha
      · exact absurd h no
    | act => exact absurd yes no
  | over => exact absurd yes no

/-- An honest member's last commit left a quorum's later blocks with some
honest member. -/
theorem left (i : Nat) : ∀ v, faulty v = false → ((S i).members v).last = 0 ∨
    ∃ w h r, faulty w = false ∧ ((S i).members v).last ≤ r ∧
      Quorate C ((S h).members w).dag r := by
  induction i using Nat.strongRecOn with
  | ind i all =>
  cases i with
  | zero =>
    obtain ⟨_, start⟩ := U.start
    intro v _
    left; rw [start.members]
  | succ i =>
    have ih := all i (Nat.lt_succ_self i)
    have move := U.moves i
    have G := U.good i
    generalize S (i + 1) = N at move ⊢
    cases move with
    | rest => exact ih
    | over v w honest j past _ =>
      intro u hu
      simp only [State.set]
      split
      · exact all j (by omega) w honest
      · exact ih u hu
    | step h => cases h with
      | make => exact ih
      | act v m does =>
        intro u hu
        simp only [State.set]
        split
        · next e =>
          subst e
          cases does with
          | take | drop | skip => exact ih u hu
          | commit k b next =>
            obtain ⟨r, hr, q⟩ := commit_quorate (G.held u).view (Nat.le_refl _) next
            exact .inr ⟨u, i, r, hu, Nat.le_of_lt hr, q⟩
        · exact ih u hu

end Unfolds

namespace Lively
variable (L : Lively C faulty S clock T)
include L

theorem someone : ∃ v : Fin K.n, faulty v = false := by
  have := honest_quorum L.unfolds.few
  obtain ⟨v, hv⟩ := exists_of_count_pos (Nat.lt_of_lt_of_le K.quorum_pos this)
  exact ⟨v, by simpa using hv⟩

/-- What one holds of a round, all hold soon. -/
theorem spreads {i j r : Nat} {w v : Fin K.n} (hw : faulty w = false) (hv : faulty v = false)
    (h : Quorate C ((S i).members w).dag r) (soon : max T.calm (clock i) + T.delivery ≤ clock j)
    (keeps : ((S j).members v).last ≤ r) : Quorate C ((S j).members v).dag r :=
  Nat.le_trans h (tally_mono fun x hx hr => by
    refine ⟨(L.delivers i x (.inr ⟨w, hw, hx⟩) j soon v hv).resolve_right ?_, hr⟩
    simp only [beq_iff_eq] at hr
    omega)

/-- Once every honest member made a block of a round, all hold a quorum's. -/
theorem gathers {i j r : Nat} (all : ∀ v, faulty v = false → ∃ b, (S i).made b ∧ C.author b = v ∧
      C.round b = r) {v : Fin K.n} (hv : faulty v = false)
    (soon : max T.calm (clock i) + T.delivery ≤ clock j)
    (keeps : ((S j).members v).last ≤ r) : Quorate C ((S j).members v).dag r :=
  tally_honest L.unfolds.few fun w hw => by
    obtain ⟨b, hb, ba, br⟩ := all w hw
    refine ⟨b, (L.delivers i b (.inl ⟨hb, by rw [ba]; exact hw⟩) j soon v hv).resolve_right ?_, ba,
      by simp [br]⟩
    omega

/-- The rounds go on for ever. -/
theorem endless (r : Nat) : ∃ i w r', faulty w = false ∧ r ≤ r' ∧
    Quorate C ((S i).members w).dag r' := by
  have U := L.unfolds
  induction r with
  | zero =>
    obtain ⟨v, hv⟩ := L.someone
    obtain ⟨first, start⟩ := U.start
    refine ⟨0, v, 0, hv, Nat.le_refl _, tally_honest U.few fun w _ => ⟨first w, ?_, start.author w,
      by simp [start.round]⟩⟩
    rw [start.members]
    exact List.mem_map.mpr ⟨w, List.mem_finRange w, rfl⟩
  | succ r ih =>
    apply Classical.byContradiction
    intro no
    obtain ⟨i, w, r', hw, hr, q⟩ := ih
    -- The last round of which anyone holds a quorum's blocks is `r`.
    have most : ∀ i w r', faulty w = false → Quorate C ((S i).members w).dag r' → r' ≤ r :=
      fun i w r' hw q => Classical.byContradiction fun h => no ⟨i, w, r', hw, by omega, q⟩
    obtain rfl : r' = r := Nat.le_antisymm (most i w r' hw q) hr
    have low : ∀ j v, faulty v = false → ((S j).members v).last ≤ r' := by
      intro j v hv
      rcases U.left j v hv with h | ⟨w', h, r, hw', hr, q⟩
      · omega
      · have := most h w' r hw' q; omega
    obtain ⟨j, _, hj⟩ := U.past i (max T.calm (clock i) + T.delivery)
    have each : ∀ v, faulty v = false → ∃ i, ∀ j, i ≤ j → ∃ b, (S j).made b ∧ C.author b = v ∧
        C.round b = r' + 1 := by
      intro v hv
      obtain ⟨h, b, _, hb, ba, br⟩ :=
        (L.diligent v hv).goes_on j r' (L.spreads hw hv q hj (low j v hv))
      obtain ⟨h', _, new⟩ := U.born hb (by omega)
      obtain ⟨r, e, q⟩ := ((L.diligent v hv).builds h' b new ba).after
      have := most h' v r hv q
      exact ⟨h, fun j hj => ⟨b, U.made hj hb, ba, by omega⟩⟩
    obtain ⟨h, all⟩ := in_the_end each
    obtain ⟨j, _, hj⟩ := U.past h (max T.calm (clock h) + T.delivery)
    have := most j w _ hw (L.gathers (all h (Nat.le_refl _)) hw hj
      (Nat.le_succ_of_le (low j w hw)))
    omega

end Lively

/-! ## All stuck after one commit -/

/-- From moment `i` on, the last leader block that each honest member committed
is of round `l`, the network is calm, and all keep the rules for one that is
stuck. -/
structure Stuck (C : Content K B) (faulty : Fin K.n → Bool) (S : Nat → State K B)
    (clock : Nat → Nat) (T : Bounds) (l i r₀ : Nat) : Prop where
  stays : ∀ j, i ≤ j → ∀ v, faulty v = false → ((S j).members v).last = l
  calm : T.calm ≤ clock i
  waits : ∀ j, i ≤ j → ∀ b, New S j b → faulty (C.author b) = false → ∀ r, C.round b = r + 1 →
    Quorate C ((S j).members (C.author b)).dag (r + 1) ∨
    ∃ h, h ≤ j ∧ clock h + T.wait ≤ clock j ∧ Quorate C ((S h).members (C.author b)).dag r
  follows : ∀ j, i ≤ j → ∀ v, faulty v = false → ∀ r, Quorate C ((S j).members v).dag r →
    ∀ h, clock j + T.work ≤ clock h → ∃ b, (S h).made b ∧ C.author b = v ∧ r ≤ C.round b
  /-- Rounds from `r₀` on are of later moments, and come after that one. -/
  fresh : ∀ b, (S i).made b → C.round b < r₀
  first_round : 0 < r₀
  open' : l ≤ r₀

namespace Stuck
variable {l i r₀ : Nat} (L : Lively C faulty S clock T) (P : Stuck C faulty S clock T l i r₀)
include P

include L

/-- A block of a round this late is of a late moment. -/
theorem born {j : Nat} {b : B} (hb : (S j).made b) (hr : r₀ ≤ C.round b) :
    ∃ h, i ≤ h ∧ h < j ∧ New S h b := by
  obtain ⟨h, hj, new⟩ := L.unfolds.born hb (Nat.lt_of_lt_of_le P.first_round hr)
  refine ⟨h, Classical.byContradiction fun no => ?_, hj, new⟩
  have := P.fresh b (L.unfolds.made (by omega) new.2)
  omega

/-- Whoever holds a quorum's blocks of such a round holds an honest one. -/
theorem honest {j r : Nat} {w : Fin K.n} (hr : r₀ ≤ r) (q : Quorate C ((S j).members w).dag r) :
    ∃ b h, i ≤ h ∧ h < j ∧ New S h b ∧ faulty (C.author b) = false ∧ C.round b = r := by
  obtain ⟨b, hb, bf, br⟩ := quorum_honest L.unfolds.few q
  simp only [beq_iff_eq] at br
  obtain ⟨h, hi, hj, new⟩ := P.born L (((L.unfolds.good j).held w).known b hb) (by omega)
  exact ⟨b, h, hi, hj, new, bf, br⟩

/-- What is made or held reaches everybody in time, if of that round or a
later one. -/
theorem reaches {j h : Nat} (hj : i ≤ j) (hh' : i ≤ h) (hh : clock j + T.delivery ≤ clock h) {b : B}
    (out : (S j).made b ∧ faulty (C.author b) = false ∨
      ∃ w, faulty w = false ∧ b ∈ ((S j).members w).dag)
    (hr : l ≤ C.round b) {v : Fin K.n} (hv : faulty v = false) :
    b ∈ ((S h).members v).dag := by
  have calm := Nat.le_trans P.calm (L.unfolds.later hj)
  refine (L.delivers j b out h (by rw [Nat.max_eq_right calm]; exact hh) v hv).resolve_right ?_
  have := P.stays h hh' v hv
  omega

/-- Such a block was waited for: some honest member had held a quorum's blocks
of the round before for the longest wait. The first past a round is no other
member's follower. -/
theorem waited {r : Nat} (hr : r₀ ≤ r) (j : Nat) : ∀ b, i ≤ j → New S j b →
    faulty (C.author b) = false → C.round b = r + 1 →
    ∃ h w, i ≤ h ∧ faulty w = false ∧ clock h + T.wait ≤ clock j ∧
      Quorate C ((S h).members w).dag r := by
  induction j using Nat.strongRecOn with
  | ind j ih =>
    intro b hj new hb br
    rcases P.waits j hj b new hb r br with q | ⟨h, _, hc, q⟩
    · obtain ⟨c, h, hi, hh, new', hc, cr⟩ := P.honest L (by omega) q
      obtain ⟨g, w, gi, hw, time, q⟩ := ih h hh c hi new' hc cr
      exact ⟨g, w, gi, hw, Nat.le_trans time (L.unfolds.later (Nat.le_of_lt hh)), q⟩
    · obtain ⟨_, g, gi, gh, _⟩ := P.honest L hr q
      exact ⟨h, _, by omega, hb, hc, q⟩

/-- So was each round before it. -/
theorem waited_before {r : Nat} (hr : r₀ ≤ r) : ∀ d j b, i ≤ j → New S j b →
    faulty (C.author b) = false → C.round b = r + d + 1 →
    ∃ h w, i ≤ h ∧ faulty w = false ∧ clock h + T.wait ≤ clock j ∧
      Quorate C ((S h).members w).dag r := by
  intro d
  induction d with
  | zero => intro j b hj new hb br; exact P.waited L hr j b hj new hb br
  | succ d ih =>
    intro j b hj new hb br
    obtain ⟨h, w, hi, _, time, q⟩ := P.waited L (r := r + d + 1) (by omega) j b hj new hb br
    obtain ⟨c, g, gi, gh, new', hc, cr⟩ := P.honest L (by omega) q
    obtain ⟨h', w', hi', hw', time', q'⟩ := ih g c gi new' hc cr
    have := L.unfolds.later (Nat.le_of_lt gh)
    exact ⟨h', w', hi', hw', by omega, q'⟩

/-- Soon after one honest member holds a quorum's blocks of a round, each has
made its own block of that very round. -/
theorem in_step {r j h : Nat} (hr : r₀ ≤ r) (hj : i ≤ j) {w : Fin K.n} (hw : faulty w = false)
    (q : Quorate C ((S j).members w).dag r) (hh : clock j + T.delivery + T.work ≤ clock h)
    {v : Fin K.n} (hv : faulty v = false) :
    ∃ b, (S h).made b ∧ C.author b = v ∧ C.round b = r := by
  have U := L.unfolds
  have past : ∀ {j h w}, i ≤ j → faulty w = false → Quorate C ((S j).members w).dag r →
      clock j + T.delivery + T.work ≤ clock h →
      ∃ b, (S h).made b ∧ C.author b = v ∧ r ≤ C.round b := by
    intro j h w hj hw q hh
    obtain ⟨g, hg, time⟩ := U.at_time j (Nat.le_add_right (clock j) T.delivery)
    refine P.follows g (by omega) v hv r (Nat.le_trans q (tally_mono fun x hx xr => ⟨?_, xr⟩)) h
      (by omega)
    simp only [beq_iff_eq] at xr
    exact P.reaches L hj (by omega) (by omega) (.inr ⟨w, hw, hx⟩)
      (by have := P.open'; omega) hv
  -- Its first block of the round or a later one.
  have least : ∀ k b, C.round b ≤ k → (S h).made b → C.author b = v → r ≤ C.round b →
      ∃ b, (S h).made b ∧ C.author b = v ∧ r ≤ C.round b ∧
        ∀ c, (S h).made c → C.author c = v → r ≤ C.round c → C.round b ≤ C.round c := by
    intro k
    induction k with
    | zero => intro b hk hb ba br; exact ⟨b, hb, ba, br, fun c _ _ _ => by omega⟩
    | succ k ih =>
      intro b hk hb ba br
      by_cases all : ∀ c, (S h).made c → C.author c = v → r ≤ C.round c → C.round b ≤ C.round c
      · exact ⟨b, hb, ba, br, all⟩
      · simp only [Classical.not_forall] at all
        obtain ⟨c, hc, ca, cr, no⟩ := all
        exact ih c (by omega) hc ca cr
  obtain ⟨b, hb, ba, br⟩ := past hj hw q hh
  obtain ⟨b, hb, ba, br, first⟩ := least _ b (Nat.le_refl _) hb ba br
  refine ⟨b, hb, ba, Classical.byContradiction fun ne => ?_⟩
  -- Were it of a later round, all would have waited, and it made one before.
  have bf : faulty (C.author b) = false := by rw [ba]; exact hv
  obtain ⟨g, gi, gh, new⟩ := P.born L hb (by omega)
  obtain ⟨g', w', gi', hw', time, q'⟩ :=
    P.waited_before L hr (C.round b - r - 1) g b gi new bf (by omega)
  obtain ⟨e, he, time'⟩ := U.at_time g'
    (show clock g' ≤ clock g' + T.delivery + T.work by omega)
  obtain ⟨c, hc, ca, cr⟩ := past gi' hw' q' (Nat.le_of_eq time'.symm)
  have := T.long
  have eg : e < g := U.sooner (by omega)
  have := U.rises new bf (U.made (Nat.le_of_lt eg) hc) (by rw [ca, ba])
  have := first c (U.made (by omega) hc) ca cr
  omega

/-- Every round is held by a quorum in the end, and none is left out. -/
theorem each_round {r : Nat} (hr : r₀ ≤ r) :
    ∃ j w, i ≤ j ∧ faulty w = false ∧ Quorate C ((S j).members w).dag r := by
  obtain ⟨j, w, r', _, hr', q⟩ := L.endless (r + 1)
  obtain ⟨b, h, hi, _, new, hb, br⟩ := P.honest L (by omega) q
  obtain ⟨g, w', gi, hw', _, q'⟩ :=
    P.waited_before L hr (r' - r - 1) h b hi new hb (by omega)
  exact ⟨g, w', gi, hw', q'⟩

/-- Each honest member makes a block of each round. -/
theorem makes {r : Nat} (hr : r₀ ≤ r) : ∃ j, i ≤ j ∧ ∀ v, faulty v = false →
    ∃ b, (S j).made b ∧ C.author b = v ∧ C.round b = r := by
  obtain ⟨j, w, hj, hw, q⟩ := P.each_round L hr
  obtain ⟨h, hh, time⟩ := L.unfolds.past j (clock j + T.delivery + T.work)
  exact ⟨h, by omega, fun v hv => P.in_step L hr hj hw q time hv⟩

/-- When an honest member makes a block, it holds each honest one of every
round before, from `r₀` on. -/
theorem sees {r j g : Nat} {b c : B} (hr : r₀ ≤ r) (hj : i ≤ j) (new : New S j b)
    (hb : faulty (C.author b) = false) (later : r < C.round b) (hc : (S g).made c)
    (cf : faulty (C.author c) = false) (cr : C.round c = r) :
    c ∈ ((S j).members (C.author b)).dag := by
  have U := L.unfolds
  obtain ⟨h, w, hi, hw, time, q⟩ :=
    P.waited_before L hr (C.round b - r - 1) j b hj new hb (by omega)
  obtain ⟨e, he, time'⟩ := U.at_time h (show clock h ≤ clock h + T.delivery + T.work by omega)
  obtain ⟨c', hc', ca, cr'⟩ := P.in_step L hr hi hw q (Nat.le_of_eq time'.symm) cf
  obtain rfl : c' = c := (U.good (max e g)).world.single c' c (U.made (by omega) hc')
    (U.made (by omega) hc) (by rw [ca]; exact cf) ca (by omega)
  have := T.long
  exact P.reaches L (by omega) hj (by omega) (.inl ⟨hc', cf⟩) (by have := P.open'; omega) hb

/-- A block of an honest leader is claimed by every honest member. -/
theorem claimed {r j g : Nat} {b t : B} (hr : r₀ ≤ r) (hj : i ≤ j) (new : New S j b)
    (hb : faulty (C.author b) = false) (br : C.round b = r + 2) (ht : (S g).made t)
    (tf : faulty (C.author t) = false) (slot : inSlot C ⟨r, 0⟩ t = true) :
    claims C ⟨r, 0⟩ (.commit t) b = true := by
  have U := L.unfolds
  have tr : C.round t = r := (inSlot_iff.mp slot).1
  have rp := P.first_round
  have tl : leads C t = true := by
    simp only [leads, Bool.and_eq_true, decide_eq_true_eq, List.any_eq_true, List.mem_range,
      beq_iff_eq]
    exact ⟨by omega, 0, K.ranks_pos, by rw [tr, (inSlot_iff.mp slot).2]⟩
  have D := (L.diligent _ hb).builds j b new rfl
  have := D.claims ⟨r, 0⟩ br (by simp only; omega) K.ranks_pos t (by
    simp only [shows, Bool.and_eq_true, decide_eq_true_eq, List.contains_iff_mem]
    refine ⟨⟨P.sees L hr hj new hb (by omega) ht tf tr, slot⟩, tally_honest U.few fun v hv => ?_⟩
    obtain ⟨h, _, made⟩ := P.makes L (r := r + 1) (by omega)
    obtain ⟨x, hx, xa, xr⟩ := made v hv
    have xf : faulty (C.author x) = false := by rw [xa]; exact hv
    refine ⟨x, P.sees L (by omega) hj new hb (by omega) hx xf xr, xa, ?_⟩
    -- That one voted for it.
    obtain ⟨e, ei, _, new'⟩ := P.born L hx (by omega)
    have D' := (L.diligent _ xf).builds e x new' rfl
    obtain ⟨t', mem, ta, tr'⟩ := D'.votes t (P.sees L hr ei new' xf (by omega) ht tf tr) tl
      (by omega)
    have := ((U.good e).held (C.author x)).known t' (D'.held t' mem)
    obtain rfl : t' = t := (U.good (max e g)).world.single t' t (U.made (by omega) this)
      (U.made (by omega) ht) (by rw [ta]; exact tf) ta tr'
    exact votes_iff.mpr ⟨by omega, mem⟩)
  simp only [claims, Bool.and_eq_true, beq_iff_eq]
  exact ⟨br, this⟩

/-- In the end every honest member holds what crowns an honest first
leader. -/
theorem crowned {r : Nat} (hr : r₀ < r) (honest : faulty (K.leader r 0) = false) :
    ∃ h, i ≤ h ∧ ∀ j, h ≤ j → ∀ v, faulty v = false →
      ∃ t, Crown C faulty ((S j).members v).dag r t := by
  have U := L.unfolds
  have open' := P.open'
  obtain ⟨e, ei, made⟩ := P.makes L (Nat.le_of_lt hr)
  obtain ⟨t, ht, ta, tr⟩ := made _ honest
  have tf : faulty (C.author t) = false := by rw [ta]; exact honest
  have slot : inSlot C ⟨r, 0⟩ t = true := inSlot_iff.mpr ⟨tr, ta⟩
  obtain ⟨e', ei', made'⟩ := P.makes L (r := r + 2) (by omega)
  obtain ⟨h, hh, time⟩ := U.past (max e e') (clock (max e e') + T.delivery)
  refine ⟨h, by omega, fun j hj v hv => ⟨t, ?_⟩⟩
  have reach : ∀ b, (S (max e e')).made b → faulty (C.author b) = false → r ≤ C.round b →
      b ∈ ((S j).members v).dag := fun b hb hf br =>
    P.reaches L (by omega) (by omega) (Nat.le_trans time (U.later hj)) (.inl ⟨hb, hf⟩)
      (by omega) hv
  refine ⟨reach t (U.made (by omega) ht) tf (by omega), slot, tf, ?_, ?_⟩
  · refine tally_honest U.few fun w hw => ?_
    obtain ⟨b, hb, ba, br⟩ := made' w hw
    have bf : faulty (C.author b) = false := by rw [ba]; exact hw
    obtain ⟨g, gi, _, new⟩ := P.born L hb (by omega)
    exact ⟨b, reach b (U.made (by omega) hb) bf (by omega), ba,
      P.claimed L (Nat.le_of_lt hr) gi new bf br ht tf slot⟩
  · intro w hw
    obtain ⟨g, gi, _, new⟩ := P.born L ht (by omega)
    obtain ⟨e₂, _, made₂⟩ := P.makes L (r := r - 1) (by omega)
    obtain ⟨z, hz, za, zr⟩ := made₂ w hw
    have zf : faulty (C.author z) = false := by rw [za]; exact hw
    have tl : leads C t = true := by
      simp only [leads, Bool.and_eq_true, decide_eq_true_eq, List.any_eq_true, List.mem_range,
        beq_iff_eq]
      exact ⟨by omega, 0, K.ranks_pos, by rw [tr, ta]⟩
    obtain ⟨z', mem, za', zr'⟩ := ((L.diligent _ tf).builds g t new rfl).sweeps tl z
      (P.sees L (by omega) gi new tf (by omega) hz zf zr) (by omega)
    exact ⟨z', mem, by rw [za', za], by omega⟩

/-- So they are not stuck. -/
theorem absurd' : False := by
  have U := L.unfolds
  obtain ⟨q, hq, leaders⟩ := L.leaders r₀
  have crown : ∀ n, n < 3 → ∃ h, i ≤ h ∧ ∀ j, h ≤ j → ∀ v, faulty v = false →
      ∃ t, Crown C faulty ((S j).members v).dag (1 + (q + n)) t := fun n hn =>
    P.crowned L (by omega) (leaders n hn)
  obtain ⟨h₀, i₀, c₀⟩ := crown 0 (by omega)
  obtain ⟨h₁, _, c₁⟩ := crown 1 (by omega)
  obtain ⟨h₂, _, c₂⟩ := crown 2 (by omega)
  obtain ⟨v, hv⟩ := L.someone
  let J := max h₀ (max h₁ h₂)
  have hold : ∀ j, J ≤ j → ∀ n, n < 3 →
      ∃ t, Crown C faulty ((S j).members v).dag (1 + (q + n)) t := fun j hj n hn => by
    match n, hn with
    | 0, _ => exact c₀ j (by omega) v hv
    | 1, _ => exact c₁ j (by omega) v hv
    | 2, _ => exact c₂ j (by omega) v hv
  have first : ∀ j, J ≤ j → ∃ t, Crown C faulty ((S j).members v).dag (1 + q) t := fun j hj => by
    simpa using hold j hj 0 (by omega)
  -- One of them decides every slot up to the first crown's, that one too.
  have goes : ∀ n, n ≤ q * K.ranks + 1 →
      ∃ j, J ≤ j ∧ n ≤ ((S j).members v).decided.length := by
    intro n
    induction n with
    | zero => intro _; exact ⟨J, Nat.le_refl _, Nat.zero_le _⟩
    | succ n ih =>
      intro hn
      obtain ⟨j, hj, len⟩ := ih (by omega)
      by_cases more : n < ((S j).members v).decided.length
      · exact ⟨j, hj, more⟩
      have len : ((S j).members v).decided.length = n := by omega
      have G := U.good j
      have view := (G.held v).view
      have next : ∃ k, decided C ((S j).members v).dag n k ≠ .undecided := by
        by_cases e : n = q * K.ranks
        · subst e
          obtain ⟨t, T⟩ := first j hj
          rw [len, slotAt_first] at view
          exact ⟨0, by rw [T.decides G.world view (Nat.le_refl _)]; simp⟩
        · have before : n < q * K.ranks := by omega
          rw [len] at view
          exact ⟨_, crowns_settle G.world view L.fast (hold j hj)
            (N := n + (q + 2) * K.ranks + 1) (by omega) _ n (Nat.add_sub_cancel' (by omega))
            (Nat.le_refl _) (slotAt_before before)⟩
      obtain ⟨k, next⟩ := next
      obtain ⟨h, past⟩ := (L.diligent v hv).decides j k (by rw [len]; exact next)
      have := U.longer (Nat.le_max_left h j) v
      exact ⟨max h j, by omega, by omega⟩
  obtain ⟨j, hj, len⟩ := goes _ (Nat.le_refl _)
  -- It commits that one, of a later round than its last.
  obtain ⟨t, T⟩ := first j hj
  have G := U.good j
  have H := G.held v
  have got := List.getElem?_eq_getElem (show q * K.ranks < ((S j).members v).decided.length by omega)
  obtain ⟨nu, D, k, V, e⟩ := H.backed _ _ got
  have last : ((S j).members v).last = l := P.stays j (by omega) v hv
  have open' := P.open'
  have shown : Shown C (S j).made ⟨1 + q, 0⟩ (.commit t) := by
    obtain ⟨x, hx, _, cx⟩ := quorum_honest U.few T.claimed
    exact H.claims x hx _ _ (by
      simp only [keeps, decide_eq_true_eq]
      exact Nat.lt_of_lt_of_le (by omega : _ < 1 + q) (Nat.le_add_right _ _)) K.ranks_pos cx
  have firm : Firm C (S j).made (slotAt K (q * K.ranks)) (.commit t) := by
    rw [slotAt_first]
    exact .slow t _ H.known shown T.claimed
  have := (firm_binds G.world V (Nat.le_refl _) firm k).resolve_right (by rw [e]; exact nu)
  rw [e] at this
  rw [this] at got
  have := H.commit_le got
  have at' : C.round t = 1 + q := (inSlot_iff.mp T.slot).1
  omega

end Stuck

/-- What makes a member decide a slot that no honest one had. -/
theorem Moves.decided {i : Nat} {T : State K B} (h : Moves C faulty S i T) {l : Nat}
    (none' : ∀ j, j ≤ i → ∀ v, faulty v = false → ((S j).members v).decided.length ≤ l)
    {v : Fin K.n} (hv : faulty v = false) (more : l < (T.members v).decided.length) :
    ((S i).members v).decided.length = l ∧
      ∃ k, decided C ((S i).members v).dag l k ≠ .undecided := by
  have low := none' i (Nat.le_refl i) v hv
  cases h with
  | rest => omega
  | over u w honest j past _ =>
    simp only [State.set] at more
    split at more
    · have := none' j past w honest; simp only at more; omega
    · omega
  | step h => cases h with
    | make => simp only at more; omega
    | act u m does =>
      simp only [State.set] at more
      split at more
      · next e =>
        subst e
        cases does with
        | take | drop => simp only at more; omega
        | skip k next =>
          simp only [List.length_append, List.length_singleton] at more
          have e : ((S i).members v).decided.length = l := by omega
          exact ⟨e, k, by rw [← e, next]; simp⟩
        | commit k b next =>
          simp only [List.length_append, List.length_singleton] at more
          have e : ((S i).members v).decided.length = l := by omega
          exact ⟨e, k, by rw [← e, next]; simp⟩
      · omega

/-- Of what two honest members decided, at any two moments, one list begins
with the other. -/
theorem Unfolds.alike (U : Unfolds C faulty S clock) (i j : Nat) (v w : Fin K.n) :
    ((S i).members v).decided <+: ((S j).members w).decided ∨
      ((S j).members w).decided <+: ((S i).members v).decided := by
  have G := U.good (max i j)
  exact (((U.good i).held v).mono fun _ => U.made (Nat.le_max_left i j)).alike G.world
    (((U.good j).held w).mono fun _ => U.made (Nat.le_max_right i j))

/-- What a member committed last is of no later round than what it does
later. -/
theorem Unfolds.last_le (U : Unfolds C faulty S clock) {i j : Nat} (h : i ≤ j) (v : Fin K.n) :
    ((S i).members v).last ≤ ((S j).members v).last := by
  refine (((U.good i).held v).mono fun _ => U.made h).last_le ((U.good j).held v) ?_
  rcases U.alike i j v v with p | p
  · exact p
  · exact (p.eq_of_length_le (U.longer h v)) ▸ List.prefix_refl _

/-- The first honest member to decide a slot does so by the blocks it holds, as
one that decided all the slots before. -/
theorem Unfolds.first (U : Unfolds C faulty S clock) {l : Nat} :
    ∀ i w, faulty w = false → l < ((S i).members w).decided.length →
      ∃ i' w', i' < i ∧ faulty w' = false ∧ ((S i').members w').decided.length = l ∧
        ∃ k, decided C ((S i').members w').dag l k ≠ .undecided := by
  intro i
  induction i with
  | zero =>
    obtain ⟨_, start⟩ := U.start
    intro w _ more
    rw [start.members] at more
    exact absurd more (Nat.not_lt_zero _)
  | succ i ih =>
    intro w hw more
    by_cases h : ∃ v, faulty v = false ∧ l < ((S i).members v).decided.length
    · obtain ⟨v, hv, h⟩ := h
      obtain ⟨i', w', hi, rest⟩ := ih v hv h
      exact ⟨i', w', by omega, rest⟩
    · obtain ⟨len, k, next⟩ := (U.moves i).decided
        (fun j hj v hv => Nat.le_trans (U.longer hj v)
          (Nat.le_of_not_lt fun m => h ⟨v, hv, m⟩)) hw more
      exact ⟨i, w, by omega, hw, len, k, next⟩

/-- What one honest member decides, all do, but those for which it is `over`:
if the others get the blocks they lack, and decide what those decide. -/
theorem Unfolds.follow (U : Unfolds C faulty S clock) {over : Fin K.n → Nat → Prop}
    (delivers : ∀ i b w, faulty w = false → b ∈ ((S i).members w).dag →
      ∀ j, max T.calm (clock i) + T.delivery ≤ clock j → ∀ v, faulty v = false →
        b ∈ ((S j).members v).dag ∨ C.round b < ((S j).members v).last ∨ over v j)
    (decides : ∀ i v k, faulty v = false →
      decided C ((S i).members v).dag ((S i).members v).decided.length k ≠ .undecided →
      ∃ j, ((S i).members v).decided.length < ((S j).members v).decided.length ∨ over v j)
    (l : Nat) :
    ∀ i w, faulty w = false → l < ((S i).members w).decided.length →
      ∀ v, faulty v = false → ∃ j, l < ((S j).members v).decided.length ∨ over v j := by
  induction l using Nat.strongRecOn with
  | ind l ih =>
  intro i w hw more v hv
  apply Classical.byContradiction
  intro no
  have low : ∀ i, ((S i).members v).decided.length ≤ l := fun i =>
    Nat.le_of_not_lt fun h => no ⟨i, .inl h⟩
  have on : ∀ i, ¬ over v i := fun i h => no ⟨i, .inr h⟩
  have come : ∃ i₀, l ≤ ((S i₀).members v).decided.length := by
    cases l with
    | zero => exact ⟨0, Nat.zero_le _⟩
    | succ l =>
      obtain ⟨j, h⟩ := ih l (Nat.lt_succ_self l) i w hw (by omega) v hv
      exact ⟨j, h.resolve_right (on j)⟩
  obtain ⟨i₀, come⟩ := come
  -- The first of them to decide it has blocks that this one gets too.
  obtain ⟨i, w, _, hw, len, k, next⟩ := U.first i w hw more
  obtain ⟨j, hj, time⟩ := U.past (max i i₀) (max T.calm (clock i) + T.delivery)
  have G := U.good j
  have := U.longer (show i₀ ≤ j by omega) v
  have same : ((S j).members v).decided.length = l := Nat.le_antisymm (low j) (by omega)
  have V := ((U.good i).held w).view.mono fun b hb => U.made (show i ≤ j by omega) hb
  have V' := (G.held v).view
  have ahead := (G.held v).ahead
  rw [len] at V
  rw [same] at V' ahead
  have := decided_stays G.world V V' (fun x hx hr => by
      rcases delivers i x w hw hx j time v hv with h | h | h
      · exact h
      · omega
      · exact absurd h (on j))
    (Nat.le_refl _) next
  obtain ⟨h, past⟩ := decides j v k hv (by rw [same]; exact this)
  have := low h
  exact past.elim (by omega) (on h)

/-- What one honest member decides, all do. -/
theorem Lively.follow (L : Lively C faulty S clock T) (l : Nat) (i : Nat) (w : Fin K.n)
    (hw : faulty w = false) (more : l < ((S i).members w).decided.length) (v : Fin K.n)
    (hv : faulty v = false) : ∃ j, l < ((S j).members v).decided.length := by
  obtain ⟨j, h⟩ := L.unfolds.follow (T := T) (over := fun _ _ => False)
    (fun i b w hw hb j time v hv => (L.delivers i b (.inr ⟨w, hw, hb⟩) j time v hv).imp_right .inl)
    (fun i v k hv h => (L.diligent v hv).decides i k h |>.imp fun _ => .inl) l i w hw more v hv
  exact ⟨j, h.resolve_right id⟩

/-- From some moment on each honest member committed all that one of them did
by another. -/
theorem Lively.catches_up (L : Lively C faulty S clock T) (i : Nat) {w : Fin K.n}
    (hw : faulty w = false) : ∃ i', ∀ j, i' ≤ j → ∀ v, faulty v = false →
      ((S i).members w).subdags <+: ((S j).members v).subdags := by
  have U := L.unfolds
  refine in_the_end fun v hv => ?_
  have long : ∃ i', ∀ j, i' ≤ j →
      ((S i).members w).decided.length ≤ ((S j).members v).decided.length := by
    cases e : ((S i).members w).decided.length with
    | zero => exact ⟨0, fun _ _ => Nat.zero_le _⟩
    | succ l =>
      obtain ⟨j, h⟩ := L.follow l i w hw (by omega) v hv
      exact ⟨j, fun j' hj => Nat.le_trans h (U.longer hj v)⟩
  obtain ⟨i', long⟩ := long
  refine ⟨i', fun j hj => ?_⟩
  rw [((U.good i).held w).subdags, ((U.good j).held v).subdags]
  refine subdagsOf_prefix ?_
  rcases U.alike i j w v with h | h
  · exact h
  · exact (h.eq_of_length_le (long j hj)) ▸ List.prefix_refl _

/-- Each honest member commits leader blocks of later rounds than any. -/
theorem Lively.commits (L : Lively C faulty S clock T) (r : Nat) :
    ∀ v, faulty v = false → ∃ i, r ≤ ((S i).members v).last := by
  have U := L.unfolds
  induction r with
  | zero => intro v _; exact ⟨0, Nat.zero_le _⟩
  | succ r ih =>
  intro v hv
  apply Classical.byContradiction
  intro no
  have low : ∀ i, ((S i).members v).last ≤ r := fun i =>
    Nat.le_of_not_lt fun h => no ⟨i, h⟩
  obtain ⟨i₀, come⟩ := in_the_end fun w hw =>
    let ⟨i, hi⟩ := ih w hw
    (⟨i, fun j hj => Nat.le_trans hi (U.last_le hj w)⟩ :
      ∃ i, ∀ j, i ≤ j → r ≤ ((S j).members w).last)
  -- None commits a later one, or this one would too.
  have none' : ∀ i w, faulty w = false → ((S i).members w).last ≤ r := by
    intro i w hw
    apply Classical.byContradiction
    intro more
    have H := (U.good i).held w
    rcases lastOf_mem (C := C) ((S i).members w).decided 0 with h | ⟨n, b, at', hb⟩
    · rw [← H.latest] at h; omega
    · rw [← H.latest] at hb
      have hn := (List.getElem?_eq_some_iff.mp at').1
      obtain ⟨j, hj⟩ := L.follow n i w hw hn v hv
      have G := U.good (max i j)
      have longer := U.longer (Nat.le_max_right i j) v
      have got := List.getElem?_eq_getElem
        (show n < ((S (max i j)).members v).decided.length by omega)
      obtain ⟨nu, D, k, V, e⟩ := (G.held v).backed _ _ got
      obtain ⟨nu', D', k', V', e'⟩ := H.backed _ _ at'
      have := decisions_alike G.world V (V'.mono fun b hb => U.made (Nat.le_max_left i j) hb)
        (k + 1) (k' + 1) n (Nat.le_refl _) 0
        (decided C D n k) (decided C D' n k') (by simp [decisions, decided])
        (by simp [decisions, decided]) (by rw [e]; exact nu) (by rw [e']; exact nu')
      rw [e, e'] at this
      rw [this] at got
      have := (G.held v).commit_le got
      have := low (max i j)
      omega
  have stays : ∀ j, i₀ ≤ j → ∀ w, faulty w = false → ((S j).members w).last = r :=
    fun j hj w hw => Nat.le_antisymm (none' j w hw) (come j hj w hw)
  have still : ∀ w, faulty w = false → ∀ j, i₀ ≤ j →
      ((S j).members w).last = ((S i₀).members w).last := fun w hw j hj => by
    rw [stays j hj w hw, stays i₀ (Nat.le_refl _) w hw]
  obtain ⟨i₁, waits⟩ := in_the_end fun w hw => (L.diligent w hw).waits i₀ (still w hw)
  obtain ⟨i₂, follows⟩ := in_the_end fun w hw => (L.diligent w hw).follows i₀ (still w hw)
  obtain ⟨i, hi, calm⟩ := U.past (max i₀ (max i₁ i₂)) T.calm
  obtain ⟨r', top⟩ := U.top i
  refine Stuck.absurd' (i := i) (r₀ := max r (r' + 1)) (l := r) L ?_
  exact
    { stays := fun j hj => stays j (by omega)
      calm
      waits := fun j hj b new hb => waits j (by omega) _ hb b new rfl
      follows := fun j hj w hw => follows j (by omega) w hw
      fresh := fun b hb => by have := top b hb; omega
      first_round := by omega
      open' := by omega }

end Dag
