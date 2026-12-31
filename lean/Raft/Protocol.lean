/-!
# The rules of the CFT consensus

What `specs/raft/raft.qnt` says of `crates/replication/cft`, for any number of
replicas, terms and entries. A replica here takes smaller steps than there: one
step of the model is a few of these, which `RaftReplay.lean` checks along
recorded runs. Where a guard is only there so that the shard goes on, or costs
less, it is left out, so that the proofs hold without it:

- Time, leases, pre-votes and the wait of a follower.
- What a leader keeps of its followers. It may count any acknowledgement that
  was ever sent in its term.
- When a replica drops its log, steps down or learns of a later term: at any
  time.
- That a joint change goes to its new members alone.

Every replica here keeps its log on disk: `loosen` is left out, as a shard in
memory may lose what it answered.
-/

namespace Raft

/-- Who votes and who learns. Under a joint change (`old ≠ new`) a decision
takes a majority of both. -/
structure Members (V : Type) where
  old : List V
  new : List V
  learners : List V
  deriving DecidableEq, Repr

inductive Payload (V C : Type) where
  /-- What a new leader appends first. -/
  | blank
  | command (c : C)
  | change (m : Members V)
  deriving DecidableEq, Repr

structure Entry (V C : Type) where
  term : Nat
  payload : Payload V C
  deriving DecidableEq, Repr

abbrev Log (V C : Type) := List (Entry V C)

variable {V C : Type}

/-- The term of the last entry, 0 for none. -/
def lastTerm (l : Log V C) : Nat := (l.getLast?.map (·.term)).getD 0

/-- The members after `m`, once `e` is in the log. -/
def Members.after (m : Members V) (e : Entry V C) : Members V :=
  match e.payload with
  | .change m' => m'
  | _ => m

/-- The members that the last change in `l` names, committed or not. -/
def members (l : Log V C) : Members V := l.foldl Members.after ⟨[], [], []⟩

def Entry.isChange (e : Entry V C) : Bool :=
  match e.payload with
  | .change _ => true
  | _ => false

/-- Where a log ends. -/
structure Mark where
  term : Nat
  index : Nat
  deriving DecidableEq, Repr

/-- Whether a log that ends at `b` is at least as up to date as one that ends
at `a`. -/
def Mark.le (a b : Mark) : Prop := a.term < b.term ∨ (a.term = b.term ∧ a.index ≤ b.index)

instance : LE Mark := ⟨Mark.le⟩
instance (a b : Mark) : Decidable (a ≤ b) := inferInstanceAs (Decidable (_ ∨ _))

def ending (l : Log V C) : Mark := ⟨lastTerm l, l.length⟩

/-- Whether `l` holds the blank entry of the term it ends in. A new leader
appends the writes it takes back, and then its blank, as one record, which a
disk holds whole or not at all; and so no log ever ends among them. -/
def Sealed (l : Log V C) : Prop := lastTerm l = 0 ∨ ⟨lastTerm l, .blank⟩ ∈ l

/-- Whether `h` holds of a majority of `g`. -/
def Majority (g : List V) (h : V → Bool) : Prop := g.length < 2 * g.countP h
/-- Whether every majority of `g` has one of `h`. -/
def Blocks (g : List V) (h : V → Bool) : Prop := g.length ≤ 2 * g.countP h

namespace Members
def quorum (m : Members V) (h : V → Bool) : Prop := Majority m.old h ∧ Majority m.new h
def blocked (m : Members V) (h : V → Bool) : Prop := Blocks m.old h ∧ Blocks m.new h
def Voter (m : Members V) (v : V) : Prop := v ∈ m.old ∨ v ∈ m.new
end Members

inductive Role where
  | follower | candidate | leader
  deriving DecidableEq, Repr

/-- What a replica knows of what it acknowledged and voted for. -/
inductive Recall where
  /-- All of it. -/
  | whole
  /-- Its disk lost entries, but not its term and its vote. -/
  | damaged
  /-- Its disk held nothing: it may have held anything, and voted. -/
  | empty
  /-- It founds the shard, and is otherwise as if `empty`. -/
  | founding
  deriving DecidableEq, Repr

/-- Whether it may have lost what it acknowledged. -/
def Recall.lost : Recall → Bool
  | .damaged | .empty => true
  | .whole | .founding => false

/-- What it recalls once it follows a leader. -/
def Recall.following : Recall → Recall
  | .founding => .empty
  | r => r

structure Replica (V C : Type) where
  term : Nat := 0
  /-- Whom it voted for in `term`, and in which incarnation of that one. -/
  voted : Option (V × Nat) := none
  /-- What it holds in memory. -/
  log : Log V C := []
  /-- What its disk holds. A snapshot stands for the entries it covers. -/
  disk : Log V C := []
  role : Role := .follower
  memory : Recall := .empty
  /-- It takes a later one whenever it loses anything. -/
  inc : Nat := 0
  /-- Where its log ended when it last dropped it. -/
  ended : Mark := ⟨0, 0⟩
  /-- How much of its log its disk has to hold for it to be whole; 0 while it
  does not know. -/
  healing : Nat := 0
  /-- How much of its log it has from the leader of `term`. -/
  verified : Nat := 0
  /-- How much of its log it knows is committed. -/
  commit : Nat := 0
  /-- For the proofs alone: the incarnation in which its disk last lost
  everything. -/
  life : Nat := 0
  /-- The one in which its disk last lost anything. -/
  loss : Nat := 0
  /-- Whether it was whole since its disk last lost everything. -/
  vetted : Bool := false
  /-- Whether it may start from a seed no more (`Step.sprout`). -/
  barred : Bool := false

/-- A candidate asks for votes. Of `log`, the message has the ending. -/
structure Request (V C : Type) where
  term : Nat
  who : V
  /-- The candidate's incarnation. -/
  inc : Nat
  log : Log V C
  /-- Some voter lost something, so it needs the vote of each. -/
  revive : Bool
  founding : Bool
  /-- The incarnation in which each voter told it that it would vote. -/
  named : V → Nat
  /-- For the proofs alone: the incarnation of each replica then. -/
  at_ : V → Nat

structure Vote (V C : Type) where
  req : Request V C
  voter : V
  inc : Nat
  hurt : Bool
  /-- For the proofs alone: the incarnation in which the voter's disk last lost
  anything. -/
  loss : Nat

/-- The leader of `term` sends its log after the first `prev` entries, to its
end or a piece of that. -/
structure Append (V C : Type) where
  term : Nat
  to : V
  prev : Nat
  prevTerm : Nat
  entries : Log V C
  commit : Nat
  /-- The incarnation of `to` that the leader knows of. -/
  name : Option Nat
  /-- It goes to the end of the leader's log. -/
  whole : Bool

/-- The term of the last entry that a log holds once it took `m`. -/
def Append.last {V C : Type} (m : Append V C) : Nat :=
  if m.entries = [] then m.prevTerm else lastTerm m.entries

structure Ack (V : Type) where
  term : Nat
  who : V
  index : Nat
  inc : Nat
  /-- It is empty, so the index counts for nothing. -/
  empty : Bool
  /-- For the proofs alone: how many certificates there were. -/
  no : Nat

structure Snapshot (V C : Type) where
  term : Nat
  to : V
  state : Log V C

/-- For the proofs alone: what a leader learned from acknowledgements. -/
inductive Finding (V : Type) where
  /-- That its log up to `upto` is committed: a client may be told so. -/
  | commit
  /-- That no leader is elected any more by a vote that `who` cast before
  incarnation `inc`. -/
  | vouch (who : V) (inc : Nat)
  deriving DecidableEq, Repr

structure Cert (V C : Type) where
  no : Nat
  term : Nat
  upto : Nat
  finding : Finding V
  /-- Who acknowledged it. -/
  holders : V → Bool
  /-- The leader's log then. -/
  seen : Log V C

structure Election (V C : Type) where
  req : Request V C
  ballots : List (Vote V C)
  /-- The writes the new leader took back (`Fast.lean`). -/
  back : Log V C

/-- The replicas, and every message ever sent: any replica may read any of
them, at any time, in any order, twice or never. -/
structure State (V C : Type) where
  rep : V → Replica V C
  reqs : List (Request V C) := []
  votes : List (Vote V C) := []
  apps : List (Append V C) := []
  acks : List (Ack V) := []
  snaps : List (Snapshot V C) := []
  /-- Who asked whether it is still a member, in which incarnation. -/
  asks : List (V × Nat) := []
  /-- Whether the shard starts from seeds. -/
  sown : Bool := false
  /-- For the proofs alone: the log of the leader of each term. -/
  led : Nat → Log V C
  /-- The incarnation of each replica when that leader appended an entry. -/
  born : Nat → Nat → V → Nat := fun _ _ _ => 0
  elections : List (Election V C) := []
  certs : List (Cert V C) := []

variable [DecidableEq V] [DecidableEq C]

def State.put (s : State V C) (v : V) (r : Replica V C) : State V C :=
  { s with rep := fun u => if u = v then r else s.rep u }

/-- `l` once it takes `es` after what they share: the first entry of another
term cuts it there, and what it holds already changes nothing. -/
def weave : Log V C → Log V C → Log V C
  | l, [] => l
  | [], es => es
  | x :: l, e :: es => if x.term = e.term then x :: weave l es else e :: es

/-- `l` once it takes `es` after its first `prev`. -/
def graft (l : Log V C) (prev : Nat) (es : Log V C) : Log V C :=
  l.take prev ++ weave (l.drop prev) es

/-- The later of two endings. -/
def Mark.max (a b : Mark) : Mark := if a ≤ b then b else a

namespace Replica
variable (r : Replica V C)

/-- It hears of a later term. -/
def hears (t : Nat) : Replica V C :=
  { r with term := t, voted := none, role := .follower, verified := 0 }

/-- It stops, and comes back with what its disk holds. It knows `c` of its log
committed by its snapshot. -/
def restart (c : Nat) : Replica V C :=
  { r with log := r.disk, role := .follower, healing := 0, verified := 0, commit := c }

/-- What an append that names `name` makes of its incarnation. An empty one
takes one that no leader heard of. -/
def renamed (name : Option Nat) : Nat :=
  match name with
  | none => r.inc
  | some k => if k ≤ r.inc then r.inc
    else if r.memory = .empty ∨ r.memory = .founding then k + 1 else k

/-- How much its disk has to hold for it to be whole, once its log is `log`
with the append `m`. An append that names its incarnation, and goes to the end
of the leader's log, holds all that the leader counted it for. -/
def heals (m : Append V C) (log : Log V C) : Nat :=
  if r.memory = .whole then 0
  else if 0 < r.healing ∧ log.take r.healing = r.log.take r.healing then r.healing
  else if m.whole = true ∧ m.name = some r.inc then m.prev + m.entries.length else 0

def takes (m : Append V C) : Replica V C :=
  let log := graft r.log m.prev m.entries
  let last := m.prev + m.entries.length
  { r with
    log := log
    role := if r.role = .leader then .leader else .follower
    memory := r.memory.following
    inc := r.renamed m.name
    healing := r.heals m log
    verified := max r.verified last
    commit := max r.commit (min m.commit last) }

/-- It takes the leader's snapshot in place of its log, and keeps where that
ended. -/
def installs (l : Log V C) : Replica V C :=
  { r with
    log := l, disk := l, role := .follower, memory := r.memory.following, healing := 0
    ended := r.ended.max (ending r.log), verified := max r.verified l.length, commit := l.length }

/-- Its disk holds its state, of the first `n` entries, in place of a log that
lacks some of them, and keeps where that ended. -/
def lands (n : Nat) : Replica V C :=
  { r with disk := r.log.take n, ended := r.ended.max (ending r.disk) }

/-- Its disk keeps the first `n` entries, its term and its vote. -/
def damaged (n inc c : Nat) : Replica V C :=
  { r with
    log := r.disk.take n, disk := r.disk.take n, role := .follower, healing := 0, verified := 0
    commit := c, inc := inc, loss := inc
    memory := if r.memory = .empty ∨ r.memory = .founding then .empty else .damaged }

/-- Its disk keeps the first `n` entries at most, and nothing of its vote, nor
that it lost anything. -/
def wiped (n inc c t : Nat) (sown : Bool) : Replica V C :=
  { log := r.disk.take n, disk := r.disk.take n, term := t, inc := inc, life := inc, loss := inc
    commit := c, barred := r.barred || sown }

/-- It drops its log, and keeps where that ended. -/
def drops (inc : Nat) : Replica V C :=
  { r with
    log := [], disk := [], role := .follower, healing := 0, verified := 0, commit := 0, inc := inc
    ended := r.ended.max (ending r.log) }

end Replica

/-- The votes among `bs` of voters that lost nothing. -/
def sound (bs : List (Vote V C)) (v : V) : Bool := bs.any fun b => b.voter = v && !b.hurt

/-- Whether the votes `bs` elect the candidate of `r`: those of a quorum, or
for a revival those of every voter, with one that lost nothing in every
quorum. -/
def Elects (r : Request V C) (bs : List (Vote V C)) : Prop :=
  (∀ b ∈ bs, b.req = r) ∧
  if r.revive then
    (members r.log).blocked (sound bs) ∧ ∀ v, (members r.log).Voter v → ∃ b ∈ bs, b.voter = v
  else (members r.log).quorum (sound bs)

/-- Whether a leader may name incarnation `k` of `u` in term `t`: it heard from
`u` in it, and `u` was not empty; or `u` asked whether it is a member in the
one before, and was not; or it vouches for `u`. -/
def State.Names (s : State V C) (t : Nat) (u : V) (k : Nat) : Prop :=
  (∃ a ∈ s.acks, a.who = u ∧ a.inc = k ∧ a.empty = false) ∨
  (∃ j, (u, j) ∈ s.asks ∧ k = j + 1) ∨
  (∃ c ∈ s.certs, c.term = t ∧ c.finding = .vouch u k)

/-- Whether nobody holds anything, and nobody ever led. -/
def State.Unfounded (s : State V C) : Prop :=
  s.elections = [] ∧ ∀ v, (s.rep v).log = [] ∧ (s.rep v).disk = []

/-- The first entry of the shard's log. -/
def first (initial : List V) : Entry V C := ⟨0, .change ⟨initial, initial, []⟩⟩

/-- Nobody holds anything. Whoever `known` holds of is known to be new, and so
is whole: a replica is not, by itself, but as the scenarios of the model are. -/
def State.start (initial : List V) (known : V → Bool) : State V C :=
  { rep := fun v => { memory := if known v then .whole else .empty, vetted := known v }
    led := fun t => if t = 0 then [first initial] else [] }

/-- The incarnation of `v` is `j` at most, and `j` is no other's that a leader
may name: an empty replica skips the next one. -/
def Replica.Fresh (r : Replica V C) (j : Nat) : Prop :=
  r.inc + 2 ≤ j ∨ (r.inc < j ∧ (r.memory = .whole ∨ r.memory = .damaged))

/-- The log of the leader of `t` once it is `l`: what it had, and more. -/
def State.leads (s : State V C) (t : Nat) (l : Log V C) : State V C :=
  { s with
    led := fun t' => if t' = t then l else s.led t'
    born := fun t' i => if t' = t ∧ (s.led t).length < i then fun u => (s.rep u).inc else s.born t' i }

/-- A step of the shard. `v` is the replica that takes it. -/
inductive Step (initial : List V) (s : State V C) : State V C → Prop
  /-- It founds the shard. -/
  | found (v : V) (unfounded : s.Unfounded) (seedless : s.sown = false) :
      Step initial s (s.put v { s.rep v with
        log := [first initial], memory := .founding, healing := 0 })
  /-- It starts from a seed that every first member starts from. -/
  | sprout (v : V) (start : s.sown = true ∨ s.Unfounded) (once : (s.rep v).barred = false)
      (bare : (s.rep v).log = []) (empty : (s.rep v).memory = .empty) :
      Step initial s { s.put v { s.rep v with
        log := [first initial], disk := [first initial], role := .follower, memory := .whole
        healing := 0, verified := 0, commit := 0, vetted := true, barred := true }
        with sown := true }
  | hear (v : V) (t : Nat) (later : (s.rep v).term < t) :
      Step initial s (s.put v ((s.rep v).hears t))
  /-- It stands for election, and votes for itself. -/
  | stand (v : V) (r : Request V C) (term : r.term = (s.rep v).term + 1) (who : r.who = v)
      (inc : r.inc = (s.rep v).inc) (log : r.log = (s.rep v).log)
      (founding : r.founding = decide ((s.rep v).memory = .founding))
      (at_ : r.at_ = fun u => (s.rep u).inc)
      (named : ∀ u, r.named u ≤ (s.rep u).inc)
      (self : r.named v = (s.rep v).inc)
      (some : (s.rep v).log ≠ [])
      (regained : (s.rep v).ended ≤ ending (s.rep v).log)
      (whole : (s.rep v).memory.lost = true → r.revive = true) :
      Step initial s { s.put v { s.rep v with
        term := r.term, voted := Option.some (v, r.inc), role := .candidate, verified := 0 }
        with
        reqs := r :: s.reqs
        votes := ⟨r, v, r.inc, (s.rep v).memory.lost, (s.rep v).loss⟩ :: s.votes }
  /-- It votes for the candidate of `r`: once a term, for one at least as up to
  date as it is, and if it lost anything only in a revival. An empty one may
  vote for the one that founds the shard, and is whole then. -/
  | grant (v : V) (r : Request V C) (sent : r ∈ s.reqs)
      (term : (s.rep v).term = r.term)
      (once : (s.rep v).voted = none ∨ (s.rep v).voted = some (r.who, r.inc))
      (current : ending (s.rep v).log ≤ ending r.log) (recent : (s.rep v).ended ≤ ending r.log)
      (named : r.revive = true → r.named v = (s.rep v).inc)
      (invited : Bool)
      (invite : invited = true → r.founding = true ∧ (s.rep v).memory = .empty ∧
        r.named v = (s.rep v).inc)
      (may : (s.rep v).memory = .whole ∨ r.revive = true ∨ invited = true) :
      Step initial s { s.put v { s.rep v with
        voted := some (r.who, r.inc)
        memory := if invited then .whole else (s.rep v).memory
        healing := if invited then 0 else (s.rep v).healing
        vetted := (s.rep v).vetted || invited } with
        votes := ⟨r, v, (s.rep v).inc, (s.rep v).memory.lost && !invited, (s.rep v).loss⟩ ::
          s.votes }
  /-- The votes `bs` elect it. It appends `back`, writes that it takes back, and
  a blank entry. -/
  | elect (v : V) (r : Request V C) (bs : List (Vote V C)) (back : Log V C)
      (writes : ∀ e ∈ back, e.term = r.term ∧ ∃ c, e.payload = .command c)
      (sent : r ∈ s.reqs) (who : r.who = v)
      (role : (s.rep v).role = .candidate) (term : (s.rep v).term = r.term)
      (inc : (s.rep v).inc = r.inc) (cast : ∀ b ∈ bs, b ∈ s.votes) (won : Elects r bs) :
      Step initial s { (s.put v { s.rep v with
        role := .leader, healing := 0
        log := (s.rep v).log ++ (back ++ [⟨r.term, .blank⟩]) }).leads r.term
          ((s.rep v).log ++ (back ++ [⟨r.term, .blank⟩])) with
        elections := ⟨r, bs, back⟩ :: s.elections }
  /-- The leader appends an entry. A change of the members goes from the new
  members of the last one, which is committed, and so is an entry of its own
  term. -/
  | extend (v : V) (e : Entry V C) (role : (s.rep v).role = .leader)
      (term : e.term = (s.rep v).term)
      (change : ∀ m, e.payload = .change m →
        m.old = (members (s.rep v).log).new ∧ m.new ≠ [] ∧
        lastTerm ((s.rep v).log.take (s.rep v).commit) = (s.rep v).term ∧
        (∀ p x q, (s.rep v).log = p ++ [x] ++ q → x.isChange = true →
          p.length < (s.rep v).commit)) :
      Step initial s ((s.put v { s.rep v with log := (s.rep v).log ++ [e] }).leads e.term
        ((s.rep v).log ++ [e]))
  /-- The leader sends its log up to `n`. It sends nothing while it founds the
  shard, and no piece that ends among the writes it took back. -/
  | send (v : V) (m : Append V C) (n : Nat) (role : (s.rep v).role = .leader)
      (founded : (s.rep v).memory ≠ .founding) (term : m.term = (s.rep v).term)
      (pos : 0 < n) (prev : m.prev ≤ n) (long : n ≤ (s.rep v).log.length)
      (prevTerm : m.prevTerm = lastTerm ((s.rep v).log.take m.prev))
      (entries : m.entries = ((s.rep v).log.take n).drop m.prev)
      (sealed : Sealed ((s.rep v).log.take n))
      (whole : m.whole = true → n = (s.rep v).log.length) (commit : m.commit ≤ (s.rep v).commit)
      (name : ∀ k, m.name = some k → s.Names m.term m.to k) :
      Step initial s { s with apps := m :: s.apps }
  /-- It takes what the leader of its term sent, in memory, unless that cuts
  what it knows is committed, or cuts its log and has no entry of the leader's
  own: its log would end in an earlier term than before. -/
  | take (v : V) (m : Append V C) (sent : m ∈ s.apps) (to : m.to = v)
      (term : m.term = (s.rep v).term) (prev : m.prev ≤ (s.rep v).log.length)
      (prevTerm : m.prevTerm = lastTerm ((s.rep v).log.take m.prev))
      (keeps : (graft (s.rep v).log m.prev m.entries).take (s.rep v).commit
        = (s.rep v).log.take (s.rep v).commit)
      (later : m.last = m.term ∨ (s.rep v).log <+: graft (s.rep v).log m.prev m.entries) :
      Step initial s (s.put v ((s.rep v).takes m))
  /-- It learns that the first entry of the shard is committed, as every log
  starts with it. -/
  | begin (v : V) (some : (s.rep v).log ≠ []) :
      Step initial s (s.put v { s.rep v with commit := max (s.rep v).commit 1 })
  | sync (v : V) : Step initial s (s.put v { s.rep v with disk := (s.rep v).log })
  /-- A leader that lost something learns how much of its own log its disk has to
  hold: up to an entry of its own, and if it lost everything, one by which it
  vouched for itself. -/
  | affirm (v : V) (n : Nat) (role : (s.rep v).role = .leader)
      (own : lastTerm ((s.rep v).log.take n) = (s.rep v).term) (long : n ≤ (s.rep v).log.length)
      (may : (s.rep v).memory = .damaged ∨ ∃ c ∈ s.certs, c.term = (s.rep v).term ∧
        c.finding = .vouch v (s.rep v).inc ∧ c.upto = n) :
      Step initial s (s.put v { s.rep v with healing := n })
  /-- Its disk holds what it lacked. -/
  | heal (v : V) (due : 0 < (s.rep v).healing) (long : (s.rep v).healing ≤ (s.rep v).log.length)
      (held : (s.rep v).log.take (s.rep v).healing <+: (s.rep v).disk) :
      Step initial s (s.put v { s.rep v with memory := .whole, healing := 0, vetted := true })
  /-- It led the shard that it founded. The code waits until its disk holds
  that. -/
  | settle (v : V) (founding : (s.rep v).memory = .founding) :
      Step initial s (s.put v { s.rep v with memory := .whole, healing := 0, vetted := true })
  /-- It tells the leader of its term how much of that one's log its disk
  holds; the leader itself does so too. -/
  | ack (v : V) (j : Nat) (heard : 0 < (s.rep v).verified ∨ (s.rep v).role = .leader)
      (founded : (s.rep v).memory ≠ .founding)
      (has : (s.rep v).role = .leader ∨ j ≤ (s.rep v).verified) (long : j ≤ (s.rep v).log.length)
      (held : (s.rep v).log.take j <+: (s.rep v).disk) :
      Step initial s { s with acks :=
        ⟨(s.rep v).term, v, j, (s.rep v).inc, decide ((s.rep v).memory = .empty), s.certs.length⟩
          :: s.acks }
  /-- The leader learns that a quorum holds an entry of its term. -/
  | commit (v : V) (n : Nat) (G : V → Bool) (role : (s.rep v).role = .leader)
      (own : lastTerm ((s.rep v).log.take n) = (s.rep v).term) (long : n ≤ (s.rep v).log.length)
      (quorum : (members (s.rep v).log).quorum G)
      (acked : ∀ u, G u = true → ∃ a ∈ s.acks,
        a.who = u ∧ a.term = (s.rep v).term ∧ n ≤ a.index ∧ a.empty = false) :
      Step initial s { s.put v { s.rep v with commit := max (s.rep v).commit n } with
        certs := ⟨s.certs.length, (s.rep v).term, n, .commit, G, (s.rep v).log⟩ :: s.certs }
  /-- The leader learns that an empty `u` may be whole again in incarnation
  `k`: some of every quorum hold an entry it appended since it heard of `k`. -/
  | vouch (v u : V) (k n : Nat) (B : V → Bool) (role : (s.rep v).role = .leader)
      (founded : (s.rep v).memory ≠ .founding)
      (own : lastTerm ((s.rep v).log.take n) = (s.rep v).term) (long : n ≤ (s.rep v).log.length)
      (since : k ≤ s.born (s.rep v).term n u)
      (blocks : (members (s.rep v).log).blocked B)
      (acked : ∀ w, B w = true → ∃ a ∈ s.acks,
        a.who = w ∧ a.term = (s.rep v).term ∧ n ≤ a.index ∧ a.empty = false) :
      Step initial s { s with certs :=
        ⟨s.certs.length, (s.rep v).term, n, .vouch u k, B, (s.rep v).log⟩ :: s.certs }
  /-- The leader sends a snapshot of what it knows is committed. -/
  | snap (v : V) (m : Snapshot V C) (role : (s.rep v).role = .leader)
      (founded : (s.rep v).memory ≠ .founding) (term : m.term = (s.rep v).term) (n : Nat)
      (some : 0 < n) (known : n ≤ (s.rep v).commit) (sealed : Sealed ((s.rep v).log.take n))
      (state : m.state = (s.rep v).log.take n) :
      Step initial s { s with snaps := m :: s.snaps }
  /-- It takes the snapshot, on disk. The code takes none of what it knows is
  committed. -/
  | install (v : V) (m : Snapshot V C) (sent : m ∈ s.snaps) (term : m.term = (s.rep v).term) :
      Step initial s (s.put v ((s.rep v).installs m.state))
  /-- It holds the snapshot, and learns that this much is committed. -/
  | learn (v : V) (m : Snapshot V C) (sent : m ∈ s.snaps) (term : m.term = (s.rep v).term)
      (held : m.state <+: (s.rep v).log) :
      Step initial s (s.put v { s.rep v with
        role := .follower, memory := (s.rep v).memory.following
        verified := max (s.rep v).verified m.state.length
        commit := max (s.rep v).commit m.state.length })
  /-- Its state reaches its disk before its log does. -/
  | land (v : V) (n : Nat) (sealed : Sealed ((s.rep v).log.take n)) :
      Step initial s (s.put v ((s.rep v).lands n))
  | crash (v : V) (c : Nat) (known : c ≤ (s.rep v).commit)
      (held : (s.rep v).log.take c <+: (s.rep v).disk) :
      Step initial s (s.put v ((s.rep v).restart c))
  /-- It was whole, and its disk does not hold yet that it was. -/
  | relapse (v : V) (was : Recall) (lost : was.lost = true) (whole : (s.rep v).memory = .whole) :
      Step initial s (s.put v { s.rep v with memory := was, healing := 0, barred := true })
  /-- Its disk loses entries. -/
  | damage (v : V) (n j c : Nat) (fresh : (s.rep v).inc + 2 ≤ j) (known : c ≤ (s.rep v).commit)
      (held : (s.rep v).log.take c <+: (s.rep v).disk.take n) (sealed : Sealed ((s.rep v).disk.take n)) :
      Step initial s (s.put v ((s.rep v).damaged n j c))
  /-- Its disk loses its term and its vote too, and entries. -/
  | wipe (v : V) (n j c t : Nat) (fresh : (s.rep v).inc + 2 ≤ j) (known : c ≤ (s.rep v).commit)
      (held : (s.rep v).log.take c <+: (s.rep v).disk.take n) (sealed : Sealed ((s.rep v).disk.take n))
      (term : lastTerm ((s.rep v).disk.take n) ≤ t) :
      Step initial s (s.put v ((s.rep v).wiped n j c t s.sown))
  | drop (v : V) (j : Nat) (fresh : (s.rep v).Fresh j) :
      Step initial s (s.put v ((s.rep v).drops j))
  /-- It leads no more, or gives up. -/
  | yield (v : V) : Step initial s (s.put v { s.rep v with role := .follower })
  /-- It asks whether it is still a member. -/
  | ask (v : V) : Step initial s { s with asks := (v, (s.rep v).inc) :: s.asks }

/-- What some run of a shard that `initial` founds comes to. -/
inductive Reachable (initial : List V) : State V C → Prop
  | start (known : V → Bool) : Reachable initial (State.start initial known)
  | step {s s' : State V C} : Reachable initial s → Step initial s s' → Reachable initial s'

end Raft
