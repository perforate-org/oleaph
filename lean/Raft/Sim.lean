import Raft.Kept

/-!
# Runs that a computer can follow

`State.act` takes a step if `Step` allows it, and returns the proof with it.
`RaftReplay.lean` drives it along recorded runs of the Quint model, and
`Raft/Examples.lean` along runs small enough to check in a proof, so that the
theorems are known to speak of something.
-/

namespace Raft
variable {n : Nat} {C : Type} [DecidableEq C]

/-! ## Deciding what a step asks -/

instance : DecidableEq (Fin n → Nat) := fun _ _ => decidable_of_iff _ funext_iff.symm

instance : DecidableEq (Request (Fin n) C) := fun a b =>
  decidable_of_iff (a.term = b.term ∧ a.who = b.who ∧ a.inc = b.inc ∧ a.log = b.log ∧
      a.revive = b.revive ∧ a.founding = b.founding ∧ a.named = b.named ∧ a.at_ = b.at_)
    (by cases a; cases b; simp)

instance : DecidableEq (Vote (Fin n) C) := fun a b =>
  decidable_of_iff (a.req = b.req ∧ a.voter = b.voter ∧ a.inc = b.inc ∧ a.hurt = b.hurt ∧
      a.loss = b.loss)
    (by cases a; cases b; simp)

deriving instance DecidableEq for Append
deriving instance DecidableEq for Snapshot

instance (g : List (Fin n)) (h : Fin n → Bool) : Decidable (Majority g h) :=
  inferInstanceAs (Decidable (_ < _))
instance (g : List (Fin n)) (h : Fin n → Bool) : Decidable (Blocks g h) :=
  inferInstanceAs (Decidable (_ ≤ _))
instance (m : Members (Fin n)) (h : Fin n → Bool) : Decidable (m.quorum h) :=
  inferInstanceAs (Decidable (_ ∧ _))
instance (m : Members (Fin n)) (h : Fin n → Bool) : Decidable (m.blocked h) :=
  inferInstanceAs (Decidable (_ ∧ _))
instance (m : Members (Fin n)) (v : Fin n) : Decidable (m.Voter v) :=
  inferInstanceAs (Decidable (_ ∨ _))
instance (s : State (Fin n) C) : Decidable s.Unfounded :=
  inferInstanceAs (Decidable (_ ∧ ∀ _, _))
instance (r : Replica (Fin n) C) (j : Nat) : Decidable (r.Fresh j) :=
  inferInstanceAs (Decidable (_ ∨ _))

instance (l : Log (Fin n) C) : Decidable (Sealed l) := inferInstanceAs (Decidable (_ ∨ _))

omit [DecidableEq C] in
theorem Entry.command_iff {e : Entry (Fin n) C} :
    (match e.payload with | .command _ => true | _ => false) = true ↔
      ∃ c, e.payload = .command c := by cases e.payload <;> simp

instance (e : Entry (Fin n) C) : Decidable (∃ c, e.payload = .command c) :=
  decidable_of_iff _ Entry.command_iff

instance (r : Request (Fin n) C) (bs : List (Vote (Fin n) C)) : Decidable (Elects r bs) := by
  unfold Elects; infer_instance

instance (s : State (Fin n) C) (t : Nat) (u : Fin n) (k : Nat) : Decidable (s.Names t u k) :=
  decidable_of_iff ((∃ a ∈ s.acks, a.who = u ∧ a.inc = k ∧ a.empty = false) ∨
      (∃ p ∈ s.asks, p.1 = u ∧ k = p.2 + 1) ∨
      ∃ c ∈ s.certs, c.term = t ∧ c.finding = .vouch u k)
    (by
      unfold State.Names
      refine or_congr Iff.rfl (or_congr ⟨?_, ?_⟩ Iff.rfl)
      · rintro ⟨⟨u', j⟩, h, rfl, h'⟩; exact ⟨j, h, h'⟩
      · rintro ⟨j, h, h'⟩; exact ⟨(u, j), h, rfl, h'⟩)

/-- Whether the leader `r` may append `e`: anything, but for a change of the
members. -/
def Replica.mayAppend (r : Replica (Fin n) C) (e : Entry (Fin n) C) : Bool :=
  match e.payload with
  | .change m =>
    m.old == (members r.log).new && m.new != [] &&
      lastTerm (r.log.take r.commit) == r.term && (r.log.drop r.commit).all fun x => !x.isChange
  | _ => true

omit [DecidableEq C] in
theorem Replica.mayAppend_iff {r : Replica (Fin n) C} {e : Entry (Fin n) C}
    (h : r.mayAppend e = true) : ∀ m, e.payload = .change m →
      m.old = (members r.log).new ∧ m.new ≠ [] ∧
      lastTerm (r.log.take r.commit) = r.term ∧
      (∀ p x q, r.log = p ++ [x] ++ q → x.isChange = true → p.length < r.commit) := by
  intro m hm
  simp only [mayAppend, hm, Bool.and_eq_true, beq_iff_eq, bne_iff_ne, List.all_eq_true,
    Bool.not_eq_true'] at h
  obtain ⟨⟨⟨h1, h2⟩, h3⟩, h4⟩ := h
  refine ⟨h1, h2, h3, fun p x q hp hx => ?_⟩
  apply Classical.byContradiction; intro h5
  have := h4 x (by
    rw [hp, List.append_assoc, List.drop_append_of_le_length (by omega)]; simp)
  rw [hx] at this; simp at this

/-! ## The steps -/

/-- What a replica does, with what `Step` leaves open. -/
inductive Act (n : Nat) (C : Type) where
  | found (v : Fin n)
  | sprout (v : Fin n)
  | hear (v : Fin n) (t : Nat)
  | stand (v : Fin n) (revive : Bool) (named : Fin n → Nat)
  | grant (v : Fin n) (r : Request (Fin n) C) (invited : Bool)
  | elect (v : Fin n) (r : Request (Fin n) C) (bs : List (Vote (Fin n) C))
      (back : Log (Fin n) C)
  | extend (v : Fin n) (e : Entry (Fin n) C)
  | send (v to : Fin n) (prev upto : Nat) (whole : Bool) (commit : Nat) (name : Option Nat)
  | take (v : Fin n) (m : Append (Fin n) C)
  | begin (v : Fin n)
  | sync (v : Fin n)
  | land (v : Fin n) (upto : Nat)
  | affirm (v : Fin n) (upto : Nat)
  | heal (v : Fin n)
  | settle (v : Fin n)
  | ack (v : Fin n) (index : Nat)
  | commit (v : Fin n) (upto : Nat) (holders : Fin n → Bool)
  | vouch (v u : Fin n) (inc upto : Nat) (holders : Fin n → Bool)
  | snap (v to : Fin n) (upto : Nat)
  | install (v : Fin n) (m : Snapshot (Fin n) C)
  | learn (v : Fin n) (m : Snapshot (Fin n) C)
  | crash (v : Fin n) (commit : Nat)
  | relapse (v : Fin n) (was : Recall)
  | damage (v : Fin n) (left inc commit : Nat)
  | wipe (v : Fin n) (left inc commit term : Nat)
  | drop (v : Fin n) (inc : Nat)
  | yield (v : Fin n)
  | ask (v : Fin n)

/-- `s` after `a`, if `a` is allowed. -/
def State.act (initial : List (Fin n)) (s : State (Fin n) C) :
    Act n C → Option { t : State (Fin n) C // Step initial s t }
  | .found v =>
    if h : s.Unfounded ∧ s.sown = false then some ⟨_, .found v h.1 h.2⟩ else none
  | .sprout v =>
    if h : (s.sown = true ∨ s.Unfounded) ∧ (s.rep v).barred = false ∧ (s.rep v).log = [] ∧
        (s.rep v).memory = .empty then
      some ⟨_, .sprout v h.1 h.2.1 h.2.2.1 h.2.2.2⟩
    else none
  | .hear v t => if h : (s.rep v).term < t then some ⟨_, .hear v t h⟩ else none
  | .stand v revive named =>
    let r : Request (Fin n) C :=
      { term := (s.rep v).term + 1, who := v, inc := (s.rep v).inc, log := (s.rep v).log
        revive, founding := decide ((s.rep v).memory = .founding), named
        at_ := fun u => (s.rep u).inc }
    if h : (∀ u, named u ≤ (s.rep u).inc) ∧ named v = (s.rep v).inc ∧ (s.rep v).log ≠ [] ∧
        (s.rep v).ended ≤ ending (s.rep v).log ∧
        ((s.rep v).memory.lost = true → revive = true) then
      some ⟨_, .stand v r rfl rfl rfl rfl rfl rfl h.1 h.2.1 h.2.2.1 h.2.2.2.1 h.2.2.2.2⟩
    else none
  | .grant v r invited =>
    if h : (r ∈ s.reqs ∧ (s.rep v).term = r.term) ∧
        ((s.rep v).voted = none ∨ (s.rep v).voted = some (r.who, r.inc)) ∧
        (ending (s.rep v).log ≤ ending r.log ∧ (s.rep v).ended ≤ ending r.log) ∧
        (r.revive = true → r.named v = (s.rep v).inc) ∧
        (invited = true → r.founding = true ∧ (s.rep v).memory = .empty ∧
          r.named v = (s.rep v).inc) ∧
        ((s.rep v).memory = .whole ∨ r.revive = true ∨ invited = true) then
      some ⟨_, .grant v r h.1.1 h.1.2 h.2.1 h.2.2.1.1 h.2.2.1.2 h.2.2.2.1 invited
        h.2.2.2.2.1 h.2.2.2.2.2⟩
    else none
  | .elect v r bs back =>
    if h : (∀ e ∈ back, e.term = r.term ∧ ∃ c, e.payload = .command c) ∧ (r ∈ s.reqs ∧ r.who = v ∧ (s.rep v).role = .candidate ∧ (s.rep v).term = r.term ∧
        (s.rep v).inc = r.inc) ∧ (∀ b ∈ bs, b ∈ s.votes) ∧ Elects r bs then
      some ⟨_, .elect v r bs back h.1 h.2.1.1 h.2.1.2.1 h.2.1.2.2.1 h.2.1.2.2.2.1
        h.2.1.2.2.2.2 h.2.2.1 h.2.2.2⟩
    else none
  | .extend v e =>
    if h : (s.rep v).role = .leader ∧ e.term = (s.rep v).term ∧
        (s.rep v).mayAppend e = true then
      some ⟨_, .extend v e h.1 h.2.1 (Replica.mayAppend_iff h.2.2)⟩
    else none
  | .send v to prev upto whole commit name =>
    let m : Append (Fin n) C :=
      { term := (s.rep v).term, to, prev, prevTerm := lastTerm ((s.rep v).log.take prev)
        entries := ((s.rep v).log.take upto).drop prev, commit, name, whole }
    if h : (s.rep v).role = .leader ∧ (s.rep v).memory ≠ .founding ∧
        (0 < upto ∧ prev ≤ upto ∧ upto ≤ (s.rep v).log.length ∧
          Sealed ((s.rep v).log.take upto) ∧ (whole = true → upto = (s.rep v).log.length)) ∧ commit ≤ (s.rep v).commit ∧
        ∀ k ∈ name, s.Names (s.rep v).term to k then
      some ⟨_, .send v m upto h.1 h.2.1 rfl h.2.2.1.1 h.2.2.1.2.1 h.2.2.1.2.2.1 rfl rfl
        h.2.2.1.2.2.2.1 h.2.2.1.2.2.2.2 h.2.2.2.1 fun k hk =>
        h.2.2.2.2 k hk⟩
    else none
  | .take v m =>
    if h : (m ∈ s.apps ∧ m.to = v ∧ m.term = (s.rep v).term) ∧
        m.prev ≤ (s.rep v).log.length ∧ m.prevTerm = lastTerm ((s.rep v).log.take m.prev) ∧
        (graft (s.rep v).log m.prev m.entries).take (s.rep v).commit
          = (s.rep v).log.take (s.rep v).commit ∧
        (m.last = m.term ∨ (s.rep v).log <+: graft (s.rep v).log m.prev m.entries) then
      some ⟨_, .take v m h.1.1 h.1.2.1 h.1.2.2 h.2.1 h.2.2.1 h.2.2.2.1 h.2.2.2.2⟩
    else none
  | .begin v => if h : (s.rep v).log ≠ [] then some ⟨_, .begin v h⟩ else none
  | .sync v => some ⟨_, .sync v⟩
  | .land v upto =>
    if h : Sealed ((s.rep v).log.take upto) then some ⟨_, .land v upto h⟩ else none
  | .affirm v upto =>
    if h : (s.rep v).role = .leader ∧
        lastTerm ((s.rep v).log.take upto) = (s.rep v).term ∧ upto ≤ (s.rep v).log.length ∧
        ((s.rep v).memory = .damaged ∨ ∃ c ∈ s.certs, c.term = (s.rep v).term ∧
          c.finding = .vouch v (s.rep v).inc ∧ c.upto = upto) then
      some ⟨_, .affirm v upto h.1 h.2.1 h.2.2.1 h.2.2.2⟩
    else none
  | .heal v =>
    if h : 0 < (s.rep v).healing ∧ (s.rep v).healing ≤ (s.rep v).log.length ∧
        (s.rep v).log.take (s.rep v).healing <+: (s.rep v).disk then
      some ⟨_, .heal v h.1 h.2.1 h.2.2⟩
    else none
  | .settle v =>
    if h : (s.rep v).memory = .founding then
      some ⟨_, .settle v h⟩
    else none
  | .ack v index =>
    if h : (0 < (s.rep v).verified ∨ (s.rep v).role = .leader) ∧
        (s.rep v).memory ≠ .founding ∧
        ((s.rep v).role = .leader ∨ index ≤ (s.rep v).verified) ∧
        index ≤ (s.rep v).log.length ∧ (s.rep v).log.take index <+: (s.rep v).disk then
      some ⟨_, .ack v index h.1 h.2.1 h.2.2.1 h.2.2.2.1 h.2.2.2.2⟩
    else none
  | .commit v upto holders =>
    if h : ((s.rep v).role = .leader ∧ lastTerm ((s.rep v).log.take upto) = (s.rep v).term ∧
        upto ≤ (s.rep v).log.length) ∧ (members (s.rep v).log).quorum holders ∧
        ∀ u, holders u = true → ∃ a ∈ s.acks,
          a.who = u ∧ a.term = (s.rep v).term ∧ upto ≤ a.index ∧ a.empty = false then
      some ⟨_, .commit v upto holders h.1.1 h.1.2.1 h.1.2.2 h.2.1 h.2.2⟩
    else none
  | .vouch v u inc upto holders =>
    if h : ((s.rep v).role = .leader ∧ (s.rep v).memory ≠ .founding ∧
        lastTerm ((s.rep v).log.take upto) = (s.rep v).term ∧ upto ≤ (s.rep v).log.length) ∧
        inc ≤ s.born (s.rep v).term upto u ∧ (members (s.rep v).log).blocked holders ∧
        ∀ w, holders w = true → ∃ a ∈ s.acks,
          a.who = w ∧ a.term = (s.rep v).term ∧ upto ≤ a.index ∧ a.empty = false then
      some ⟨_, .vouch v u inc upto holders h.1.1 h.1.2.1 h.1.2.2.1 h.1.2.2.2 h.2.1 h.2.2.1
        h.2.2.2⟩
    else none
  | .snap v to upto =>
    let m : Snapshot (Fin n) C :=
      { term := (s.rep v).term, to, state := (s.rep v).log.take upto }
    if h : (s.rep v).role = .leader ∧ (s.rep v).memory ≠ .founding ∧ 0 < upto ∧
        upto ≤ (s.rep v).commit ∧ Sealed ((s.rep v).log.take upto) then
      some ⟨_, .snap v m h.1 h.2.1 rfl upto h.2.2.1 h.2.2.2.1 h.2.2.2.2 rfl⟩
    else none
  | .install v m =>
    if h : m ∈ s.snaps ∧ m.term = (s.rep v).term then some ⟨_, .install v m h.1 h.2⟩
    else none
  | .learn v m =>
    if h : m ∈ s.snaps ∧ m.term = (s.rep v).term ∧ m.state <+: (s.rep v).log then
      some ⟨_, .learn v m h.1 h.2.1 h.2.2⟩
    else none
  | .crash v commit =>
    if h : commit ≤ (s.rep v).commit ∧ (s.rep v).log.take commit <+: (s.rep v).disk then
      some ⟨_, .crash v commit h.1 h.2⟩
    else none
  | .relapse v was =>
    if h : was.lost = true ∧ (s.rep v).memory = .whole then
      some ⟨_, .relapse v was h.1 h.2⟩
    else none
  | .damage v left inc commit =>
    if h : (s.rep v).inc + 2 ≤ inc ∧ commit ≤ (s.rep v).commit ∧
        (s.rep v).log.take commit <+: (s.rep v).disk.take left ∧
        Sealed ((s.rep v).disk.take left) then
      some ⟨_, .damage v left inc commit h.1 h.2.1 h.2.2.1 h.2.2.2⟩
    else none
  | .wipe v left inc commit term =>
    if h : (s.rep v).inc + 2 ≤ inc ∧ commit ≤ (s.rep v).commit ∧
        (s.rep v).log.take commit <+: (s.rep v).disk.take left ∧
        Sealed ((s.rep v).disk.take left) ∧ lastTerm ((s.rep v).disk.take left) ≤ term then
      some ⟨_, .wipe v left inc commit term h.1 h.2.1 h.2.2.1 h.2.2.2.1 h.2.2.2.2⟩
    else none
  | .drop v inc => if h : (s.rep v).Fresh inc then some ⟨_, .drop v inc h⟩ else none
  | .yield v => some ⟨_, .yield v⟩
  | .ask v => some ⟨_, .ask v⟩

/-! ## Runs -/

/-- A state that a run came to. -/
abbrev Run (initial : List (Fin n)) (C : Type) [DecidableEq C] :=
  { s : State (Fin n) C // Reachable initial s }

def Run.start (initial : List (Fin n)) (known : Fin n → Bool) : Run initial C :=
  ⟨.start initial known, .start known⟩

def Run.act {initial : List (Fin n)} (r : Run initial C) (a : Act n C) : Option (Run initial C) :=
  (r.1.act initial a).map fun t => ⟨t.1, .step r.2 t.2⟩

/-- A function as a table, so that it is not worked out each time. -/
structure Table (n : Nat) (α : Type) where
  items : Array α
  size : items.size = n

def Table.of {α : Type} (f : Fin n → α) : Table n α := ⟨Array.ofFn f, Array.size_ofFn⟩

def Table.get {α : Type} (t : Table n α) (i : Fin n) : α := t.items[i]'(by rw [t.size]; exact i.2)

theorem Table.get_of {α : Type} (f : Fin n → α) : (Table.of f).get = f := by
  funext i; simp [Table.get, Table.of]

/-- `r`, with its replicas as a table. -/
def Run.tidy {initial : List (Fin n)} (r : Run initial C) : Run initial C :=
  let t := Table.of r.1.rep
  ⟨{ r.1 with rep := t.get }, by
    have : ({ r.1 with rep := t.get } : State (Fin n) C) = r.1 := by
      simp only [t, Table.get_of]
    rw [this]; exact r.2⟩

end Raft
