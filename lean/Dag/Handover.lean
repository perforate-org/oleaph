import Dag.Ends
import Dag.Onward

/-! # Why every node goes on to the next committee -/

namespace Dag.Shard
variable {Node B Key Change : Type} [DecidableEq Node] [DecidableEq B] {H : Shard Node B}
variable {R : Nat → Course Node B} {clock : Nat → Nat} {up : Node → Prop}

/-- A node leaves its epoch only for one after it. -/
theorem Step.onward {S T : Course Node B} (h : H.Step S T) (n : Node) :
    (S.nodes n).epoch <+: (T.nodes n).epoch := by
  cases h with
  | make | speak | plunder => exact List.prefix_refl _
  | act | leap | check | lapse =>
    simp only [Course.set]; split
    · next e => exact e ▸ List.prefix_refl _
    · exact List.prefix_refl _
  | enter =>
    simp only [Course.set]; split
    · next e => exact e ▸ List.prefix_append _ _
    · exact List.prefix_refl _

/-- What a node signed stays signed. -/
theorem Step.said {S T : Course Node B} (h : H.Step S T) {e : Epoch B} {n : Node} {l : Ledger B}
    (s : S.said e n l) : T.said e n l := by
  cases h <;> first | exact s | exact .inr s

namespace Goes
variable (G : H.Goes R clock)
include G

theorem steps (i : Nat) : H.Steps H.start (R i) := by
  induction i with
  | zero => exact G.start ▸ .refl _
  | succ i ih =>
    rcases G.moves i with h | h
    · exact h ▸ ih
    · exact .step ih h

theorem sane (i : Nat) : Sane H (R i) := (G.steps i).sane start_sane

theorem onward {i j : Nat} (h : i ≤ j) (n : Node) :
    ((R i).nodes n).epoch <+: ((R j).nodes n).epoch := by
  induction h with
  | refl => exact List.prefix_refl _
  | @step j _ ih =>
    rcases G.moves j with h | h
    · exact h.symm ▸ ih
    · exact ih.trans (h.onward n)

theorem said {i j : Nat} (h : i ≤ j) {e : Epoch B} {n : Node} {l : Ledger B}
    (s : (R i).said e n l) : (R j).said e n l := by
  induction h with
  | refl => exact s
  | @step j _ ih =>
    rcases G.moves j with h | h
    · exact h.symm ▸ ih
    · exact h.said ih

theorem past {i j : Nat} (h : i ≤ j) {e : Epoch B} {n : Node} (p : Past R e i n) :
    Past R e j n := by
  refine ⟨p.1.trans (G.onward h n), fun eq => p.2 (p.1.eq_of_length_le ?_)⟩
  have := (G.onward h n).length_le
  rwa [← eq] at this

omit G [DecidableEq Node] [DecidableEq B] in
theorem kept_in {e : Epoch B} {i : Nat} {v : Fin (H.committee e).n}
    (start : R 0 = H.start) (h : ((R i).nodes (H.seat e v)).epoch = e) :
    H.kept R e i v = ((R i).nodes (H.seat e v)).member := by
  cases i with
  | zero =>
    rw [start] at h ⊢
    have h : ([] : Epoch B) = e := h
    subst h
    rfl
  | succ i => simp only [kept, h, ite_true]

/-- Before its node comes to an epoch, a seat has nothing of it. -/
theorem kept_before {e : Epoch B} {v : Fin (H.committee e).n} (i : Nat)
    (h : ¬ Reached R e i (H.seat e v)) : H.kept R e i v = (H.newborn e).member := by
  induction i with
  | zero => rfl
  | succ i ih =>
    have no : ((R (i + 1)).nodes (H.seat e v)).epoch ≠ e := fun eq =>
      h (by unfold Reached; rw [eq]; exact List.prefix_refl _)
    simp only [kept, no, ite_false]
    exact ih fun r => h (r.trans (G.onward (Nat.le_succ i) _))

omit G [DecidableEq Node] [DecidableEq B] in
/-- A step that changes nothing that seat `v` keeps of the epoch. -/
theorem kept_still {e : Epoch B} {v : Fin (H.committee e).n} {i : Nat} (start : R 0 = H.start)
    (epoch : ((R (i + 1)).nodes (H.seat e v)).epoch = ((R i).nodes (H.seat e v)).epoch)
    (member : ((R (i + 1)).nodes (H.seat e v)).member = ((R i).nodes (H.seat e v)).member) :
    H.kept R e (i + 1) v = H.kept R e i v := by
  simp only [kept]
  split
  · next h => rw [member, kept_in start (epoch ▸ h)]
  · rfl

/-- What the node of a seat signed in the epoch, the seat kept by then. -/
theorem said_kept {e : Epoch B} {v : Fin (H.committee e).n} {l : Ledger B} (i : Nat)
    (s : (R i).said e (H.seat e v) l) : ∃ j, j ≤ i ∧ (H.kept R e j v).toLedger = l := by
  induction i with
  | zero => rw [G.start] at s; exact s.elim
  | succ i ih =>
    have old : (R i).said e (H.seat e v) l → ∃ j, j ≤ i + 1 ∧ (H.kept R e j v).toLedger = l :=
      fun s => (ih s).imp fun _ h => ⟨Nat.le_succ_of_le h.1, h.2⟩
    rcases G.moves i with same | step
    · exact old (same ▸ s)
    · generalize R (i + 1) = N at step s
      cases step with
      | speak n =>
        rcases s with ⟨here, rfl, rfl⟩ | s
        · exact ⟨i, Nat.le_succ i, by rw [kept_in G.start here.symm]⟩
        · exact old s
      | _ => exact old s

/-- An epoch that somebody came to is a run of its committee. -/
theorem unfolds {e : Epoch B} (few : Few H e) :
    Unfolds (H.content e) (H.loose e) (H.within R e) clock where
  few
  start := ⟨H.first e,
    { author := H.first_author e
      round := H.first_round e
      refs := H.first_refs e
      made := fun b => by simp only [within, G.start]; exact Iff.rfl
      members := fun _ => rfl }⟩
  ticks := G.ticks
  passes := G.passes
  moves i := by
    -- What makes no difference to the epoch.
    have rest : (R (i + 1)).made e = (R i).made e →
        (∀ v, H.kept R e (i + 1) v = H.kept R e i v) →
        Moves (H.content e) (H.loose e) (H.within R e) i (H.within R e (i + 1)) := by
      intro made kept
      have : H.within R e (i + 1) = H.within R e i := by
        simp only [within, made, funext kept]
      rw [this]
      exact .rest
    -- What a node does that is no member of it, or not in it.
    have away : ∀ n w, R (i + 1) = (R i).set n w → w.epoch = ((R i).nodes n).epoch →
        w.member = ((R i).nodes n).member ∨ ((R i).nodes n).epoch ≠ e ∨ (∀ v, H.seat e v ≠ n) →
        Moves (H.content e) (H.loose e) (H.within R e) i (H.within R e (i + 1)) := by
      intro n w step epoch idle
      refine rest (by rw [step]; rfl) fun v => ?_
      by_cases hn : H.seat e v = n
      · rcases idle with h | h | h
        · refine kept_still G.start ?_ ?_ <;> simp only [step, Course.set, hn, ite_true, epoch, h]
        · have no : ((R (i + 1)).nodes (H.seat e v)).epoch ≠ e := by
            simpa only [step, Course.set, hn, ite_true, epoch] using h
          simp only [kept, no, ite_false]
        · exact absurd hn (h v)
      · refine kept_still G.start ?_ ?_ <;> simp only [step, Course.set, hn, ite_false]
    -- What a member does that is in it.
    have acts : ∀ v m, R (i + 1) = (R i).set (H.seat e v)
          { (R i).nodes (H.seat e v) with member := m } → ((R i).nodes (H.seat e v)).epoch = e →
        H.within R e (i + 1) = (H.within R e i).set v m := by
      intro v m step here
      have members : ∀ w, H.kept R e (i + 1) w = if w = v then m else H.kept R e i w := by
        intro w
        by_cases hw : w = v
        · subst hw
          rw [kept_in G.start] <;> simp only [step, Course.set, ite_true, here]
        · have : H.seat e w ≠ H.seat e v := fun h => hw (G.apart e w v h)
          simp only [hw, ite_false]
          refine kept_still G.start ?_ ?_ <;> simp only [step, Course.set, this, ite_false]
      simp only [within, State.set, funext members]
      rw [step]; rfl
    rcases G.moves i with same | step
    · exact rest (by rw [same]) fun v => kept_still G.start (by rw [same]) (by rw [same])
    have sane := G.sane i
    generalize next : R (i + 1) = N at step
    cases step with
    | make d b honest =>
      have still : ∀ v, H.kept R e (i + 1) v = H.kept R e i v := fun v =>
        kept_still G.start (by rw [next]) (by rw [next])
      by_cases eq : d = e
      · subst eq
        have : H.within R d (i + 1) =
            { H.within R d i with made := fun c => c = b ∨ (H.within R d i).made c } := by
          simp only [within, funext still, next, State.mk.injEq, and_true]
          funext c
          simp
        rw [this]
        exact .step (.make b fun l => (honest l).2.2)
      · refine rest ?_ still
        rw [next]
        funext c
        simp [Ne.symm eq]
    | speak | plunder =>
      exact rest (by rw [next]) fun v => kept_still G.start (by rw [next]) (by rw [next])
    | check n | lapse n => exact away n _ next rfl (.inl rfl)
    | act n m lasts does =>
      by_cases h : ((R i).nodes n).epoch = e ∧ ∃ v, H.seat e v = n
      · obtain ⟨here, v, rfl⟩ := h
        rw [acts v m next here]
        have at' : ∀ {d}, d = e → Does (H.content d) ((R i).made d)
            ((R i).nodes (H.seat e v)).member m → Does (H.content e) ((R i).made e)
            ((R i).nodes (H.seat e v)).member m := by rintro _ rfl; exact id
        refine .step (.act v m ?_)
        have k : (H.within R e i).members v = _ := kept_in G.start here
        rw [k]
        exact at' here (sane.does does)
      · exact away n _ next rfl (.inr (by
          by_cases here : ((R i).nodes n).epoch = e
          · exact .inr fun v hv => h ⟨here, v, hv⟩
          · exact .inl here))
    | leap n l vouched behind =>
      by_cases h : ((R i).nodes n).epoch = e ∧ ∃ v, H.seat e v = n
      · obtain ⟨here, v, rfl⟩ := h
        rw [acts v _ next here]
        have p := (sane.behind vouched behind).length_le
        obtain ⟨Q, enough, all⟩ : H.Vouched (R i) e l := here ▸ vouched
        obtain ⟨w, hw, own⟩ := sane.signs few enough
        obtain ⟨j, past, rfl⟩ := G.said_kept i ((all w hw).resolve_left own)
        have k : (H.within R e i).members v = _ := kept_in G.start here
        rw [← k] at p ⊢
        exact .over v w (Bool.eq_false_iff.mpr fun h => own (.inl h)) j past p
      · exact away n _ next rfl (.inr (by
          by_cases here : ((R i).nodes n).epoch = e
          · exact .inr fun v hv => h ⟨here, v, hv⟩
          · exact .inl here))
    | enter n l vouched over =>
      refine rest (by rw [next]; rfl) fun v => ?_
      by_cases hn : H.seat e v = n
      · subst hn
        by_cases there : ((R i).nodes (H.seat e v)).epoch ++ [l.subdags] = e
        · have at' : ∀ {d}, d = e → (H.newborn d).member = (H.newborn e).member := by
            rintro _ rfl; rfl
          have new : H.kept R e (i + 1) v = (H.newborn e).member := by
            rw [kept_in G.start] <;> simp only [next, Course.set, ite_true]
            · exact at' there
            · exact there
          rw [new, G.kept_before i]
          intro r
          have := r.length_le
          have := congrArg List.length there
          simp only [List.length_append, List.length_singleton] at this
          omega
        · have no : ((R (i + 1)).nodes (H.seat e v)).epoch ≠ e := by
            simpa only [next, Course.set, ite_true, newborn] using there
          simp only [kept, no, ite_false]
      · refine kept_still G.start ?_ ?_ <;> simp only [next, Course.set, hn, ite_false]

/-- No seat goes further than the end of the epoch. -/
theorem kept_fresh {e : Epoch B} (i : Nat) (v : Fin (H.committee e).n) :
    Fresh (H.content e) (H.ended e) (H.kept R e i v).decided := by
  have newborn : Fresh (H.content e) (H.ended e) (H.newborn e).member.decided :=
    fun P hP ne => absurd (List.prefix_nil.mp hP) ne
  induction i with
  | zero => exact newborn
  | succ i ih =>
    by_cases here : ((R (i + 1)).nodes (H.seat e v)).epoch = e
    · have at' : ∀ {d}, d = e → Fresh (H.content d) (H.ended d)
          ((R (i + 1)).nodes (H.seat e v)).member.decided → Fresh (H.content e) (H.ended e)
          ((R (i + 1)).nodes (H.seat e v)).member.decided := by rintro _ rfl; exact id
      rw [kept_in G.start here]
      exact at' here ((G.sane (i + 1)).fresh _)
    · simp only [kept, here, ite_false]
      exact ih

variable (seated : ∀ e v, H.loose e v = false → up (H.seat e v))
include seated

omit G [DecidableEq Node] [DecidableEq B] in
theorem someone : ∃ n, up n := by
  have := honest_quorum H.few_first
  obtain ⟨v, hv⟩ := exists_of_count_pos (Nat.lt_of_lt_of_le (H.committee []).quorum_pos this)
  exact ⟨_, seated [] v (by simpa using hv)⟩

/-- Everyone leaves an epoch that is to change its committee, -/
theorem leaves {e : Epoch B} {N : Renewal (H.committee e) B Key Change}
    (came : ∀ n, up n → ∃ i, Reached R e i n) (A : H.Attends R clock up e N) :
    ∀ n, up n → ∃ i, Past R e i n := by
  by_cases gone : ∃ i v, H.loose e v = false ∧ Past R e i (H.seat e v)
  · obtain ⟨i, v, hv, p⟩ := gone
    exact A.shows i v hv p
  have stay : ∀ i v, H.loose e v = false → ¬ Past R e i (H.seat e v) :=
    fun i v hv p => gone ⟨i, v, hv, p⟩
  obtain ⟨T, key, has, changing, closes⟩ := A.changes stay
  have U := changing.unfolds
  obtain ⟨i₀, w, hw, over⟩ := changing.over
  obtain ⟨i₁, l, ended, all⟩ := closes.all_end U
    (fun i v _ => A.ends ▸ G.kept_fresh i v) hw over
  rw [A.ends] at ended
  have signed : ∀ v, H.loose e v = false → ∃ i, ∀ j, i ≤ j → (R j).said e (H.seat e v) l := by
    intro v hv
    obtain ⟨i, r⟩ := came _ (seated e v hv)
    have r := r.trans (G.onward (Nat.le_max_left i i₁) _)
    have here : ((R (max i i₁)).nodes (H.seat e v)).epoch = e :=
      Classical.byContradiction fun ne => stay _ v hv ⟨r, Ne.symm ne⟩
    have same := all (max i i₁) (Nat.le_max_right _ _) v hv
    simp only [within] at same
    rw [kept_in G.start here] at same
    obtain ⟨j, s⟩ := A.says _ v hv here (by rw [← same] at ended; exact ended)
    rw [same] at s
    exact ⟨j, fun j' hj => G.said hj s⟩
  obtain ⟨i, said⟩ := in_the_end signed
  exact A.learns i l ended (said i (Nat.le_refl i))

/-- and for the same one. -/
theorem next {e : Epoch B} {N : Renewal (H.committee e) B Key Change}
    (came : ∀ n, up n → ∃ i, Reached R e i n) (A : H.Attends R clock up e N) :
    ∃ L, H.ended e L = true ∧ ∀ n, up n → ∃ i, Reached R (e ++ [L]) i n := by
  obtain ⟨m, hm⟩ := someone seated
  have past := G.leaves seated came A
  have to : ∀ n, up n → ∃ i L, Reached R (e ++ [L]) i n := by
    intro n hn
    obtain ⟨i, ⟨M, hM⟩, ne⟩ := past n hn
    cases M with
    | nil => exact absurd (by simpa using hM) ne
    | cons L M => exact ⟨i, L, M, by simpa using hM⟩
  obtain ⟨i, L, r⟩ := to m hm
  refine ⟨L, ((G.sane i).way m e L r).1, fun n hn => ?_⟩
  obtain ⟨j, L', r'⟩ := to n hn
  have S := G.sane (max i j)
  obtain ⟨o, l, t, rfl⟩ := S.way m e L (r.trans (G.onward (Nat.le_max_left i j) m))
  obtain ⟨o', l', t', rfl⟩ := S.way n e L' (r'.trans (G.onward (Nat.le_max_right i j) n))
  have few := (S.way m |>.before (r.trans (G.onward (Nat.le_max_left i j) m))).before
    (List.prefix_append e _) |>.few
  rw [same_end (S.world e few) t t' o o']
  exact ⟨j, r'⟩

end Goes
end Dag.Shard
