import Dag.Live

/-!
# A run that keeps all that progress asks

`commits_never_end` would say nothing if no run were `Lively`. Here is one, the
least there can be: a member alone, which makes a block, takes it in and
commits the one before, for ever. `specs/dag/pace.qnt` runs larger committees
with liars. -/

namespace Dag.Alone

/-- One member, which leads every round. -/
def committee : Committee where
  n := 1
  f := 0
  p := 0
  ranks := 1
  depth := 64
  leader _ _ := 0
  third := by decide
  spare := by decide
  ranks_pos := by decide
  depth_pos := by decide

instance : OfNat (Fin committee.n) 0 := ⟨⟨0, by decide⟩⟩

/-- One block a round, named by it. Each comes after the last and claims the
commit of the one before that. -/
def blocks : Content committee Nat where
  author _ := 0
  round b := b
  refs b := if b = 0 then [] else [b - 1]
  claim b _ := if 3 ≤ b then some (.commit (b - 2)) else none

/-- What it holds of the rounds up to `r`. -/
def upTo : Nat → List Nat
  | 0 => [0]
  | r + 1 => (r + 1) :: upTo r

theorem mem_upTo {b : Nat} : ∀ {r}, b ∈ upTo r ↔ b ≤ r
  | 0 => by simp [upTo]
  | r + 1 => by simp only [upTo, List.mem_cons, mem_upTo]; omega

/-- The member once it holds its block of round `r`, and committed those
before. -/
def member : Nat → Member Nat
  | 0 => { dag := upTo 0 }
  | r + 1 =>
    if r = 0 then { member r with dag := upTo (r + 1) }
    else
      { dag := upTo (r + 1)
        decided := (member r).decided ++ [.commit r]
        subdags := (member r).subdags ++ [sweeps blocks (upTo (r + 1)) (taken (member r).subdags) r]
        last := r }

theorem dag : ∀ r, (member r).dag = upTo r
  | 0 => rfl
  | r + 1 => by simp only [member]; split <;> rfl

theorem last : ∀ r, (member r).last = r - 1
  | 0 => rfl
  | r + 1 => by
    simp only [member]
    split
    · next h => subst h; rfl
    · rfl

theorem length : ∀ r, (member r).decided.length = r - 1
  | 0 => rfl
  | r + 1 => by
    simp only [member]
    split
    · next h => subst h; rfl
    · simp only [List.length_append, List.length_singleton, length r]; omega

/-- It makes a block, takes it in, and commits. -/
def run (i : Nat) : State committee Nat where
  made b := b ≤ i / 3 + min 1 (i % 3)
  members _ := if i % 3 = 2 then { member (i / 3) with dag := upTo (i / 3 + 1) } else member (i / 3)

theorem one (v : Fin committee.n) : v = 0 := by
  have h : v.val < 1 := v.isLt
  exact Fin.ext (show v.val = 0 by omega)

theorem quorum {D : List Nat} {q : Nat → Bool} (x : Nat) (hx : x ∈ D) (hq : q x = true) :
    committee.quorum ≤ tally blocks D q :=
  tally_honest (faulty := fun _ => false) (by decide) fun v _ => ⟨x, hx, (one v).symm, hq⟩

theorem leads' {b : Nat} (h : 1 ≤ b) : leads blocks b = true := by
  simp [leads, blocks, committee, h, List.range, List.range.loop]

/-- What it holds shows that the block before its last has a vote. -/
theorem shown {r : Nat} (_ : 1 ≤ r) :
    shows blocks (upTo (r + 1)) ⟨r, 0⟩ (.commit r) = true := by
  simp only [shows, Bool.and_eq_true, decide_eq_true_eq, List.contains_iff_mem]
  refine ⟨⟨mem_upTo.mpr (by omega), by simp [inSlot, blocks, committee]⟩,
    quorum (r + 1) (mem_upTo.mpr (by omega)) (by simp [votes, blocks])⟩

theorem takes (r : Nat) : acceptable blocks (upTo r) (r - 1) (r + 1) = true := by
  have refs : blocks.refs (r + 1) = [r] := by simp [blocks]
  simp only [acceptable, wellFormed, Bool.and_eq_true, Bool.or_eq_true, refs,
    leads' (show 1 ≤ r + 1 by omega)]
  refine ⟨⟨⟨⟨⟨⟨⟨⟨⟨⟨⟨?_, ?_⟩, ?_⟩, ?_⟩, ?_⟩, ?_⟩, .inr ?_⟩, ?_⟩, ?_⟩, ?_⟩, .inr ?_⟩, ?_⟩
  · simp [blocks]
  · simp [blocks]
  · simp
  · simp [blocks]
  · simp [blocks]
  · exact .inl trivial
  · exact decide_eq_true (quorum r (by simp) (by simp [blocks]))
  · by_cases h : 3 ≤ r + 1
    · exact .inl (by simpa [blocks] using h)
    · exact .inr (by simp [blocks, h])
  · exact decide_eq_true (show r - 1 < r + 1 + 2 * 64 by omega)
  · simp [mem_upTo]
  · exact decide_eq_true (quorum r (mem_upTo.mpr (Nat.le_refl _)) (by simp [blocks]))
  · by_cases h : 3 ≤ r + 1
    · right
      obtain ⟨r, rfl⟩ : ∃ k, r = k + 1 := ⟨r - 1, by omega⟩
      have := shown (show 1 ≤ r by omega)
      simpa [committee, blocks, h, List.range, List.range.loop] using this
    · exact .inl (.inl (decide_eq_true (show r + 1 < 3 by omega)))

theorem commits {r : Nat} (h : 1 ≤ r) :
    decided blocks (upTo (r + 1)) (r - 1) 0 = .commit r := by
  have s : slotAt committee (r - 1) = ⟨r, 0⟩ := by
    simp only [slotAt, committee, Nat.div_one, Nat.mod_one, Slot.mk.injEq, and_true]; omega
  have voted := shown h
  simp only [shows, Bool.and_eq_true, decide_eq_true_eq] at voted
  have only : ∀ t, inSlot blocks ⟨r, 0⟩ t = true → t = r := by
    intro t ht
    simp only [inSlot, blocks, committee, Bool.and_eq_true, beq_iff_eq] at ht
    exact ht.1
  unfold decided decideAt
  simp only [s]
  split
  · next t ht =>
    have := List.find?_some ht
    simp only [Bool.and_eq_true] at this
    rw [only t this.1]
  · next no =>
    have := List.find?_eq_none.mp no r (mem_upTo.mpr (by omega))
    exact absurd (by
      simp only [Bool.and_eq_true, decide_eq_true_eq]
      exact ⟨voted.1.2, voted.2⟩) this

theorem starts : Start blocks (fun _ => 0) (run 0) where
  author v := (one v).symm
  round _ := rfl
  refs _ := rfl
  made b := by
    simp only [run]
    exact ⟨fun h => ⟨0, by omega⟩, fun ⟨_, h⟩ => by omega⟩
  members _ := rfl

theorem set_run (S : State committee Nat) (m : Member Nat) :
    S.set 0 m = { made := S.made, members := fun _ => m } := by
  simp only [State.set]
  congr 1
  funext w
  simp [one w]

theorem steps (i : Nat) : run (i + 1) = run i ∨ Step blocks (fun _ => false) (run i) (run (i + 1)) := by
  obtain ⟨r, k, hk, rfl⟩ : ∃ r k, k < 3 ∧ i = 3 * r + k := ⟨i / 3, i % 3, by omega, by omega⟩
  have hr : (3 * r + k) / 3 = r := by omega
  have hm : (3 * r + k) % 3 = k := by omega
  match k, hk with
  | 0, _ =>
    have e : run (3 * r + 0 + 1) =
        { run (3 * r + 0) with made := fun c => c = r + 1 ∨ (run (3 * r + 0)).made c } := by
      simp only [run, State.mk.injEq]
      refine ⟨?_, ?_⟩
      · funext c; apply propext; omega
      · funext _
        rw [ite_eq_right (by omega), ite_eq_right (by omega), show (3 * r + 0 + 1) / 3 = r by omega,
          hr]
    rw [e]
    refine .inr (.make (r + 1) fun _ => ⟨fun c hc _ => ?_, r, by simp [blocks], rfl,
      fun c hc _ => ?_⟩) <;>
    · simp only [run] at hc
      simp only [blocks]
      omega
  | 1, _ =>
    have e : run (3 * r + 1 + 1) =
        (run (3 * r + 1)).set 0 { member r with dag := (r + 1) :: (member r).dag } := by
      rw [set_run]
      simp only [run, State.mk.injEq]
      refine ⟨?_, ?_⟩
      · funext c; apply propext; omega
      · funext _
        rw [ite_eq_left (by omega), show (3 * r + 1 + 1) / 3 = r by omega, dag]; rfl
    rw [e]
    have m : (run (3 * r + 1)).members 0 = member r := by
      simp only [run]; rw [ite_eq_right (by omega), hr]
    have := Does.take (C := blocks) (there := (run (3 * r + 1)).made) (m := member r) (r + 1)
      (by simp only [run]; omega) (by rw [dag, last]; exact takes r)
    exact .inr (.act 0 _ (by rw [m]; exact this))
  | 2, _ =>
    have m : (run (3 * r + 2)).members 0 = { member r with dag := upTo (r + 1) } := by
      simp only [run]; rw [ite_eq_left (by omega), hr]
    have made : (run (3 * r + 2 + 1)).made = (run (3 * r + 2)).made := by
      simp only [run]; funext c; apply propext; omega
    have next : (run (3 * r + 2 + 1)).members = fun _ => member (r + 1) := by
      funext _; simp only [run]
      rw [ite_eq_right (by omega), show (3 * r + 2 + 1) / 3 = r + 1 by omega]
    by_cases h : r = 0
    · subst h
      have e : run (3 * 0 + 2 + 1) = run (3 * 0 + 2) := by
        have : (run (3 * 0 + 2)).members = fun _ => member 1 := rfl
        rw [show run (3 * 0 + 2 + 1) = ⟨(run (3 * 0 + 2 + 1)).made, (run (3 * 0 + 2 + 1)).members⟩
          from rfl, made, next, ← this]
      exact .inl e
    · have e : run (3 * r + 2 + 1) = (run (3 * r + 2)).set 0 (member (r + 1)) := by
        rw [set_run, ← made, ← next]
      rw [e]
      have := Does.commit (C := blocks) (there := (run (3 * r + 2)).made)
        (m := { member r with dag := upTo (r + 1) }) 0 r (by
          simp only [length]; exact commits (by omega))
      refine .inr (.act 0 _ ?_)
      rw [m]
      simpa only [member, h, ite_false, show blocks.round r = r from rfl] using this

theorem moves (i : Nat) : Moves blocks (fun _ => false) run i (run (i + 1)) := by
  rcases steps i with h | h
  · rw [h]; exact .rest
  · exact .step h

theorem holds {i b : Nat} (h : 3 * b ≤ i) (v : Fin committee.n) : b ∈ ((run i).members v).dag := by
  simp only [run]
  split
  · exact mem_upTo.mpr (by omega)
  · rw [dag]; exact mem_upTo.mpr (by omega)

theorem last_run (i : Nat) (v : Fin committee.n) : ((run i).members v).last = i / 3 - 1 := by
  simp only [run]; split <;> simp only [last]

theorem length_run (i : Nat) (v : Fin committee.n) :
    ((run i).members v).decided.length = i / 3 - 1 := by
  simp only [run]; split <;> simp only [length]

/-- Nothing takes longer than the next block. -/
def bounds : Bounds where
  calm := 0
  delivery := 3
  work := 0
  wait := 7
  long := by decide

theorem diligent : Diligent blocks run id bounds 0 where
  builds i b new _ := by
    have e : i % 3 = 0 ∧ b = i / 3 + 1 := by
      obtain ⟨no, yes⟩ := new
      simp only [run] at no yes
      omega
    obtain ⟨hi, rfl⟩ := e
    have d : ((run i).members 0).dag = upTo (i / 3) := by
      simp only [run]; rw [ite_eq_right (by omega), dag]
    rw [d]
    have refs : blocks.refs (i / 3 + 1) = [i / 3] := by simp [blocks]
    refine ⟨?_, ?_, ?_, ?_, ?_⟩
    · intro q hq
      rw [refs, List.mem_singleton] at hq
      exact hq ▸ mem_upTo.mpr (Nat.le_refl _)
    · exact ⟨i / 3, rfl, quorum (i / 3) (mem_upTo.mpr (Nat.le_refl _)) (by simp [blocks])⟩
    · intro t _ _ hr
      simp only [blocks] at hr
      exact ⟨i / 3, by simp [refs], rfl, by simp only [blocks]; omega⟩
    · intro _ q _ hr
      simp only [blocks] at hr
      exact ⟨i / 3, by simp [refs], rfl, by simp only [blocks]; omega⟩
    · intro s hr h1 _ t ht
      simp only [shows, Bool.and_eq_true] at ht
      have := (inSlot_iff.mp ht.1.2).1
      simp only [blocks] at hr this ⊢
      rw [ite_eq_left (by omega)]
      congr 2
      omega
  goes_on i r _ := ⟨i + 3 * (r + 1), r + 1, by omega, by simp only [run]; omega, rfl, by
    simp only [blocks]; omega⟩
  decides i _ _ := ⟨i + 6, by rw [length_run, length_run]; omega⟩
  waits i still := by
    have := still (i + 6) (by omega)
    rw [last_run, last_run] at this
    omega
  follows i still := by
    have := still (i + 6) (by omega)
    rw [last_run, last_run] at this
    omega

/-- It is a run that `commits_never_end` is about. -/
theorem lively : Lively blocks (fun _ => false) run id bounds where
  unfolds :=
    { few := by decide
      start := ⟨_, starts⟩
      moves
      ticks := fun _ => .inr rfl
      passes := fun t => ⟨t, Nat.le_refl _⟩ }
  delivers i b out j soon v _ := by
    simp only [bounds, id] at soon
    refine .inl (holds ?_ v)
    rcases out with ⟨h, _⟩ | ⟨w, _, h⟩
    · simp only [run] at h; omega
    · simp only [run] at h
      split at h
      · have := mem_upTo.mp h; omega
      · rw [dag] at h
        have := mem_upTo.mp h; omega
  diligent v _ := one v ▸ diligent
  leaders r := ⟨r, Nat.le_refl _, fun _ _ => rfl⟩
  fast := by decide

end Dag.Alone
