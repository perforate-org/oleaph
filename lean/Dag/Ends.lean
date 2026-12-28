import Dag.Consent
import Dag.Progress

/-! # Why a change that is wanted ends the epoch -/

namespace Dag
variable {K : Committee} {B : Type} [DecidableEq B] {C : Content K B}
variable {faulty : Fin K.n → Bool} {S : Nat → State K B} {clock : Nat → Nat} {T : Bounds}

open Classical in
omit [DecidableEq B] in
/-- A leader block that is committed leaves out nothing that it reaches above
its floor. -/
theorem taken_commit {a x : B} (below : Below C a x) (high : above C a x = true) :
    ∀ (L : List (Decision B)) (done : B → Bool), .commit a ∈ L →
      done x = true ∨ taken (subdagsOf C done L) x = true := by
  intro L
  induction L with
  | nil => intro _ h; cases h
  | cons d L ih =>
    intro done h
    cases d with
    | commit b =>
      simp only [subdagsOf, taken, List.any_cons, Bool.or_eq_true]
      rcases List.mem_cons.mp h with e | h
      · cases e
        cases hd : done x
        · exact .inr (.inl (by simp [below, high]))
        · exact .inl rfl
      · rcases ih (fun y => done y || (decide (Below C b y ∧ above C b y = true) && !done y)) h
          with h | h
        · rcases (Bool.or_eq_true (done x) _).mp h with h | h
          · exact .inl h
          · exact .inr (.inl h)
        · exact .inr (.inr h)
    | skip | undecided =>
      simp only [subdagsOf]
      exact ih done (by simpa using h)

omit [DecidableEq B] in
theorem Own.rounds {b x : B} (h : Own C b x) : C.round x ≤ C.round b := by
  induction h with
  | self => exact Nat.le_refl _
  | ref _ _ _ lt ih => omega

omit [DecidableEq B] in
/-- A leader block reaches what a block that it refers to offers. -/
theorem Own.reached {a b x : B} (h : Own C b x) (hb : b ∈ C.refs a) :
    C.round a < C.round x + K.depth → Below C a x := by
  induction h with
  | self => exact fun hr => .ref .self hb (by simpa [above] using hr)
  | ref _ hx _ lt ih => exact fun hr => .ref (ih (by omega)) hx (by simpa [above] using hr)

/-- Again and again a leader block commits that refers to a new block of an
honest member, which made one of the round before as well. -/
theorem Lively.sweeps (L : Lively C faulty S clock T) (deep : 1 < K.depth) (i₀ : Nat) : ∃ i v a b j,
    faulty v = false ∧ .commit a ∈ ((S i).members v).decided ∧
      b ∈ C.refs a ∧ C.round b + 1 = C.round a ∧ faulty (C.author b) = false ∧
      i₀ ≤ j ∧ New S j b ∧ ∃ q ∈ C.refs b, C.author q = C.author b ∧ C.round q + 1 = C.round b := by
  have U := L.unfolds
  obtain ⟨r, top⟩ := U.top i₀
  obtain ⟨v, hv⟩ := L.someone
  obtain ⟨i, hi⟩ := L.commits (r + 3) v hv
  have H := (U.good i).held v
  rcases lastOf_mem (C := C) ((S i).members v).decided 0 with h | ⟨n, a, at', ha⟩
  · rw [← H.latest] at h; omega
  rw [← H.latest] at ha
  -- The first to commit it holds what it refers to.
  obtain ⟨i', w, less, hw, len, k, next⟩ :=
    U.first (l := n) i v hv (List.getElem?_eq_some_iff.mp at').1
  have G := U.good i'
  have V := (G.held w).view
  rw [len] at V
  obtain ⟨nu, D, k', V', e⟩ := H.backed _ _ at'
  have same := decisions_alike (U.good i).world
    (V.mono fun b hb => U.made (Nat.le_of_lt less) hb) V'
    (k + 1) (k' + 1) n (Nat.le_refl _) 0 (decided C ((S i').members w).dag n k) (decided C D n k')
    (by simp [decisions, decided]) (by simp [decisions, decided]) next (by rw [e]; exact nu)
  rw [e] at same
  obtain ⟨had, slot⟩ := decided_placed V (Nat.le_refl _) same
  have ahead := (G.held w).ahead
  rw [len, ← (inSlot_iff.mp slot).1] at ahead
  have form : Formed C a := ((G.held w).sound a had).resolve_right fun h => by omega
  have quorum := form.sweep (leads_of_inSlot slot) (by omega)
  have holds : ∀ q ∈ C.refs a, C.round q + 1 = C.round a → q ∈ ((S i').members w).dag := by
    intro q hq hr
    refine (G.held w).closed a had q hq ?_
    simp only [needs, keeps, above, Bool.and_eq_true, Bool.or_eq_true, decide_eq_true_eq]
    exact ⟨by omega, .inl (by omega)⟩
  -- One of those is of an honest member, which held a quorum's of the round
  -- before that.
  obtain ⟨c, hc, honest, hr⟩ := quorum_honest U.few quorum
  simp only [beq_iff_eq] at hr
  obtain ⟨j, hj, new⟩ := U.born ((G.held w).known c (holds c hc hr)) (by omega)
  obtain ⟨r', hr', before⟩ := ((L.diligent _ honest).builds j c new rfl).after
  obtain ⟨u, hu, hu', honest⟩ := meet
    (Nat.lt_of_le_of_lt (Nat.add_le_add_left U.few _)
      (Nat.lt_of_lt_of_le K.quorums (Nat.add_le_add quorum before)))
  obtain ⟨b, hb, rfl, br⟩ := by'_iff.mp hu
  obtain ⟨q, hq, qa, qr⟩ := by'_iff.mp hu'
  simp only [beq_iff_eq] at br qr
  have made := (G.held w).known b (holds b hb br)
  have qmade := U.made (Nat.le_of_lt hj) (((U.good j).held _).known q hq)
  obtain ⟨j', hj', new'⟩ := U.born made (by omega)
  obtain ⟨p, hp, pa, pr⟩ := G.world.chain b q made qmade honest qa.symm (by omega)
  have lt := ((G.held w).sound b (holds b hb br)).earlier hp
  refine ⟨i, v, a, b, j', hv, List.mem_of_getElem? at', hb, br, honest, ?_, new', p, hp, pa,
    by omega⟩
  apply Classical.byContradiction
  intro early
  have := top b (U.made (show j' + 1 ≤ i₀ by omega) new'.2)
  omega

variable {Key Change : Type} {N : Renewal K B Key Change} {key : Fin K.n → Key}
variable {has : Nat → Fin K.n → Order K Key Change → Prop}

namespace Renewal

omit [DecidableEq B] in
theorem taken_mono {L L' : List (B → Bool)} (h : L <+: L') {x : B} (t : taken L x = true) :
    taken L' x = true := by
  obtain ⟨M, rfl⟩ := h
  simp only [taken, List.any_append, Bool.or_eq_true] at *
  exact .inl t

omit [DecidableEq B] in
theorem Over.mono {L L' : List (B → Bool)} (h : L <+: L') : N.Over L → N.Over L'
  | ⟨M, hM, e⟩ => ⟨M, hM.trans h, e⟩

omit [DecidableEq B] in
theorem Settled.mono {L L' : List (B → Bool)} (h : L <+: L') :
    ∀ {o : Order K Key Change}, N.Settled L o → N.Settled L' o
  | .next v _, s => by
    obtain ⟨k, hk⟩ := Option.isSome_iff_exists.mp s
    exact Option.isSome_iff_exists.mpr ⟨k, N.first h hk⟩
  | .endorse _ _, ⟨x, t, c⟩ => ⟨x, taken_mono h t, c⟩
  | .change, s => Over.mono h s

omit [DecidableEq B] in
/-- What is committed is settled. -/
theorem settled {L : List (B → Bool)} {x : B} (t : taken L x = true) :
    ∀ {o : Order K Key Change}, N.carries x o → N.Settled L o
  | .next _ _, c => N.noted t c
  | .endorse _ _, c => ⟨x, t, c⟩
  | .change, c => by
    obtain ⟨sub, hs, hx⟩ := List.any_eq_true.mp t
    obtain ⟨M, M', rfl⟩ := List.append_of_mem hs
    exact ⟨M ++ [sub], ⟨M', by simp⟩, N.ends hx c⟩

end Renewal

open Renewal

/-- An order that an honest member has in hand is settled for all of them in the
end. -/
theorem Consents.lands (P : Consents C N faulty S key has) (L : Lively C faulty S clock T)
    (deep : 1 < K.depth) {v : Fin K.n} (hv : faulty v = false) {o : Order K Key Change} {i : Nat}
    (due : ∀ j, i ≤ j → N.Due (key v) ((S j).members v).subdags v o ∨
      N.Settled ((S j).members v).subdags o) :
    ∃ i', ∀ j, i' ≤ j → ∀ w, faulty w = false → N.Settled ((S j).members w).subdags o := by
  -- It is enough that it is settled for one of them once.
  suffices h : ∃ j w, faulty w = false ∧ N.Settled ((S j).members w).subdags o by
    obtain ⟨j, w, hw, s⟩ := h
    obtain ⟨i', later⟩ := L.catches_up j hw
    exact ⟨i', fun j hj v hv => s.mono (later j hj v hv)⟩
  apply Classical.byContradiction
  intro no
  have never : ∀ j w, faulty w = false → ¬ N.Settled ((S j).members w).subdags o :=
    fun j w hw s => no ⟨j, w, hw, s⟩
  obtain ⟨i₁, have'⟩ := P.takes_up i v o hv fun j hj => (due j hj).resolve_right (never j v hv)
  obtain ⟨i₂, all⟩ := P.hands_on i₁ v o hv have'
  obtain ⟨i₃, offers⟩ := in_the_end
    (P := fun w j => ∀ b, New S j b → C.author b = w →
      (∃ q ∈ C.refs b, C.author q = w ∧ C.round q + 1 = C.round b) →
      Offers C N b o ∨ N.Settled ((S j).members w).subdags o)
    fun w hw => P.offers i₂ w o hw fun j hj => all j hj w hw
  obtain ⟨j, w, a, b, h, hw, commit, hb, hr, honest, late, new, before⟩ := L.sweeps deep i₃
  rcases offers h late _ honest b new rfl before with ⟨x, own, has, high⟩ | s
  · have H := (L.unfolds.good j).held w
    refine never j w hw ?_
    rw [H.subdags]
    refine settled (x := x) ?_ has
    exact (taken_commit (own.reached hb (by omega)) (by simp only [above, decide_eq_true_eq]; omega)
      _ _ commit).resolve_left (by simp)
  · exact never h _ honest s

/-- From some moment on the keys on record are the same for all. -/
theorem Lively.names (L : Lively C faulty S clock T) (N : Renewal K B Key Change) :
    ∃ i names, ∀ j, i ≤ j → ∀ v, faulty v = false →
      N.named ((S j).members v).subdags = names := by
  -- Those of the ledger that has the most of them.
  have most : ∀ d, (∃ i w, faulty w = false ∧
        K.n ≤ d + count fun u => (N.named ((S i).members w).subdags u).isSome) →
      ∃ i w, faulty w = false ∧ ∀ j v, faulty v = false →
        (count fun u => (N.named ((S j).members v).subdags u).isSome) ≤
          count fun u => (N.named ((S i).members w).subdags u).isSome := by
    intro d
    induction d with
    | zero =>
      rintro ⟨i, w, hw, h⟩
      refine ⟨i, w, hw, fun j v _ => Nat.le_trans ?_ (by simpa using h)⟩
      simpa [count] using List.countP_le_length
        (p := fun u => (N.named ((S j).members v).subdags u).isSome) (l := List.finRange K.n)
    | succ d ih =>
      rintro ⟨i, w, hw, h⟩
      by_cases top : ∀ j v, faulty v = false →
          (count fun u => (N.named ((S j).members v).subdags u).isSome) ≤
            count fun u => (N.named ((S i).members w).subdags u).isSome
      · exact ⟨i, w, hw, top⟩
      · simp only [Classical.not_forall, Nat.not_le] at top
        obtain ⟨j, v, hv, more⟩ := top
        exact ih ⟨j, v, hv, by omega⟩
  obtain ⟨v, hv⟩ := L.someone
  obtain ⟨i, w, hw, top⟩ := most K.n ⟨0, v, hv, by omega⟩
  obtain ⟨i', later⟩ := L.catches_up i hw
  refine ⟨i', N.named ((S i).members w).subdags, fun j hj v hv => funext fun u => ?_⟩
  have on := later j hj v hv
  have still : ∀ u k, N.named ((S i).members w).subdags u = some k →
      N.named ((S j).members v).subdags u = some k := fun u k h => N.first on h
  cases e : N.named ((S i).members w).subdags u with
  | some k => exact still u k e
  | none =>
    apply Classical.byContradiction
    intro no
    have := count_mono (a := fun u => (N.named ((S i).members w).subdags u).isSome)
      (b := fun x => (N.named ((S j).members v).subdags x).isSome && x != u) fun x hx => by
        obtain ⟨k, hk⟩ := Option.isSome_iff_exists.mp hx
        have : x ≠ u := by rintro rfl; rw [e] at hk; cases hk
        simp [still x k hk, this]
    have less := count_except (c := fun x => (N.named ((S j).members v).subdags x).isSome) (l := u)
      (Option.isSome_iff_ne_none.mpr no)
    have := top j v hv
    omega

/-- The epoch ends for some honest member. -/
theorem Changing.over (R : Changing C N faulty S clock T key has) :
    ∃ i v, faulty v = false ∧ N.Over ((S i).members v).subdags := by
  apply Classical.byContradiction
  intro no
  have lasts : ∀ i v, faulty v = false → ¬ N.Over ((S i).members v).subdags :=
    fun i v hv h => no ⟨i, v, hv, h⟩
  obtain ⟨L, P⟩ := R.lasting lasts
  have few := R.unfolds.few
  -- The keys of all honest members,
  obtain ⟨i₁, keys⟩ := in_the_end
    (P := fun v j => ∀ w, faulty w = false → N.Settled ((S j).members w).subdags (.next v (key v)))
    fun v hv => P.lands L R.deep hv (i := 0) fun j _ => .inl .next
  obtain ⟨i₂, names, same⟩ := L.names N
  -- what they endorse by those,
  obtain ⟨i₃, endorsed⟩ := in_the_end
    (P := fun v j => ∀ w, faulty w = false →
      N.Settled ((S j).members w).subdags (.endorse v (N.wish names)))
    fun v hv => P.lands L R.deep hv (i := max i₁ i₂) fun j hj => by
      have := same j (by omega) v hv
      refine .inl (this ▸ .endorse (Nat.le_trans (honest_quorum few) (count_mono fun w hw => ?_)))
      exact keys j (by omega) w (by simpa using hw) v hv
  -- and the change.
  obtain ⟨v, hv⟩ := L.someone
  obtain ⟨i₄, over⟩ := P.lands L R.deep (o := .change) hv (i := i₃) fun j hj =>
    .inl (.change (N.wish names) (fun w => !faulty w) (honest_quorum few) fun w hw =>
      endorsed j hj w (by simpa using hw) v hv)
  exact lasts i₄ v hv (over i₄ (Nat.le_refl _) v hv)

/-! ## All end it alike -/

open Classical in
omit [DecidableEq B] in
/-- What a list of sub-DAGs begins with, some of the decisions committed. -/
theorem subdagsOf_split (L : List (Decision B)) : ∀ (done : B → Bool) M,
    M <+: subdagsOf C done L → ∃ P, P <+: L ∧ subdagsOf C done P = M := by
  induction L with
  | nil => exact fun _ _ h => ⟨[], List.nil_prefix, (List.prefix_nil.mp h).symm⟩
  | cons d L ih =>
    intro done M h
    cases d with
    | commit b =>
      cases M with
      | nil => exact ⟨[], List.nil_prefix, rfl⟩
      | cons sub M =>
        simp only [subdagsOf, List.cons_prefix_cons] at h
        obtain ⟨rfl, h⟩ := h
        obtain ⟨P, hP, e⟩ := ih _ M h
        exact ⟨.commit b :: P, List.cons_prefix_cons.mpr ⟨rfl, hP⟩, by simp only [subdagsOf, e]⟩
    | skip =>
      obtain ⟨P, hP, e⟩ := ih done M h
      exact ⟨.skip :: P, List.cons_prefix_cons.mpr ⟨rfl, hP⟩, e⟩
    | undecided =>
      obtain ⟨P, hP, e⟩ := ih done M h
      exact ⟨.undecided :: P, List.cons_prefix_cons.mpr ⟨rfl, hP⟩, e⟩

/-- A member that goes no further than the end of the epoch is at it, if the
epoch ended for it. -/
theorem Fresh.over {made : B → Prop} {m : Member B} (H : Held C made m)
    (f : Fresh C N.ended m.decided) (over : N.Over m.subdags) : N.ended m.subdags = true := by
  obtain ⟨M, hM, e⟩ := over
  rw [H.subdags] at hM
  obtain ⟨P, hP, rfl⟩ := subdagsOf_split _ _ _ hM
  by_cases eq : P = m.decided
  · rw [H.subdags, ← eq]; exact e
  · rw [f P hP eq] at e; cases e

/-- Two that are at the end hold the same. -/
theorem Fresh.same {made : B → Prop} (W : World C faulty made) {m m' : Member B}
    (H : Held C made m) (H' : Held C made m') (f : Fresh C N.ended m.decided)
    (f' : Fresh C N.ended m'.decided) (e : N.ended m.subdags = true)
    (e' : N.ended m'.subdags = true) : m.toLedger = m'.toLedger := by
  have p := Fresh.end_last W H H' e f'
  have p' := Fresh.end_last W H' H e' f
  exact H.same H' (p'.eq_of_length_le p.length_le)

/-- Once the epoch ended for one honest member, it does for all, with the same
ledger, if none goes further than its end. -/
theorem Closes.all_end (X : Closes C N faulty S clock T) (U : Unfolds C faulty S clock)
    (fresh : ∀ i v, faulty v = false → Fresh C N.ended ((S i).members v).decided) {i₀ : Nat}
    {w : Fin K.n} (hw : faulty w = false) (over : N.Over ((S i₀).members w).subdags) :
    ∃ i l, N.ended l.subdags = true ∧
      ∀ j, i ≤ j → ∀ v, faulty v = false → ((S j).members v).toLedger = l := by
  have H := (U.good i₀).held w
  have done := (fresh i₀ w hw).over H over
  have stays : ∀ {i j v}, faulty v = false → i ≤ j → N.ended ((S i).members v).subdags = true →
      N.ended ((S j).members v).subdags = true := by
    intro i j v hv h e
    have G := U.good j
    have H := ((U.good i).held v).mono fun _ => U.made h
    have p := Fresh.end_last G.world H (G.held v) e (fresh j v hv)
    have := H.same (G.held v) (p.eq_of_length_le (U.longer h v)).symm
    rwa [← this]
  have each : ∀ v, faulty v = false → ∃ j, N.ended ((S j).members v).subdags = true := by
    intro v hv
    suffices h : ∃ j, N.Over ((S j).members v).subdags by
      obtain ⟨j, h⟩ := h
      exact ⟨j, (fresh j v hv).over ((U.good j).held v) h⟩
    cases len : ((S i₀).members w).decided.length with
    | zero =>
      have : ((S i₀).members w).subdags = [] := by
        rw [H.subdags, List.eq_nil_of_length_eq_zero len]; rfl
      rw [this] at done
      exact ⟨0, [], List.nil_prefix, done⟩
    | succ l =>
      obtain ⟨j, h | h⟩ := U.follow (over := fun v j => N.Over ((S j).members v).subdags)
        X.delivers X.decides l i₀ w hw (by omega) v hv
      · refine ⟨j, _, ?_, done⟩
        rw [H.subdags, ((U.good j).held v).subdags]
        refine subdagsOf_prefix ?_
        rcases U.alike i₀ j w v with p | p
        · exact p
        · exact (p.eq_of_length_le (by omega)) ▸ List.prefix_refl _
      · exact ⟨j, h⟩
  obtain ⟨i, all⟩ := in_the_end (P := fun v j => N.ended ((S j).members v).subdags = true)
    fun v hv => (each v hv).imp fun _ h _ hj => stays hv hj h
  refine ⟨max i i₀, ((S i₀).members w).toLedger, done, fun j hj v hv => ?_⟩
  have G := U.good j
  exact Fresh.same G.world (G.held v) (H.mono fun _ => U.made (by omega)) (fresh j v hv)
    (fresh i₀ w hw) (all j (by omega) v hv) done

end Dag
