import Raft.Protocol
import Raft.Invariant

/-!
# The rules of the fast path

In a shard whose durability is `fast`, a write is done after one round trip
(CURP). Its writer sends it to every voter at once. The leader appends it, and
answers whom it knows; the others note it, if they hold no note of a write that
clashes with it. The write is done once enough voters noted it, the leader
among them. A voter tells a candidate its notes with its vote, and a new leader
takes back every write that enough of its voters noted.

The code is `crates/replication/cft/src/core/witness.rs` and what calls it, and
the writer's part `crates/access/client/src/direct/fast.rs`. The rules are laid
over those of the consensus (`Protocol.lean`): a step here is one of those, with
what becomes of the notes, or one that touches notes and answers alone.
-/

namespace Raft

/-- What a log holds of the fast path. -/
inductive Order (W C : Type) where
  | write (w : W)
  /-- The write is not to be, if the log does not hold it before. -/
  | drop (w : W)
  | other (c : C)
  deriving DecidableEq, Repr

/-- A write that a replica noted, and in which term. -/
structure Note (W : Type) where
  write : W
  term : Nat

/-- The answer to a writer: `who`, in `inc`, holds a note of `write`, made in
`term`. -/
structure Noted (V W : Type) where
  who : V
  write : W
  term : Nat
  inc : Nat

/-- A vote with the notes that came with it. -/
structure Ballot (V W C : Type) where
  vote : Vote V (Order W C)
  held : List W
  /-- For the proofs alone: whether its term had a leader already. -/
  late : Bool

/-- The leader's answer to a writer: it appended `write`. -/
structure Offer (V W : Type) where
  who : V
  write : W
  term : Nat
  index : Nat
  /-- The voters. -/
  voters : List V
  /-- The incarnation in which each other voter acknowledged this leader. The
  writer counts what it noted in that one alone. -/
  names : V → Option Nat
  /-- For the proofs alone: how much of its log was committed. -/
  known : Nat

/-- What the writer counted. -/
structure Done (V W : Type) where
  offer : Offer V W
  holders : V → Bool

/-- A shard, and what its replicas and writers do on the fast path. -/
structure Fast (V W C : Type) where
  base : State V (Order W C)
  /-- The notes that each replica holds. -/
  pool : V → List (Note W) := fun _ => []
  noted : List (Noted V W) := []
  ballots : List (Ballot V W C) := []
  offers : List (Offer V W) := []
  dones : List (Done V W) := []
  /-- Each write sent, and for the proofs alone, what was done before. -/
  sent : List (W × List (Done V W)) := []

/-- How many of `n` voters have to note a write for it to be done: of any half
of them, more noted it than there are voters that did not. -/
def superquorum (n : Nat) : Nat := (n + n / 2) / 2 + 1

/-- Of how many of its voters a new leader takes a write back: as many of any
half of them noted it, if it is done. -/
def recovers (n : Nat) : Nat := superquorum n - n / 2

variable {V W C : Type}

/-- Whether `l` says what becomes of `w`. -/
def Settles (w : W) (l : Log V (Order W C)) : Prop :=
  ∃ e ∈ l, e.payload = .command (.write w) ∨ e.payload = .command (.drop w)

variable [DecidableEq V] [DecidableEq W]

/-- Whether `v` voted by one of `bs`, and lost nothing, and holds a note of
`w`. -/
def holds (bs : List (Ballot V W C)) (w : W) (v : V) : Bool :=
  bs.any fun b => b.vote.voter = v && !b.vote.hurt && decide (w ∈ b.held)

/-- Whether enough of the voters of `r` noted `w`. -/
def Enough (r : Request V (Order W C)) (bs : List (Ballot V W C)) (w : W) : Prop :=
  recovers (members r.log).old.length ≤ (members r.log).old.countP (holds bs w) ∨
  recovers (members r.log).new.length ≤ (members r.log).new.countP (holds bs w)

/-- The election `e`, by the ballots `bs`, takes back what it has to. -/
structure TakesBack (e : Election V (Order W C)) (bs : List (Ballot V W C)) : Prop where
  all : ∀ b ∈ e.ballots, ∃ x ∈ bs, x.vote = b
  own : ∀ x ∈ bs, x.vote ∈ e.ballots
  back : ∀ w, Enough e.req bs w → Settles w e.req.log ∨
    ∃ x ∈ e.back, x.payload = .command (.write w)
  only : ∀ x ∈ e.back, ∃ w, x.payload = .command (.write w) ∧ Enough e.req bs w ∧
    ¬ Settles w e.req.log

variable [DecidableEq C]

/-- A step of the shard. Two writes may `clash`: they do not commute. -/
inductive Fast.Step (initial : List V) (clash : W → W → Prop) (s : Fast V W C) :
    Fast V W C → Prop
  /-- The consensus takes a step, by which nobody votes or is elected. Who loses
  something may lose notes too. The leader appends no write that nobody sent. -/
  | move (b : State V (Order W C)) (p : V → List (Note W)) (step : Raft.Step initial s.base b)
      (votes : b.votes = s.base.votes) (elections : b.elections = s.base.elections)
      (fewer : ∀ v, ∀ n ∈ p v, n ∈ s.pool v)
      (same : ∀ v, (b.rep v).loss = (s.base.rep v).loss → p v = s.pool v)
      (writes : ∀ t, ∀ e ∈ b.led t, e ∈ s.base.led t ∨
        ∀ w, e.payload = .command (.write w) → ∃ d, (w, d) ∈ s.sent) :
      Fast.Step initial clash s { s with base := b, pool := p }
  /-- A replica votes, and tells its notes. -/
  | vote (b : State V (Order W C)) (x : Vote V (Order W C)) (late : Bool)
      (step : Raft.Step initial s.base b) (votes : b.votes = x :: s.base.votes)
      (elections : b.elections = s.base.elections) (led : b.led = s.base.led)
      (is : late = true ↔ s.base.Led x.req.term) :
      Fast.Step initial clash s { s with
        base := b, ballots := ⟨x, (s.pool x.voter).map (·.write), late⟩ :: s.ballots }
  /-- The ballots `bs` elect a leader, which takes back what they tell of. -/
  | elect (b : State V (Order W C)) (e : Election V (Order W C)) (bs : List (Ballot V W C))
      (step : Raft.Step initial s.base b) (votes : b.votes = s.base.votes)
      (elections : b.elections = e :: s.base.elections)
      (cast : ∀ x ∈ bs, x ∈ s.ballots) (takes : TakesBack e bs) :
      Fast.Step initial clash s { s with base := b }
  /-- A writer sends a new write. -/
  | send (w : W) (new : ∀ d, (w, d) ∉ s.sent) :
      Fast.Step initial clash s { s with sent := (w, s.dones) :: s.sent }
  /-- A replica notes a write, on its disk, and tells the writer. -/
  | note (v : V) (w : W) (sent : ∃ d, (w, d) ∈ s.sent) (role : (s.base.rep v).role ≠ .leader)
      (free : ∀ n ∈ s.pool v, ¬ clash n.write w) :
      Fast.Step initial clash s { s with
        pool := fun u => if u = v then ⟨w, (s.base.rep v).term⟩ :: s.pool v else s.pool u
        noted := ⟨v, w, (s.base.rep v).term, (s.base.rep v).inc⟩ :: s.noted }
  /-- It tells the writer again. -/
  | tell (v : V) (n : Note W) (held : n ∈ s.pool v) :
      Fast.Step initial clash s { s with
        noted := ⟨v, n.write, n.term, (s.base.rep v).inc⟩ :: s.noted }
  /-- The leader notes a write that it appended, whatever that clashes with, once
  its disk holds the entry. -/
  | record (v : V) (w : W) (sent : ∃ d, (w, d) ∈ s.sent) (role : (s.base.rep v).role = .leader)
      (k : Nat) (own : lastTerm ((s.base.rep v).log.take k) = (s.base.rep v).term)
      (held : (s.base.rep v).log.take k <+: (s.base.rep v).disk) :
      Fast.Step initial clash s { s with
        pool := fun u => if u = v then ⟨w, (s.base.rep v).term⟩ :: s.pool v else s.pool u }
  /-- A replica forgets a note once its disk holds, committed, what became of the
  write, or the blank of a leader after the term of the note. It learned so from
  the leader of `t`. -/
  | forget (v : V) (n : Note W) (p : List (Note W)) (k t : Nat)
      (known : k ≤ (s.base.rep v).commit)
      (held : (s.base.rep v).log.take k <+: (s.base.rep v).disk)
      (led : s.base.Led t) (since : n.term ≤ t) (term : t ≤ (s.base.rep v).term)
      (from_ : (s.base.rep v).log.take k <+: s.base.led t)
      (settled : Settles n.write ((s.base.rep v).log.take k) ∨
        ∃ e ∈ (s.base.rep v).log.take k, e.payload = .blank ∧ n.term < e.term)
      (fewer : ∀ x ∈ p, x ∈ s.pool v) (rest : ∀ x ∈ s.pool v, x ∈ p ∨ x = n) :
      Fast.Step initial clash s { s with pool := fun u => if u = v then p else s.pool u }
  /-- The leader answers the writer of an entry of its term, once its disk holds
  it, an entry of its term is committed, and so is the last change of members,
  which leaves one set of voters. -/
  | offer (o : Offer V W) (p : Log V (Order W C))
      (role : (s.base.rep o.who).role = .leader) (term : o.term = (s.base.rep o.who).term)
      (entry : (s.base.rep o.who).log.take o.index = p ++ [⟨o.term, .command (.write o.write)⟩])
      (undropped : ∀ e ∈ p, e.payload ≠ .command (.drop o.write))
      (held : ∃ a ∈ s.base.acks, a.empty = false ∧ a.who = o.who ∧ a.term = o.term ∧
        a.index = o.index)
      (known : o.known = (s.base.rep o.who).commit)
      (began : lastTerm ((s.base.rep o.who).log.take o.known) = o.term)
      (old : (members (s.base.rep o.who).log).old = o.voters)
      (new : (members (s.base.rep o.who).log).new = o.voters)
      (calm : ∀ p x q, (s.base.rep o.who).log = p ++ [x] ++ q → x.isChange = true →
        p.length < o.known)
      (names : ∀ u k, o.names u = some k → u ≠ o.who ∧
        (∃ a ∈ s.base.acks, a.empty = false ∧ a.who = u ∧ a.term = o.term ∧ a.inc = k) ∧
        ∀ m ∈ s.base.apps, m.to = u → m.term = o.term → ∀ j, m.name = some j → j ≤ k) :
      Fast.Step initial clash s { s with offers := o :: s.offers }
  /-- The writer finds that its write is done. -/
  | finish (d : Done V W) (offer : d.offer ∈ s.offers)
      (noted : ∀ u, d.holders u = true → ∃ k, d.offer.names u = some k ∧
        ⟨u, d.offer.write, d.offer.term, k⟩ ∈ s.noted)
      (enough : superquorum d.offer.voters.length ≤
        d.offer.voters.countP fun u => decide (u = d.offer.who) || d.holders u) :
      Fast.Step initial clash s { s with dones := d :: s.dones }

/-- What some run of a shard comes to. -/
inductive Fast.Reachable (initial : List V) (clash : W → W → Prop) : Fast V W C → Prop
  | start (known : V → Bool) : Fast.Reachable initial clash { base := State.start initial known }
  | step {s s' : Fast V W C} : Fast.Reachable initial clash s → Fast.Step initial clash s s' →
      Fast.Reachable initial clash s'

end Raft
