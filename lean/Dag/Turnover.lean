import Dag.Alone
import Dag.Handover

/-!
# A shard that keeps all that its changes ask

`changes_complete` would say nothing if no shard kept to `Onward.lean`. Here is
one, the least there can be: the member of `Alone.lean`, which ends the epoch
with the first leader block it commits, and goes on to the next, for ever. -/

namespace Dag.Alone

/-- The state in which the epoch ends: block 1 is committed. -/
def finish : State committee Nat := run 6

/-- The shard with that one node. Block 1 ends each epoch. -/
def shard : Shard Unit Nat where
  committee _ := committee
  content _ := blocks
  seat _ _ := ()
  first _ _ := 0
  first_author _ v := (one v).symm
  first_round _ _ := rfl
  first_refs _ _ := rfl
  ended _ L := (L.getLast?.map (· 1)).getD false
  loose _ _ := false
  carried _ _ := false
  few_first := by decide
  few _ _ _ := by decide

/-- Block 1 has every order that the change takes. -/
def renewal : Renewal committee Nat Unit Unit where
  carries x _ := x = 1
  named L _ := if taken L 1 then some () else none
  wish _ := ()
  ended L := (L.getLast?.map (· 1)).getD false
  noted t c := by subst c; simp [t]
  first h n := by
    split at n
    · next t => simp [Renewal.taken_mono h t]
    · cases n
  ends hx c := by subst c; simp [hx]

/-- The `q`th epoch. -/
def epoch (q : Nat) : Epoch Nat := List.replicate q (finish.members 0).subdags

theorem epoch_inj {q q' : Nat} (h : epoch q = epoch q') : q = q' := by
  simpa [epoch] using congrArg List.length h

/-- The shard with its node in the `q`th epoch, which is in state `S`, once the
node signed how the first `s` ended. -/
def during (q : Nat) (S : State committee Nat) (checked : Prop) (s : Nat) : Course Unit Nat where
  made e b := b = 0 ∨ ∃ q', e = epoch q' ∧ (q' < q ∧ finish.made b ∨ q' = q ∧ S.made b)
  nodes _ := { epoch := epoch q, member := S.members 0, checked }
  said e _ l := ∃ q', q' < s ∧ e = epoch q' ∧ l = (finish.members 0).toLedger
  plundered _ := False

/-- It checks that it may go on, comes to the end in six moments, signs that,
and enters the next epoch. -/
def course (i : Nat) : Course Unit Nat :=
  if i % 9 = 0 then during (i / 9) (run 0) False (i / 9)
  else during (i / 9) (run (min (i % 9 - 1) 6)) True (if i % 9 = 8 then i / 9 + 1 else i / 9)

theorem set_during (q : Nat) (S : State committee Nat) (c : Prop) (s : Nat) (w : Follower Nat) :
    (during q S c s).set () w = { during q S c s with nodes := fun _ => w } := by
  simp only [Course.set]
  congr 1

theorem made_during {q : Nat} {S : State committee Nat} {c : Prop} {s : Nat} (zero : S.made 0)
    (b : Nat) : (during q S c s).made (epoch q) b ↔ S.made b := by
  simp only [during]
  constructor
  · rintro (rfl | ⟨q', e, ⟨lt, _⟩ | ⟨_, h⟩⟩)
    · exact zero
    · have := epoch_inj e; omega
    · exact h
  · exact fun h => .inr ⟨q, rfl, .inr ⟨rfl, h⟩⟩

/-- What the member does in an epoch, the shard does. -/
theorem lift {q s : Nat} {S T : State committee Nat} (zero : S.made 0)
    (lasts : shard.ended (epoch q) (S.members 0).subdags = false)
    (h : Step blocks (fun _ => false) S T) :
    shard.Step (during q S True s) (during q T True s) := by
  have made : (during q S True s).made (epoch q) = S.made :=
    funext fun b => propext (made_during zero b)
  cases h with
  | make b honest =>
    have : during q { S with made := fun c => c = b ∨ S.made c } True s =
        { during q S True s with
          made := fun e' b' => (e' = epoch q ∧ b' = b) ∨ (during q S True s).made e' b' } := by
      simp only [during, Course.mk.injEq, and_true]
      funext e c
      apply propext
      constructor
      · rintro (h | ⟨q', e, h | ⟨rfl, rfl | h⟩⟩)
        · exact .inr (.inl h)
        · exact .inr (.inr ⟨q', e, .inl h⟩)
        · exact .inl ⟨e, rfl⟩
        · exact .inr (.inr ⟨_, e, .inr ⟨rfl, h⟩⟩)
      · rintro (⟨e, rfl⟩ | h | ⟨q', e, h | ⟨rfl, h⟩⟩)
        · exact .inr ⟨q, e, .inr ⟨rfl, .inl rfl⟩⟩
        · exact .inl h
        · exact .inr ⟨q', e, .inl h⟩
        · exact .inr ⟨_, e, .inr ⟨rfl, .inr h⟩⟩
    rw [this]
    exact .make (epoch q) b fun l => ⟨rfl, lasts, by rw [made]; exact honest l⟩
  | act v m does =>
    obtain rfl := one v
    have : during q (S.set 0 m) True s = (during q S True s).set ()
        { (during q S True s).nodes () with member := m } := by
      rw [set_during]
      simp [during, State.set]
    rw [this]
    refine .act () m lasts ?_
    have there : ∀ b, S.made b → shard.There (during q S True s) ((during q S True s).nodes ()) b :=
      fun b h => ⟨trivial, .inl ((made_during zero b).mpr h)⟩
    cases does with
    | take b had ok => exact .take b (there b had) ok
    | drop kept old => exact .drop kept old
    | skip k next => exact .skip k next
    | commit k b next => exact .commit k b next

theorem lasts (q : Nat) {k : Nat} (h : k < 6) :
    shard.ended (epoch q) ((run k).members 0).subdags = false := by
  match k, h with
  | 0, _ | 1, _ | 2, _ | 3, _ | 4, _ | 5, _ => rfl

theorem ends (q : Nat) : shard.ended (epoch q) (finish.members 0).subdags = true :=
  (by decide : renewal.ended (finish.members 0).subdags = true)

theorem quorate {p : Fin committee.n → Prop} (h : ∀ v, p v) :
    ∃ Q : Fin committee.n → Bool, committee.quorum ≤ count Q ∧ ∀ v, Q v = true → p v :=
  ⟨fun _ => true, by decide, fun v _ => h v⟩

theorem at_end (q : Nat) : course (9 * q + 8) = during q finish True (q + 1) := by
  simp only [course, show (9 * q + 8) % 9 = 8 by omega, show (9 * q + 8) / 9 = q by omega]
  rfl

theorem goes : shard.Goes course id where
  start := by
    have : course 0 = during 0 (run 0) False 0 := rfl
    rw [this]
    simp only [during, Shard.start, Course.mk.injEq]
    refine ⟨?_, rfl, ?_, trivial⟩
    · funext e b
      apply propext
      constructor
      · rintro (rfl | ⟨q', _, ⟨h, _⟩ | ⟨_, h⟩⟩)
        · exact ⟨(0 : Fin committee.n), rfl⟩
        · omega
        · exact ⟨(0 : Fin committee.n), by simp only [run] at h; show b = 0; omega⟩
      · exact fun ⟨_, h⟩ => .inl h
    · funext e n l
      simp
  moves i := by
    obtain ⟨q, p, hp, rfl⟩ : ∃ q p, p < 9 ∧ i = 9 * q + p := ⟨i / 9, i % 9, by omega, by omega⟩
    have hq : (9 * q + p) / 9 = q := by omega
    have hr : (9 * q + p) % 9 = p := by omega
    by_cases last : p = 8
    · subst last
      have now := at_end q
      have next : course (9 * q + 8 + 1) = during (q + 1) (run 0) False (q + 1) := by
        simp only [course, show (9 * q + 8 + 1) % 9 = 0 by omega,
          show (9 * q + 8 + 1) / 9 = q + 1 by omega, ite_true]
      rw [now, next]
      right
      have : during (q + 1) (run 0) False (q + 1) = (during q finish True (q + 1)).set ()
          (shard.newborn (epoch q ++ [(finish.members 0).subdags])) := by
        rw [set_during]
        simp only [during, Course.mk.injEq, and_true]
        refine ⟨?_, ?_⟩
        · funext e b
          apply propext
          constructor
          · rintro (h | ⟨q', e, ⟨lt, h⟩ | ⟨rfl, h⟩⟩)
            · exact .inl h
            · refine .inr ⟨q', e, ?_⟩
              by_cases eq : q' = q
              · exact .inr ⟨eq, h⟩
              · exact .inl ⟨by omega, h⟩
            · exact .inl (by simp only [run] at h; omega)
          · rintro (h | ⟨q', e, ⟨lt, h⟩ | ⟨rfl, h⟩⟩)
            · exact .inl h
            · exact .inr ⟨q', e, .inl ⟨by omega, h⟩⟩
            · exact .inr ⟨_, e, .inl ⟨by omega, h⟩⟩
        · funext _
          simp only [Shard.newborn, epoch, List.replicate_succ']
          rfl
      rw [this]
      exact .enter () (finish.members 0).toLedger
        (quorate fun _ => .inr ⟨q, by omega, rfl, rfl⟩) (ends q)
    have next : course (9 * q + p + 1) =
        during q (run (min p 6)) True (if p = 7 then q + 1 else q) := by
      simp only [course, show (9 * q + p + 1) % 9 = p + 1 by omega,
        show (9 * q + p + 1) / 9 = q by omega, Nat.succ_ne_zero, ite_false, Nat.add_sub_cancel,
        show (p + 1 = 8) = (p = 7) by simp]
    rw [next]
    by_cases first : p = 0
    · subst first
      right
      have now : course (9 * q + 0) = during q (run 0) False q := by
        simp only [course, hq, hr, ite_true]
      have : during q (run 0) True q = (during q (run 0) False q).set ()
          { (during q (run 0) False q).nodes () with checked := True } := by
        rw [set_during]; rfl
      rw [now]
      show shard.Step _ (during q (run 0) True q)
      rw [this]
      exact .check () (quorate fun _ => .inr rfl)
    have now : course (9 * q + p) = during q (run (min (p - 1) 6)) True q := by
      simp only [course, hq, hr, first, last, ite_false]
    rw [now]
    by_cases sign : p = 7
    · subst sign
      right
      have : during q finish True (q + 1) = { during q finish True q with
          said := fun e m l => (e = epoch q ∧ m = () ∧ l = (finish.members 0).toLedger) ∨
            (during q finish True q).said e m l } := by
        simp only [during, Course.mk.injEq, and_true]
        refine ⟨trivial, trivial, ?_⟩
        funext e m l
        apply propext
        constructor
        · rintro ⟨q', lt, e, h⟩
          by_cases eq : q' = q
          · exact .inl ⟨eq ▸ e, trivial, h⟩
          · exact .inr ⟨q', by omega, e, h⟩
        · rintro (⟨e, _, h⟩ | ⟨q', lt, e, h⟩)
          · exact ⟨q, by omega, e, h⟩
          · exact ⟨q', by omega, e, h⟩
      show shard.Step (during q finish True q) (during q finish True (q + 1))
      rw [this]
      exact .speak ()
    · obtain ⟨k, rfl⟩ : ∃ k, p = k + 1 := ⟨p - 1, by omega⟩
      rw [show min (k + 1 - 1) 6 = k by omega, show min (k + 1) 6 = k + 1 by omega]
      simp only [sign, ite_false]
      rcases steps k with h | h
      · exact .inl (by rw [h])
      · exact .inr (lift (by simp only [run]; omega) (lasts q (by omega)) h)
  ticks _ := .inr rfl
  passes t := ⟨t, Nat.le_refl _⟩
  apart _ v w _ := (one v).trans (one w).symm

theorem epoch_at (i : Nat) (n : Unit) : ((course i).nodes n).epoch = epoch (i / 9) := by
  simp only [course]; split <;> rfl

theorem says (i : Nat) (n : Unit)
    (over : renewal.ended ((course i).nodes n).member.subdags = true) :
    (course (9 * (i / 9) + 8)).said ((course i).nodes n).epoch n
      ((course i).nodes n).member.toLedger := by
  obtain ⟨k, hk, e⟩ : ∃ k, k ≤ 6 ∧ ((course i).nodes n).member = (run k).members 0 := by
    simp only [course]
    split
    · exact ⟨0, by omega, rfl⟩
    · exact ⟨_, Nat.min_le_right _ 6, rfl⟩
  by_cases six : k = 6
  · subst six
    rw [at_end, epoch_at, e]
    exact ⟨i / 9, Nat.lt_succ_self _, rfl, rfl⟩
  · have := lasts 0 (show k < 6 by omega)
    rw [e] at over
    exact absurd over (Bool.eq_false_iff.mp this)

/-- It is a run that `changes_complete` is about, in each epoch that the node
comes to. -/
theorem attends (e : Epoch Nat) (came : ∀ n, True → ∃ i, Shard.Reached course e i n) :
    shard.Attends course id (fun _ => True) e renewal := by
  have past : ∀ n, True → ∃ j, Shard.Past course e j n := by
    intro n _
    obtain ⟨i, r⟩ := came n trivial
    have on := goes.onward (show i ≤ i + 9 by omega) n
    refine ⟨i + 9, r.trans on, fun eq => ?_⟩
    have := r.length_le
    rw [eq, epoch_at, epoch_at] at this
    simp only [epoch, List.length_replicate] at this
    omega
  exact
    { ends := rfl
      changes := fun stay => absurd (past () trivial) fun ⟨j, p⟩ => stay j (0 : Fin committee.n) rfl p
      says := fun i _ _ here over => ⟨9 * (i / 9) + 8, by
        have := says i () over
        rwa [show ((course i).nodes ()).epoch = e from here] at this⟩
      learns := fun _ _ _ _ => past
      shows := fun _ _ _ _ => past }

end Dag.Alone
