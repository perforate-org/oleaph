import Dag.Run
import Dag.View

/-! # What holds in every state of a run -/

namespace Dag
variable {K : Committee} {B : Type} [DecidableEq B] {C : Content K B}
variable {faulty : Fin K.n → Bool}

/-- `b` and the blocks it reaches through blocks above its floor, whoever
holds them. -/
inductive Below (C : Content K B) (b : B) : B → Prop
  | self : Below C b b
  | ref {y x : B} : Below C b y → x ∈ C.refs y → above C b x = true → Below C b x

open Classical in
/-- The sub-DAGs that `L` commits after the blocks `done`: a function of the
decisions, not of what a member holds. -/
noncomputable def subdagsOf (C : Content K B) : (B → Bool) → List (Decision B) → List (B → Bool)
  | _, [] => []
  | done, .commit b :: L =>
    let sub := fun x => decide (Below C b x ∧ above C b x = true) && !done x
    sub :: subdagsOf C (fun x => done x || sub x) L
  | done, _ :: L => subdagsOf C done L

omit [DecidableEq B] in
theorem subdagsOf_append (L M : List (Decision B)) : ∀ done,
    subdagsOf C done (L ++ M) =
      subdagsOf C done L ++ subdagsOf C (fun x => done x || taken (subdagsOf C done L) x) M := by
  induction L with
  | nil => intro done; simp [subdagsOf, taken]
  | cons d L ih =>
    intro done
    cases d <;> simp [subdagsOf, ih, taken, Bool.or_assoc]

/-- The round of the last leader block that `L` commits, after one of round
`r`. -/
def lastOf (C : Content K B) (r : Nat) (L : List (Decision B)) : Nat :=
  L.foldl (fun r d => match d with | .commit b => C.round b | _ => r) r

/-- What holds of a member, of the blocks `made`. -/
structure Held (C : Content K B) (made : B → Prop) (m : Member B) : Prop where
  known : ∀ b ∈ m.dag, made b
  sound : ∀ b ∈ m.dag, Sound C b
  closed : ∀ b ∈ m.dag, ∀ q ∈ C.refs b, needs C m.last b q = true → q ∈ m.dag
  claims : ∀ b ∈ m.dag, ∀ s : Slot, ∀ c, keeps K m.last s.round = true → s.rank < K.ranks →
    claims C s c b = true → Shown C made s c
  /-- What it has yet to decide is no earlier than what it committed. -/
  ahead : m.last ≤ (slotAt K m.decided.length).round
  /-- Each decision is one that some view makes. -/
  backed : ∀ (i : Nat) (d : Decision B), m.decided[i]? = some d → d ≠ Decision.undecided ∧
    ∃ D k, View C made (slotAt K i).round D ∧ decided C D i k = d
  subdags : m.subdags = subdagsOf C (fun _ => false) m.decided
  latest : m.last = lastOf C 0 m.decided

omit [DecidableEq B] in
theorem Shown.mono [DecidableEq B] {made made' : B → Prop} (h : ∀ b, made b → made' b) {s : Slot}
    {c : Claim B} (S : Shown C made s c) : Shown C made' s c :=
  let ⟨E, h1, h2, h3⟩ := S
  ⟨E, fun x hx => h x (h1 x hx), h2, h3⟩

theorem View.mono {made made' : B → Prop} (h : ∀ b, made b → made' b) {m : Nat} {D : List B}
    (V : View C made m D) : View C made' m D :=
  ⟨fun x hx => h x (V.known x hx), V.sound, V.closed,
    fun x hx s c hm hk hc => (V.claims x hx s c hm hk hc).mono h⟩

theorem Held.mono {made made' : B → Prop} (h : ∀ b, made b → made' b) {m : Member B}
    (H : Held C made m) : Held C made' m where
  known b hb := h b (H.known b hb)
  sound := H.sound
  closed := H.closed
  claims b hb s c hm hk hc := (H.claims b hb s c hm hk hc).mono h
  ahead := H.ahead
  backed i d hd :=
    let ⟨hu, D, k, V, e⟩ := H.backed i d hd
    ⟨hu, D, k, V.mono h, e⟩
  subdags := H.subdags
  latest := H.latest

/-- A member's DAG is complete from its next slot on. -/
theorem Held.view {made : B → Prop} {m : Member B} (H : Held C made m) :
    View C made (slotAt K m.decided.length).round m.dag where
  known := H.known
  sound := H.sound
  closed b hb q hq hr := H.closed b hb q hq (by
    have := H.ahead; have := K.depth_pos
    simp only [needs, keeps, Bool.and_eq_true, Bool.or_eq_true, decide_eq_true_eq]
    exact ⟨by omega, .inr (by omega)⟩)
  claims b hb s c hr hk hc := H.claims b hb s c (by
    have := H.ahead; have := K.depth_pos
    simp only [keeps, decide_eq_true_eq]; omega) hk hc

/-- What a member sweeps up is what the block reaches above its floor. -/
theorem Held.sweep {made : B → Prop} {m : Member B} (H : Held C made m) {b : B}
    (hb : b ∈ m.dag) (hr : m.last ≤ C.round b) (x : B) :
    (x ∈ history C m.dag b ∧ above C b x = true) ↔ (Below C b x ∧ above C b x = true) := by
  rw [mem_history hb H.sound]
  have low : ∀ y, Reach C m.dag b y → C.round y ≤ C.round b := by
    intro y hy
    induction hy with
    | self => exact Nat.le_refl _
    | ref hy hxy _ ih => have := (H.sound _ (hy.mem hb)).earlier hxy; omega
  constructor
  · rintro ⟨h, ha⟩
    refine ⟨?_, ha⟩
    induction h with
    | self => exact .self
    | @ref y x hy hxy _ ih =>
      have := (H.sound _ (hy.mem hb)).earlier hxy
      simp only [above, decide_eq_true_eq] at ha ih
      exact .ref (ih (by omega)) hxy (by simpa [above] using ha)
  · rintro ⟨h, ha⟩
    refine ⟨?_, ha⟩
    clear ha
    induction h with
    | self => exact .self
    | @ref y x _ hxy hx ih =>
      have := low y ih
      refine .ref ih hxy (H.closed y (ih.mem hb) x hxy ?_)
      simp only [above, decide_eq_true_eq] at hx
      simp only [needs, keeps, above, Bool.and_eq_true, Bool.or_eq_true, decide_eq_true_eq]
      exact ⟨by omega, .inl (by omega)⟩

/-- A member that holds blocks of round 0 alone. -/
theorem Held.newborn {made : B → Prop} {D : List B}
    (h : ∀ b ∈ D, made b ∧ C.round b = 0 ∧ C.refs b = []) : Held C made { dag := D } where
  known b hb := (h b hb).1
  sound b hb := .inr (h b hb).2
  closed b hb q hq := by simp [(h b hb).2.2] at hq
  claims b hb s c _ _ hc := by simp [Dag.claims, (h b hb).2.1] at hc
  ahead := Nat.zero_le _
  backed := by simp
  subdags := rfl
  latest := rfl

/-- What holds of a state. -/
structure Good (C : Content K B) (faulty : Fin K.n → Bool) (S : State K B) : Prop where
  world : World C faulty S.made
  held : ∀ v, Held C S.made (S.members v)

theorem Start.good {first : Fin K.n → B} {S : State K B} (h : Start C first S)
    (few : count faulty ≤ K.f) : Good C faulty S where
  world :=
    { few
      single := fun x y hx hy _ ha _ => by
        obtain ⟨v, rfl⟩ := (h.made x).mp hx
        obtain ⟨w, rfl⟩ := (h.made y).mp hy
        rw [h.author, h.author] at ha
        rw [ha]
      chain := fun x y hx _ _ _ hr => by
        obtain ⟨v, rfl⟩ := (h.made x).mp hx
        rw [h.round] at hr
        omega }
  held v := by
    rw [h.members]
    refine Held.newborn fun b hb => ?_
    obtain ⟨w, _, rfl⟩ := List.mem_map.mp hb
    exact ⟨(h.made _).mpr ⟨w, rfl⟩, h.round w, h.refs w⟩

theorem Good.set {S : State K B} (G : Good C faulty S) (v : Fin K.n) {m : Member B}
    (H : Held C S.made m) : Good C faulty (S.set v m) where
  world := G.world
  held w := by
    simp only [State.set]
    split
    · exact H
    · exact G.held w

theorem Held.take {made : B → Prop} {m : Member B} (H : Held C made m) {b : B} (hb : made b)
    (ok : acceptable C m.dag m.last b = true) : Held C made { m with dag := b :: m.dag } := by
  simp only [acceptable, Bool.and_eq_true] at ok
  obtain ⟨⟨⟨⟨wf, _⟩, refs⟩, _⟩, cl⟩ := ok
  refine ⟨?_, ?_, ?_, ?_, H.ahead, H.backed, H.subdags, H.latest⟩
  · intro x hx
    rcases List.mem_cons.mp hx with rfl | hx
    · exact hb
    · exact H.known x hx
  · intro x hx
    rcases List.mem_cons.mp hx with rfl | hx
    · exact .inl (formed wf)
    · exact H.sound x hx
  · intro x hx q hq hn
    refine List.mem_cons_of_mem _ ?_
    rcases List.mem_cons.mp hx with rfl | hx
    · have := List.all_eq_true.mp refs q hq
      simpa [show needs C m.last x q = true from hn] using this
    · exact H.closed x hx q hq hn
  · intro x hx s c hm hk hc
    rcases List.mem_cons.mp hx with rfl | hx
    · have hm : keeps K m.last s.round = true := hm
      simp only [Dag.claims, Bool.and_eq_true, beq_iff_eq] at hc
      by_cases early : C.round x < 3
      · simp only [wellFormed, Bool.and_eq_true, Bool.or_eq_true, decide_eq_true_eq] at wf
        rcases wf.2 with h | h
        · omega
        · have := List.all_eq_true.mp h s.rank (List.mem_range.mpr hk)
          simp [hc.2] at this
      · have at' : C.round x - 2 = s.round := by omega
        simp only [at', hm, early, decide_false, Bool.not_true, Bool.false_or,
          List.all_eq_true, List.mem_range] at cl
        have := cl s.rank hk
        rw [hc.2] at this
        exact ⟨m.dag, H.known, H.sound, this⟩
    · exact H.claims x hx s c hm hk hc

theorem Held.drop {made : B → Prop} {m : Member B} (H : Held C made m) {kept : B → Bool}
    (old : ∀ b, b ∈ m.dag → keeps K m.last (C.round b) = true → kept b = true) :
    Held C made { m with dag := m.dag.filter kept } := by
  refine ⟨?_, ?_, ?_, ?_, H.ahead, H.backed, H.subdags, H.latest⟩
  · intro b hb; exact H.known b (List.mem_filter.mp hb).1
  · intro b hb; exact H.sound b (List.mem_filter.mp hb).1
  · intro b hb q hq hn
    have hq' := H.closed b (List.mem_filter.mp hb).1 q hq hn
    have hn : needs C m.last b q = true := hn
    simp only [needs, Bool.and_eq_true] at hn
    exact List.mem_filter.mpr ⟨hq', old q hq' hn.1⟩
  · intro b hb; exact H.claims b (List.mem_filter.mp hb).1

/-- What a member decides next is backed by what it holds. -/
theorem Held.next {made : B → Prop} {m : Member B} (H : Held C made m) {k : Nat} {d : Decision B}
    (hd : d ≠ Decision.undecided) (next : decided C m.dag m.decided.length k = d) :
    ∀ (i : Nat) (e : Decision B), (m.decided ++ [d])[i]? = some e → e ≠ Decision.undecided ∧
      ∃ D k, View C made (slotAt K i).round D ∧ decided C D i k = e := by
  intro i e he
  by_cases hi : i < m.decided.length
  · rw [List.getElem?_append_left hi] at he
    exact H.backed i e he
  · rw [List.getElem?_append_right (by omega)] at he
    have : i = m.decided.length := by
      have := (List.getElem?_eq_some_iff.mp he).1
      simp at this; omega
    subst this
    simp at he
    subst he
    exact ⟨hd, m.dag, k, H.view, next⟩

theorem Held.skip {made : B → Prop} {m : Member B} (H : Held C made m) {k : Nat}
    (next : decided C m.dag m.decided.length k = .skip) :
    Held C made { m with decided := m.decided ++ [.skip] } where
  known := H.known
  sound := H.sound
  closed := H.closed
  claims := H.claims
  ahead := by
    simp only [List.length_append, List.length_singleton]
    exact Nat.le_trans H.ahead (slotAt_mono K (by omega))
  backed := H.next (by simp) next
  subdags := by simp [subdagsOf_append, subdagsOf, H.subdags]
  latest := by simp [lastOf, H.latest]

theorem Held.commit {made : B → Prop} {m : Member B} (H : Held C made m) {k : Nat} {b : B}
    (next : decided C m.dag m.decided.length k = .commit b) :
    Held C made
      { m with
        decided := m.decided ++ [.commit b]
        subdags := m.subdags ++ [sweeps C m.dag (taken m.subdags) b]
        last := C.round b } := by
  obtain ⟨hb, hs⟩ := decided_placed H.view (Nat.le_refl _) next
  have hr := (inSlot_iff.mp hs).1
  have later : m.last ≤ C.round b := by rw [hr]; exact H.ahead
  refine ⟨H.known, H.sound, ?_, ?_, ?_, H.next (by simp) next, ?_, by simp [lastOf]⟩
  · intro x hx q hq hn
    refine H.closed x hx q hq ?_
    simp only [needs, keeps, Bool.and_eq_true, Bool.or_eq_true, decide_eq_true_eq] at hn ⊢
    exact ⟨by omega, hn.2.imp id (by omega)⟩
  · intro x hx s c hm
    refine H.claims x hx s c ?_
    simp only [keeps, decide_eq_true_eq] at hm ⊢
    omega
  · simp only [List.length_append, List.length_singleton, hr]
    exact slotAt_mono K (by omega)
  · rw [subdagsOf_append, ← H.subdags]
    simp only [subdagsOf, Bool.false_or, List.append_cancel_left_eq, List.cons.injEq, and_true]
    funext x
    rw [Bool.eq_iff_iff]
    simp only [sweeps, Bool.and_eq_true, List.contains_iff_mem, decide_eq_true_eq,
      H.sweep hb later x]

theorem Does.held {made : B → Prop} {m m' : Member B} (h : Does C made m m')
    (H : Held C made m) : Held C made m' := by
  cases h with
  | take b had ok => exact H.take had ok
  | drop kept old => exact H.drop old
  | skip k next => exact H.skip next
  | commit k b next => exact H.commit next

/-- A block of an honest author that follows its others, or of a liar. -/
theorem World.make {made : B → Prop} (W : World C faulty made) {b : B}
    (honest : faulty (C.author b) = false → Follows C made b) :
    World C faulty fun c => c = b ∨ made c := by
  refine ⟨W.few, ?_, ?_⟩
  · intro x y hx hy hf ha hr
    rcases hx with rfl | hx <;> rcases hy with rfl | hy
    · rfl
    · have := (honest hf).1 y hy ha.symm; omega
    · have := (honest (ha ▸ hf)).1 x hx ha; omega
    · exact W.single x y hx hy hf ha hr
  · intro x y hx hy hf ha hr
    rcases hx with rfl | hx <;> rcases hy with rfl | hy
    · omega
    · obtain ⟨_, q, hq, qa, last⟩ := honest hf
      exact ⟨q, hq, qa, last y hy ha.symm⟩
    · have := (honest (ha ▸ hf)).1 x hx ha; omega
    · exact W.chain x y hx hy hf ha hr

theorem Step.good {S T : State K B} (h : Step C faulty S T) (G : Good C faulty S) :
    Good C faulty T := by
  cases h with
  | make b honest => exact ⟨G.world.make honest, fun v => (G.held v).mono fun _ h => .inr h⟩
  | act v m does => exact G.set v (does.held (G.held v))

theorem Steps.good {S T : State K B} (h : Steps C faulty S T) (G : Good C faulty S) :
    Good C faulty T := by
  induction h with
  | refl => exact G
  | step _ h ih => exact h.good ih

theorem Run.good {S : State K B} (R : Run C faulty S) : Good C faulty S := by
  obtain ⟨first, S₀, start, steps⟩ := R.steps
  exact steps.good (start.good R.few)

theorem Does.grows {there : B → Prop} {m m' : Member B} (h : Does C there m m') :
    m.decided <+: m'.decided ∧ m.subdags <+: m'.subdags := by
  cases h <;> simp

theorem Steps.grows {S T : State K B} (h : Steps C faulty S T) (v : Fin K.n) :
    (S.members v).decided <+: (T.members v).decided ∧
      (S.members v).subdags <+: (T.members v).subdags := by
  induction h with
  | refl => exact ⟨List.prefix_refl _, List.prefix_refl _⟩
  | step _ h ih =>
    refine ⟨ih.1.trans ?_, ih.2.trans ?_⟩ <;>
    · cases h with
      | make => exact List.prefix_refl _
      | act w m does =>
        simp only [State.set]; split
        · next e => subst e; first | exact does.grows.1 | exact does.grows.2
        · exact List.prefix_refl _

theorem prefix_of_alike {α : Type} (L : List α) : ∀ L' : List α,
    (∀ (i : Nat) (d d' : α), L[i]? = some d → L'[i]? = some d' → d = d') →
      L <+: L' ∨ L' <+: L := by
  induction L with
  | nil => intro L' _; exact .inl (List.nil_prefix)
  | cons x L ih =>
    intro L' h
    cases L' with
    | nil => exact .inr (List.nil_prefix)
    | cons y L' =>
      have e := h 0 x y (by simp) (by simp)
      subst e
      rcases ih L' fun i d d' hd hd' => h (i + 1) d d' (by simpa using hd) (by simpa using hd')
        with h | h
      · exact .inl (List.prefix_cons_inj x |>.mpr h)
      · exact .inr (List.prefix_cons_inj x |>.mpr h)

/-- Of what two members decide of one world, one list begins with the
other. -/
theorem Held.alike {made : B → Prop} (W : World C faulty made) {m m' : Member B}
    (H : Held C made m) (H' : Held C made m') :
    m.decided <+: m'.decided ∨ m'.decided <+: m.decided := by
  refine prefix_of_alike _ _ fun i d d' h h' => ?_
  obtain ⟨hd, D, k, V, rfl⟩ := H.backed i d h
  obtain ⟨hd', D', k', V', rfl⟩ := H'.backed i d' h'
  exact decisions_alike W V V' (k + 1) (k' + 1) i (Nat.le_refl _) 0 _ _
    (by simp [decisions, decided]) (by simp [decisions, decided]) hd hd'

omit [DecidableEq B] in
theorem subdagsOf_prefix {L L' : List (Decision B)} (h : L <+: L') :
    subdagsOf C (fun _ => false) L <+: subdagsOf C (fun _ => false) L' := by
  obtain ⟨M, rfl⟩ := h
  rw [subdagsOf_append]
  exact List.prefix_append _ _

end Dag
