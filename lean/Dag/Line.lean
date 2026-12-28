import Dag.Epochs
import Dag.Held

/-! # What holds in every state of a shard -/

namespace Dag
variable {K : Committee} {B : Type} [DecidableEq B] {C : Content K B}

omit [DecidableEq B] in
theorem lastOf_append (L M : List (Decision B)) (r : Nat) :
    lastOf C r (L ++ M) = lastOf C (lastOf C r L) M := by simp [lastOf]

omit [DecidableEq B] in
/-- What more is decided commits no earlier block. -/
theorem lastOf_le {r : Nat} (M : List (Decision B)) :
    (∀ b, Decision.commit b ∈ M → r ≤ C.round b) → r ≤ lastOf C r M := by
  suffices h : ∀ r' : Nat, r ≤ r' → (∀ b, Decision.commit b ∈ M → r ≤ C.round b) →
      r ≤ lastOf C r' M from h r (Nat.le_refl _)
  induction M with
  | nil => intro r' h _; exact h
  | cons d M ih =>
    intro r' h hb
    have rest := fun b hm => hb b (List.mem_cons_of_mem _ hm)
    cases d with
    | commit b => exact ih _ (hb b List.mem_cons_self) rest
    | skip => exact ih _ h rest
    | undecided => exact ih _ h rest

/-- One that decided no more than another committed nothing later. -/
theorem Held.last_le {made : B → Prop} {m m' : Member B} (H : Held C made m)
    (H' : Held C made m') (h : m.decided <+: m'.decided) : m.last ≤ m'.last := by
  obtain ⟨M, hM⟩ := h
  rw [H'.latest, ← hM, lastOf_append, ← H.latest]
  refine lastOf_le M fun b hb => ?_
  obtain ⟨j, hj, e⟩ := List.getElem_of_mem hb
  have at' : m'.decided[m.decided.length + j]? = some (.commit b) := by
    rw [← hM, List.getElem?_append_right (by omega)]
    simp [e, hj]
  obtain ⟨_, D, k, V, next⟩ := H'.backed _ _ at'
  have hr := (inSlot_iff.mp (decided_placed V (Nat.le_refl _) next).2).1
  rw [hr]
  exact Nat.le_trans H.ahead (slotAt_mono K (by omega))

/-- Two that decided the same hold one ledger. -/
theorem Held.same {made : B → Prop} {m m' : Member B} (H : Held C made m) (H' : Held C made m')
    (h : m.decided = m'.decided) : m.toLedger = m'.toLedger := by
  have s := H.subdags
  have l := H.latest
  rw [h, ← H'.subdags] at s
  rw [h, ← H'.latest] at l
  cases m; cases m'
  simp_all [Ledger.ext_iff]

/-- One that is behind takes over what another decided, and keeps its
blocks. -/
theorem Held.leap {made : B → Prop} {m m' : Member B} (H : Held C made m) (H' : Held C made m')
    (h : m.last ≤ m'.last) : Held C made { m with toLedger := m'.toLedger } where
  known := H.known
  sound := H.sound
  closed b hb q hq hn := H.closed b hb q hq (by
    simp only [needs, keeps, Bool.and_eq_true, Bool.or_eq_true, decide_eq_true_eq] at hn ⊢
    exact ⟨by omega, hn.2.imp id (by omega)⟩)
  claims b hb s c hm := H.claims b hb s c (by
    simp only [keeps, decide_eq_true_eq] at hm ⊢
    omega)
  ahead := H'.ahead
  backed := H'.backed
  subdags := H'.subdags
  latest := H'.latest

/-! ## Where a ledger ends -/

omit [DecidableEq B] in
theorem Held.prefix [DecidableEq B] {made made' : B → Prop} {m m' : Member B} (h : Held C made m)
    (h' : Held C made' m') (p : m.decided <+: m'.decided) : m.subdags <+: m'.subdags := by
  rw [h.subdags, h'.subdags]
  exact subdagsOf_prefix p

/-- Nothing before the last of the decisions `L` ended an epoch that ends as
`ended` says. -/
def Fresh (C : Content K B) (ended : List (B → Bool) → Bool) (L : List (Decision B)) : Prop :=
  ∀ P, P <+: L → P ≠ L → ended (subdagsOf C (fun _ => false) P) = false

variable {ended : List (B → Bool) → Bool}

/-- One that is at an end is past none, so no other in the epoch decided
more. -/
theorem Fresh.end_last {made : B → Prop} (W : World C faulty made) {m m' : Member B}
    (h : Held C made m) (h' : Held C made m') (over : ended m.subdags = true)
    (fresh : Fresh C ended m'.decided) : m'.decided <+: m.decided := by
  rcases h.alike W h' with p | p
  · by_cases eq : m.decided = m'.decided
    · exact eq ▸ List.prefix_refl _
    · have := fresh _ p eq
      rw [← h.subdags, over] at this
      cases this
  · exact p

theorem Fresh.skip {made : B → Prop} {m : Member B} (h : Held C made m)
    (f : Fresh C ended m.decided) (lasts : ended m.subdags = false) (d : Decision B) :
    Fresh C ended (m.decided ++ [d]) := by
  intro P hP ne
  rcases List.prefix_concat_iff.mp hP with h' | h'
  · exact absurd h' ne
  · by_cases eq : P = m.decided
    · rw [eq, ← h.subdags]; exact lasts
    · exact f P h' eq

theorem Fresh.does {made there : B → Prop} {m m' : Member B} (h : Held C made m)
    (f : Fresh C ended m.decided) (lasts : ended m.subdags = false) (does : Does C there m m') :
    Fresh C ended m'.decided := by
  cases does with
  | take | drop => exact f
  | skip k next => exact f.skip h lasts _
  | commit k b next => exact f.skip h lasts _

namespace Shard
variable {Node : Type} {H : Shard Node B} {S T : Course Node B}

/-- `l` is what someone came to in `e` by the rules. -/
def Came (H : Shard Node B) (made : Epoch B → B → Prop) (e : Epoch B) (l : Ledger B) : Prop :=
  ∃ m : Member B, Held (H.content e) (made e) m ∧ Fresh (H.content e) (H.ended e) m.decided ∧ m.toLedger = l

/-- At most `f` of `e` are loose. -/
def Few (H : Shard Node B) (e : Epoch B) : Prop := count (H.loose e) ≤ (H.committee e).f

/-- `e` begins after ends that someone came to by the rules. -/
def Way (H : Shard Node B) (made : Epoch B → B → Prop) (e : Epoch B) : Prop :=
  ∀ d L, d ++ [L] <+: e → H.ended d L = true ∧ ∃ l, Came H made d l ∧ l.subdags = L

theorem Came.mono {made made' : Epoch B → B → Prop} (h : ∀ e b, made e b → made' e b)
    {e : Epoch B} {l : Ledger B} (t : Came H made e l) : Came H made' e l :=
  let ⟨m, a, b, c⟩ := t
  ⟨m, a.mono (h e), b, c⟩

theorem Way.mono {made made' : Epoch B → B → Prop} (h : ∀ e b, made e b → made' e b)
    {e : Epoch B} (w : Way H made e) : Way H made' e := fun d L hd =>
  let ⟨a, l, t, b⟩ := w d L hd
  ⟨a, l, t.mono h, b⟩

theorem snoc_cases {α : Type} (l : List α) : l = [] ∨ ∃ d a, l = d ++ [a] := by
  rcases List.eq_nil_or_concat l with h | ⟨d, a, h⟩
  · exact .inl h
  · exact .inr ⟨d, a, by simpa using h⟩

theorem Way.few {made : Epoch B → B → Prop} {e : Epoch B} (w : Way H made e) : Few H e := by
  rcases snoc_cases e with rfl | ⟨d, L, rfl⟩
  · exact H.few_first
  · exact H.few d L (w d L (List.prefix_refl _)).1

theorem Way.before {made : Epoch B → B → Prop} {d e : Epoch B} (w : Way H made e)
    (h : d <+: e) : Way H made d := fun c L hc => w c L (hc.trans h)

/-- What holds of a state. -/
structure Sane (H : Shard Node B) (S : Course Node B) : Prop where
  world : ∀ e, Few H e → World (H.content e) (H.loose e) (S.made e)
  firsts : ∀ e v, S.made e (H.first e v)
  way : ∀ n, Way H S.made (S.nodes n).epoch
  held : ∀ n, Held (H.content (S.nodes n).epoch) (S.made (S.nodes n).epoch) (S.nodes n).member
  fresh : ∀ n, Fresh (H.content (S.nodes n).epoch) (H.ended (S.nodes n).epoch) (S.nodes n).member.decided
  said : ∀ e n l, S.said e n l → Came H S.made e l
  plundered : ∀ e, S.plundered e → (∃ Q : Fin (H.committee e).n → Bool,
    (∀ v, Q v = true → H.Gone S e v) ∧ (H.committee e).f < count Q) ∧
      ∀ n, (S.nodes n).epoch = e → ¬ (S.nodes n).checked

/-! ## Two that came by the rules -/

theorem same_end {made : Epoch B → B → Prop} {e : Epoch B}
    (W : World (H.content e) (H.loose e) (made e)) {l l' : Ledger B}
    (t : Came H made e l) (t' : Came H made e l')
    (over : H.ended e l.subdags = true) (over' : H.ended e l'.subdags = true) :
    l.subdags = l'.subdags := by
  obtain ⟨m, h, f, rfl⟩ := t
  obtain ⟨m', h', f', rfl⟩ := t'
  have p := Fresh.end_last W h h' over f'
  have p' := Fresh.end_last W h' h over' f
  exact (h.prefix h' p').eq_of_length_le (h'.prefix h p).length_le

/-- Of the ways of two nodes, one goes on from the other. -/
theorem one_line (G : Sane H S) : ∀ {d e : Epoch B}, Way H S.made d → Way H S.made e →
    d <+: e ∨ e <+: d := by
  suffices h : ∀ (k : Nat) (d e : Epoch B), d.length = k → Way H S.made d → Way H S.made e →
      d <+: e ∨ e <+: d from fun {d e} => h _ d e rfl
  intro k
  induction k with
  | zero => intro d e hk _ _; exact .inl (by simp [List.length_eq_zero_iff.mp hk])
  | succ k ih =>
    intro d e hk wd we
    rcases snoc_cases d with rfl | ⟨c, L, rfl⟩
    · simp at hk
    have hc : c.length = k := by simpa using hk
    have wc := wd.before (List.prefix_append c [L])
    rcases ih c e hc wc we with h | h
    · obtain ⟨M, rfl⟩ := h
      cases M with
      | nil => exact .inr (by simp)
      | cons L' M =>
        obtain ⟨o, l, t, rfl⟩ := wd c L (List.prefix_refl _)
        obtain ⟨o', l', t', rfl⟩ := we c L' ⟨M, by simp⟩
        rw [same_end (G.world c wc.few) t t' o o']
        exact .inl ⟨M, by simp⟩
    · exact .inr (h.trans (List.prefix_append _ _))

/-- What a node says was committed in an epoch it went on from, or is in, up
to where another is. -/
theorem prefix_of_way (G : Sane H S) {n m : Node} (h : (S.nodes n).epoch <+: (S.nodes m).epoch) :
    (S.nodes n).ledger <+: (S.nodes m).ledger ∨ (S.nodes m).ledger <+: (S.nodes n).ledger := by
  obtain ⟨M, hM⟩ := h
  cases M with
  | nil =>
    have e : (S.nodes m).epoch = (S.nodes n).epoch := by simpa using hM.symm
    have hm := G.held m
    simp only [Follower.ledger, e]
    rw [e] at hm
    have hn := G.held n
    rcases hn.alike (G.world _ (G.way n).few) hm with p | p
    · exact .inl ((List.prefix_append_right_inj _).mpr (hn.prefix hm p))
    · exact .inr ((List.prefix_append_right_inj _).mpr (hm.prefix hn p))
  | cons L M =>
    obtain ⟨o, l, ⟨m', h', _, rfl⟩, rfl⟩ := G.way m (S.nodes n).epoch L ⟨M, by simp [hM]⟩
    have p := Fresh.end_last (G.world _ (G.way n).few) h' (G.held n) o (G.fresh n)
    refine .inl ?_
    simp only [Follower.ledger, ← hM, List.flatten_append, List.flatten_cons, List.append_assoc]
    exact (List.prefix_append_right_inj _).mpr
      (((G.held n).prefix h' p).trans (List.prefix_append _ _))

theorem Sane.alike (G : Sane H S) (n m : Node) :
    (S.nodes n).ledger <+: (S.nodes m).ledger ∨ (S.nodes m).ledger <+: (S.nodes n).ledger := by
  rcases one_line G (G.way n) (G.way m) with h | h
  · exact prefix_of_way G h
  · exact (prefix_of_way G h).symm

/-! ## What a quorum signs -/

/-- Never can a quorum be signed for without one of its own that holds its
key still. -/
theorem Sane.signs (G : Sane H S) {e : Epoch B} (few : Few H e)
    {Q : Fin (H.committee e).n → Bool} (enough : (H.committee e).quorum ≤ count Q) :
    ∃ v, Q v = true ∧ ¬ H.Forged S e v := by
  apply Classical.byContradiction
  intro no
  have all : ∀ v, Q v = true → H.Forged S e v := fun v hv =>
    Classical.byContradiction fun h => no ⟨v, hv, h⟩
  have third := (H.committee e).third
  simp only [Committee.quorum] at enough
  by_cases p : S.plundered e
  · obtain ⟨⟨R, gone, many⟩, _⟩ := G.plundered e p
    have := count_outside (a := Q) (b := R) (c := fun _ => false) fun v hq hr => by
      rcases all v hq with h | h
      · rw [(gone v hr).1] at h; cases h
      · exact absurd (gone v hr) h.2
    have none : count (fun _ : Fin (H.committee e).n => false) = 0 := by simp [count]
    omega
  · have := count_mono (a := Q) (b := H.loose e) fun v hq =>
      (all v hq).resolve_right fun h => p h.1
    simp only [Few] at few
    omega

/-- What a quorum signs, someone came to by the rules. -/
theorem Sane.vouched (G : Sane H S) {e : Epoch B} (few : Few H e) {l : Ledger B}
    (h : H.Vouched S e l) : Came H S.made e l := by
  obtain ⟨Q, enough, all⟩ := h
  obtain ⟨v, hv, own⟩ := G.signs few enough
  exact G.said _ _ _ ((all v hv).resolve_left own)

/-- Once the keys of an epoch are in the wrong hands, no quorum of it says that
it has not gone on. -/
theorem Sane.stays (G : Sane H S) {e : Epoch B} (h : H.Stays S e) : ¬ S.plundered e := by
  intro p
  obtain ⟨Q, enough, all⟩ := h
  obtain ⟨⟨R, gone, many⟩, _⟩ := G.plundered e p
  have := count_outside (a := Q) (b := R) (c := fun _ => false) fun v hq hr => by
    have g := gone v hr
    rcases all v hq with (h | h) | h
    · rw [g.1] at h; cases h
    · exact absurd g h.2
    · exact absurd h.symm g.2.2.2
  have none : count (fun _ : Fin (H.committee e).n => false) = 0 := by simp [count]
  have third := (H.committee e).third
  simp only [Committee.quorum] at enough
  omega

/-! ## The steps -/

omit [DecidableEq B] in
theorem Gone.mono {S T : Course Node B} {e : Epoch B} {v : Fin (H.committee e).n}
    (on : ∀ n, (S.nodes n).epoch <+: (T.nodes n).epoch) (g : H.Gone S e v) : H.Gone T e v := by
  obtain ⟨a, b, c, d⟩ := g
  refine ⟨a, b, c.trans (on _), fun h => d ?_⟩
  refine c.eq_of_length_le ?_
  have := (on (H.seat e v)).length_le
  rwa [← h] at this

/-- A state that differs from a sane one in what one node keeps. -/
theorem Sane.set [DecidableEq Node] (G : Sane H S) (n : Node) {w : Follower B}
    (on : (S.nodes n).epoch <+: w.epoch)
    (way : Way H S.made w.epoch)
    (held : Held (H.content w.epoch) (S.made w.epoch) w.member)
    (fresh : Fresh (H.content w.epoch) (H.ended w.epoch) w.member.decided)
    (checked : S.plundered w.epoch → ¬ w.checked) : Sane H (S.set n w) where
  world := G.world
  firsts := G.firsts
  way m := by simp only [Course.set]; split <;> first | exact way | exact G.way m
  held m := by
    have either : ∀ x, x = w ∨ x = S.nodes m →
        Held (H.content x.epoch) (S.made x.epoch) x.member := by
      rintro _ (rfl | rfl)
      · exact held
      · exact G.held m
    exact either _ (by simp only [Course.set]; split <;> simp)
  fresh m := by
    have either : ∀ x, x = w ∨ x = S.nodes m →
        Fresh (H.content x.epoch) (H.ended x.epoch) x.member.decided := by
      rintro _ (rfl | rfl)
      · exact fresh
      · exact G.fresh m
    exact either _ (by simp only [Course.set]; split <;> simp)
  said := G.said
  plundered e p := by
    obtain ⟨⟨Q, gone, many⟩, lapsed⟩ := G.plundered e p
    refine ⟨⟨Q, fun v hv => (gone v hv).mono fun m => ?_, many⟩, fun m => ?_⟩
    · simp only [Course.set]; split
      · next h => exact h ▸ on
      · exact List.prefix_refl _
    · simp only [Course.set]; split
      · rintro rfl; exact checked p
      · exact lapsed m

/-- A member takes in no block that a thief signed. -/
theorem Sane.does (G : Sane H S) {n : Node} {m : Member B}
    (does : Does (H.content (S.nodes n).epoch) (H.There S (S.nodes n)) (S.nodes n).member m) :
    Does (H.content (S.nodes n).epoch) (S.made (S.nodes n).epoch) (S.nodes n).member m := by
  cases does with
  | take b had ok =>
    refine .take b (had.2.resolve_right fun p => ?_) ok
    exact (G.plundered _ p.1).2 n rfl had.1
  | drop kept old => exact .drop kept old
  | skip k next => exact .skip k next
  | commit k b next => exact .commit k b next

/-- What a quorum vouches for goes on from what a node that is behind it
decided. -/
theorem Sane.behind (G : Sane H S) {n : Node} {l : Ledger B}
    (vouched : H.Vouched S (S.nodes n).epoch l)
    (behind : (S.nodes n).member.subdags.length < l.subdags.length) :
    (S.nodes n).member.decided <+: l.decided := by
  obtain ⟨m, h, _, rfl⟩ := G.vouched (G.way n).few vouched
  rcases (G.held n).alike (G.world _ (G.way n).few) h with p | p
  · exact p
  · have := (h.prefix (G.held n) p).length_le
    omega

theorem Step.sane [DecidableEq Node] (h : H.Step S T) (G : Sane H S) : Sane H T := by
  cases h with
  | make e b honest =>
    have more : ∀ e' b', S.made e' b' → (e' = e ∧ b' = b) ∨ S.made e' b' := fun _ _ => .inr
    refine ⟨fun e' few => ?_, fun e' v => .inr (G.firsts e' v), fun n => (G.way n).mono more,
      fun n => (G.held n).mono (more _), G.fresh, fun e' n l h => (G.said e' n l h).mono more,
      G.plundered⟩
    by_cases eq : e' = e
    · subst eq
      simpa using (G.world e' few).make fun l => (honest l).2.2
    · simpa [eq] using G.world e' few
  | act n m lasts does =>
    have does' := G.does does
    exact G.set n (List.prefix_refl _) (G.way n) (does'.held (G.held n))
      ((G.fresh n).does (G.held n) lasts does') fun p => (G.plundered _ p).2 n rfl
  | speak n =>
    refine ⟨G.world, G.firsts, G.way, G.held, G.fresh, fun e m l h => ?_, G.plundered⟩
    rcases h with ⟨rfl, rfl, rfl⟩ | h
    · exact ⟨_, G.held m, G.fresh m, rfl⟩
    · exact G.said e m l h
  | leap n l vouched behind =>
    have p := G.behind vouched behind
    obtain ⟨m, h, f, rfl⟩ := G.vouched (G.way n).few vouched
    exact G.set n (List.prefix_refl _) (G.way n) ((G.held n).leap h ((G.held n).last_le h p)) f
      fun p => (G.plundered _ p).2 n rfl
  | enter n l vouched over =>
    have t := G.vouched (G.way n).few vouched
    refine G.set n (List.prefix_append _ _) ?_ ?_ ?_ fun _ => id
    · intro d L hd
      rcases List.prefix_concat_iff.mp hd with h | h
      · obtain ⟨rfl, h⟩ := List.append_inj' h rfl
        obtain rfl : L = l.subdags := by simpa using h
        exact ⟨over, l, t, rfl⟩
      · exact G.way n d L h
    · refine Held.newborn fun b hb => ?_
      obtain ⟨v, _, rfl⟩ := List.mem_map.mp hb
      exact ⟨G.firsts _ v, H.first_round _ v, H.first_refs _ v⟩
    · intro P hP ne
      exact absurd (List.prefix_nil.mp hP) ne
  | check n stays =>
    exact G.set n (List.prefix_refl _) (G.way n) (G.held n) (G.fresh n)
      fun p => absurd p (G.stays stays)
  | lapse n =>
    exact G.set n (List.prefix_refl _) (G.way n) (G.held n) (G.fresh n) fun _ => id
  | plunder e Q gone many lapsed =>
    refine ⟨G.world, G.firsts, G.way, G.held, G.fresh, G.said, fun e' p => ?_⟩
    rcases p with rfl | p
    · exact ⟨⟨Q, gone, many⟩, lapsed⟩
    · exact G.plundered e' p

theorem start_sane : Sane H H.start where
  world e few :=
    { few
      single := by
        rintro _ _ ⟨v, rfl⟩ ⟨w, rfl⟩ _ ha _
        rw [H.first_author, H.first_author] at ha
        rw [ha]
      chain := by
        rintro _ y ⟨v, rfl⟩ _ _ _ hr
        rw [H.first_round] at hr
        omega }
  firsts e v := ⟨v, rfl⟩
  way n d L h := by
    have := h.length_le
    simp [start, newborn] at this
  held n := Held.newborn fun b hb => by
    obtain ⟨v, _, rfl⟩ := List.mem_map.mp hb
    exact ⟨⟨v, rfl⟩, H.first_round _ v, H.first_refs _ v⟩
  fresh n P hP ne := absurd (List.prefix_nil.mp hP) ne
  said e n l h := h.elim
  plundered e h := h.elim

theorem Steps.sane [DecidableEq Node] (h : H.Steps S T) (G : Sane H S) : Sane H T := by
  induction h with
  | refl => exact G
  | step _ h ih => exact h.sane ih

/-- What a node says was committed stands. -/
theorem Step.stands [DecidableEq Node] (h : H.Step S T) (G : Sane H S) (n : Node) :
    (S.nodes n).ledger <+: (T.nodes n).ledger := by
  have set : ∀ {m : Node} {w : Follower B}, (S.nodes m).ledger <+: w.ledger →
      (S.nodes n).ledger <+: ((S.set m w).nodes n).ledger := by
    intro m w h
    simp only [Course.set]; split
    · next e => exact e ▸ h
    · exact List.prefix_refl _
  cases h with
  | make | speak | plunder => exact List.prefix_refl _
  | act m m' lasts does => exact set ((List.prefix_append_right_inj _).mpr does.grows.2)
  | leap m l vouched behind =>
    have p := G.behind vouched behind
    obtain ⟨m', h, _, rfl⟩ := G.vouched (G.way m).few vouched
    have q : (S.nodes m).member.subdags <+: m'.subdags := (G.held m).prefix h p
    exact set ((List.prefix_append_right_inj _).mpr q)
  | enter m l vouched over =>
    obtain ⟨m', h, _, rfl⟩ := G.vouched (G.way m).few vouched
    refine set ?_
    have p := Fresh.end_last (G.world _ (G.way m).few) h (G.held m) over (G.fresh m)
    simpa [Follower.ledger, newborn] using (G.held m).prefix h p
  | check | lapse => exact set (List.prefix_refl _)

theorem Steps.stands [DecidableEq Node] (h : H.Steps S T) (G : Sane H S) (n : Node) :
    (S.nodes n).ledger <+: (T.nodes n).ledger := by
  induction h with
  | refl => exact List.prefix_refl _
  | step s h ih => exact ih.trans (h.stands (s.sane G) n)

end Shard
end Dag
