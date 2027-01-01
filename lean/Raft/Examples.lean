import Raft.Sim
import Raft.Fast

/-!
# Runs that exist

A theorem about all runs says nothing if there are none, or none in which
anything is answered and a disk is lost after. Lean runs this one in full as it
checks the file. -/

namespace Raft.Examples

variable {n k : Nat} {C : Type} [DecidableEq C]
abbrev Orders (k : Nat) (C : Type) := Order (Fin k) C

/-! ## What a step of the consensus leaves alone -/

theorem led_new {initial : List (Fin n)} {s s' : State (Fin n) C} (h : Step initial s s') :
    ∀ t, ∀ e ∈ s'.led t, e ∈ s.led t ∨ ∃ v, e ∈ (s'.rep v).log := by
  intro t e he
  cases h with
  | elect v =>
    simp only [State.leads, State.put] at he ⊢
    split at he
    · exact .inr ⟨v, by simpa using he⟩
    · exact .inl he
  | extend v =>
    simp only [State.leads, State.put] at he ⊢
    split at he
    · exact .inr ⟨v, by simpa using he⟩
    · exact .inl he
  | _ => exact .inl he

theorem led_same {initial : List (Fin n)} {s s' : State (Fin n) C} (h : Step initial s s')
    {x : Vote (Fin n) C} (new : s'.votes = x :: s.votes) : s'.led = s.led := by
  cases h <;> first
    | rfl
    | exact absurd (congrArg List.length new) (by simp [State.put, State.leads])

/-! ## Deciding what a step of the fast path asks -/

deriving instance DecidableEq for Noted

instance : DecidableEq (Ballot (Fin n) (Fin k) C) := fun a b =>
  decidable_of_iff (a.vote = b.vote ∧ a.held = b.held ∧ a.late = b.late)
    (by cases a; cases b; simp)

instance : DecidableEq (Election (Fin n) C) := fun a b =>
  decidable_of_iff (a.req = b.req ∧ a.ballots = b.ballots ∧ a.back = b.back)
    (by cases a; cases b; simp)

instance (w : Fin k) (l : Log (Fin n) (Orders k C)) : Decidable (Settles w l) :=
  inferInstanceAs (Decidable (∃ e ∈ l, _))
instance (r : Request (Fin n) (Orders k C)) (bs : List (Ballot (Fin n) (Fin k) C)) (w : Fin k) :
    Decidable (Enough r bs w) := inferInstanceAs (Decidable (_ ∨ _))
instance (s : State (Fin n) C) (t : Nat) : Decidable (s.Led t) := by
  unfold State.Led; infer_instance

instance (e : Election (Fin n) (Orders k C)) (bs : List (Ballot (Fin n) (Fin k) C)) :
    Decidable (TakesBack e bs) :=
  decidable_of_iff ((∀ b ∈ e.ballots, ∃ x ∈ bs, x.vote = b) ∧ (∀ x ∈ bs, x.vote ∈ e.ballots) ∧
      (∀ w, Enough e.req bs w → Settles w e.req.log ∨
        ∃ x ∈ e.back, x.payload = .command (.write w)) ∧
      ∀ x ∈ e.back, ∃ w, x.payload = .command (.write w) ∧ Enough e.req bs w)
    ⟨fun ⟨a, b, c, d⟩ => ⟨a, b, c, d⟩, fun ⟨a, b, c, d⟩ => ⟨a, b, c, d⟩⟩

/-- Whether every write of `l` was sent. -/
def known (s : Fast (Fin n) (Fin k) C) (l : Log (Fin n) (Orders k C)) : Prop :=
  ∀ e ∈ l, ∀ w, e.payload = .command (.write w) → ∃ x ∈ s.sent, x.1 = w
instance (s : Fast (Fin n) (Fin k) C) (l : Log (Fin n) (Orders k C)) : Decidable (known s l) :=
  inferInstanceAs (Decidable (∀ e ∈ l, _))

omit [DecidableEq C] in
theorem of_known {s : Fast (Fin n) (Fin k) C} {w : Fin k} (h : ∃ x ∈ s.sent, x.1 = w) :
    ∃ d, (w, d) ∈ s.sent := by
  obtain ⟨⟨w', d⟩, h1, rfl⟩ := h; exact ⟨d, h1⟩

/-! ## The steps -/

/-- What somebody does. -/
inductive Do (n k : Nat) (C : Type) where
  /-- Of the consensus. -/
  | base (a : Act n (Orders k C))
  /-- `v` votes for the candidate of the latest request. -/
  | grant (v : Fin n)
  /-- `v` is elected by the votes of `from_`, and takes `back` back. -/
  | elect (v : Fin n) (from_ : List (Fin n)) (back : Log (Fin n) (Orders k C))
  /-- `v` takes the latest append to it, on disk, and acknowledges it. -/
  | take (v : Fin n)
  | send (w : Fin k)
  | note (v : Fin n) (w : Fin k)
  /-- `v` answers the writer: its log ends in `w`. -/
  | offer (v : Fin n) (w : Fin k) (names : Fin n → Option Nat)
  /-- The writer of the latest offer counts the notes of `holders`. -/
  | finish (holders : Fin n → Bool)

variable (initial : List (Fin n)) (clash : Fin k → Fin k → Prop) [DecidableRel clash]

/-- A state that a run came to. -/
abbrev Run (C : Type) [DecidableEq C] :=
  { s : Fast (Fin n) (Fin k) C // Fast.Reachable initial clash s }

variable {initial clash}

def Run.move (r : Run initial clash C) (a : Act n (Orders k C)) : Option (Run initial clash C) :=
  (r.1.base.act initial a).bind fun ⟨b, step⟩ =>
    if h : b.elections = r.1.base.elections ∧ ∀ v, known r.1 (b.rep v).log then
      some ⟨_, .step r.2 (.move b
        (fun v => if (b.rep v).loss = (r.1.base.rep v).loss then r.1.pool v else []) step h.1
        (fun v x hx => by split at hx <;> simp_all) (fun v hv => by simp [hv])
        (fun t e he => (led_new step t e he).imp_right
          fun ⟨v, hv⟩ w hw => of_known (h.2 v e hv w hw)))⟩
    else none

def Run.vote (r : Run initial clash C) (a : Act n (Orders k C)) : Option (Run initial clash C) :=
  (r.1.base.act initial a).bind fun ⟨b, step⟩ =>
    match h : b.votes with
    | [] => none
    | x :: rest =>
      if h' : rest = r.1.base.votes ∧ b.elections = r.1.base.elections then
        some ⟨_, .step r.2 (.vote b x (decide (r.1.base.Led x.req.term)) step (h'.1 ▸ h) h'.2
          (led_same step (h'.1 ▸ h)) (by simp))⟩
      else none

def Run.act (r : Run initial clash C) : Do n k C → Option (Run initial clash C)
  | .base (.stand v revive named) => r.vote (.stand v revive named)
  | .base a => r.move a
  | .grant v => r.1.base.reqs.head?.bind fun q => r.vote (.grant v q false)
  | .elect v from_ back =>
    r.1.base.reqs.head?.bind fun q =>
      let bs := r.1.ballots.filter fun x => decide (x.vote.req = q) && from_.contains x.vote.voter
      (r.1.base.act initial (.elect v q (bs.map (·.vote)) back)).bind fun ⟨b, step⟩ =>
        match h : b.elections with
        | [] => none
        | e :: rest =>
          if h' : rest = r.1.base.elections ∧ TakesBack e bs then
            some ⟨_, .step r.2 (.elect b e bs step (h'.1 ▸ h)
              (fun _ hx => (List.mem_filter.1 hx).1) h'.2)⟩
          else none
  | .take v =>
    (r.1.base.apps.find? (·.to = v)).bind fun m => (r.move (.take v m)).bind fun r =>
      (r.move (.sync v)).bind fun r => r.move (.ack v (r.1.base.rep v).verified)
  | .send w =>
    if h : ∀ x ∈ r.1.sent, x.1 ≠ w then
      some ⟨_, .step r.2 (.send w fun d hd => h _ hd rfl)⟩
    else none
  | .note v w =>
    if h : (∃ x ∈ r.1.sent, x.1 = w) ∧ ∀ x ∈ r.1.pool v, ¬ clash x.write w then
      some ⟨_, .step r.2 (.note v w (of_known h.1) h.2)⟩
    else none
  | .offer v w names =>
    let x := r.1.base.rep v
    let o : Offer (Fin n) (Fin k) :=
      { who := v, write := w, term := x.term, index := x.log.length, voters := (members x.log).new
        names, known := x.commit }
    if h : (x.role = .leader ∧ x.log = x.log.dropLast ++ [⟨x.term, .command (.write w)⟩] ∧
          (∀ e ∈ x.log.dropLast, e.payload ≠ .command (.drop w)) ∧
          (∃ a ∈ r.1.base.acks, a.empty = false ∧ a.who = v ∧ a.term = x.term ∧
            a.index = x.log.length)) ∧
        (lastTerm (x.log.take x.commit) = x.term ∧ (members x.log).old = (members x.log).new ∧
          ∀ e ∈ x.log.drop x.commit, e.isChange = false) ∧
        ∀ u, ∀ j ∈ names u, u ≠ v ∧
          (∃ a ∈ r.1.base.acks, a.empty = false ∧ a.who = u ∧ a.term = x.term ∧ a.inc = j) ∧
          ∀ m ∈ r.1.base.apps, m.to = u → m.term = x.term → ∀ i ∈ m.name, i ≤ j then
      some ⟨_, .step r.2 (.offer o x.log.dropLast h.1.1 rfl
        ((List.take_length ..).trans h.1.2.1) h.1.2.2.1 h.1.2.2.2 rfl h.2.1.1 h.2.1.2.1 rfl
        (fun p y q hp hy => by
          apply Classical.byContradiction; intro h5
          have := h.2.1.2.2 y (by
            show y ∈ (r.1.base.rep v).log.drop _
            rw [hp, List.append_assoc, List.drop_append_of_le_length (Nat.le_of_not_lt h5)]; simp)
          rw [hy] at this; simp at this)
        (fun u j hj => h.2.2 u j hj))⟩
    else none
  | .finish holders =>
    match h : r.1.offers with
    | [] => none
    | o :: _ =>
      if h' : (∀ u, holders u = true → ∃ j ∈ o.names u, ⟨u, o.write, o.term, j⟩ ∈ r.1.noted) ∧
          superquorum o.voters.length ≤
            o.voters.countP fun u => decide (u = o.who) || holders u then
        some ⟨_, .step r.2 (.finish ⟨o, holders⟩ (by rw [h]; exact List.mem_cons_self) h'.1 h'.2)⟩
      else none

def Run.acts (r : Run initial clash C) : List (Do n k C) → Option (Run initial clash C)
  | [] => some r
  | a :: rest => (r.act a).bind (·.acts rest)

/-! ## A run -/

def voters : List (Fin 3) := [0, 1, 2]
/-- The two writes clash. -/
def clashes (v w : Fin 2) : Prop := v ≠ w
instance : DecidableRel clashes := fun _ _ => inferInstanceAs (Decidable (_ ≠ _))

/-- Replica 0 leads. Both others note write 0, and so it is done, though no
follower's log holds it. Then replica 0 loses its disk. Replica 1 is elected,
and takes write 0 back. After it goes write 1, sent since. -/
def acts : List (Do 3 2 Unit) :=
  [.base (.sprout 0), .base (.sprout 1), .base (.sprout 2),
    .base (.stand 0 false fun _ => 0), .base (.hear 1 1), .base (.hear 2 1), .grant 1, .grant 2,
    .elect 0 voters [],
    .base (.send 0 1 1 2 true 0 none), .take 1, .base (.send 0 2 1 2 true 0 none), .take 2,
    .base (.sync 0), .base (.ack 0 2), .base (.commit 0 2 fun _ => true),
    .send 0, .note 1 0, .note 2 0, .base (.extend 0 ⟨1, .command (.write 0)⟩),
    .base (.sync 0), .base (.ack 0 3),
    .offer 0 0 fun u => if u = 0 then none else some 0, .finish (· != 0),
    .base (.wipe 0 0 2 0 0),
    .base (.stand 1 false fun _ => 0), .base (.hear 2 2), .grant 2,
    .elect 1 [1, 2] [⟨2, .command (.write 0)⟩],
    .send 1, .base (.extend 1 ⟨2, .command (.write 1)⟩),
    .base (.send 1 2 2 4 false 0 none), .take 2, .base (.send 1 2 4 5 true 0 none), .take 2,
    .base (.sync 1), .base (.ack 1 5), .base (.commit 1 5 (· != 0))]

def start : Run voters clashes Unit := ⟨_, .start fun _ => false⟩

/-- What the run comes to. -/
def Ends (s : Fast (Fin 3) (Fin 2) Unit) : Prop :=
  (s.dones.map (·.offer.write) = [0] ∧ s.sent.map (fun x => (x.1, x.2.length)) = [(1, 1), (0, 0)] ∧
    (s.base.rep 0).log = []) ∧
  (s.base.rep 1).role = .leader ∧ (s.base.rep 1).commit = 5 ∧
  (s.base.rep 1).log = [first voters, ⟨1, .blank⟩, ⟨2, .command (.write 0)⟩, ⟨2, .blank⟩,
    ⟨2, .command (.write 1)⟩]
instance (s : Fast (Fin 3) (Fin 2) Unit) : Decidable (Ends s) :=
  inferInstanceAs (Decidable (_ ∧ _))

/-- There is a run in which a write is done, the leader that answered loses its
disk, and the next one holds that write, and commits one that clashes with it
after it. -/
theorem lost_and_kept :
    ∃ s : Fast (Fin 3) (Fin 2) Unit, Fast.Reachable voters clashes s ∧ Ends s := by
  have ran : (start.acts acts).any (fun s => decide (Ends s.1)) = true := by decide +kernel
  obtain ⟨s, -, h⟩ := (Option.any_eq_true ..).mp ran
  exact ⟨s.1, s.2, of_decide_eq_true h⟩

end Raft.Examples
