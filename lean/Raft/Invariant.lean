import Raft.Logs

/-!
# What holds in every state

The heart of it is `World.safe`: whatever a leader found out, by acknowledgements
of its term, holds of the log of every leader of a later term. The rest is what
it takes to keep that so.

An incarnation is the only clock here. `Request.at_` has the incarnation of
each replica when a candidate stood, `State.born` when a leader appended an
entry, and any two of these are in order for all replicas at once.
-/

namespace Raft
variable {V C : Type} [DecidableEq V]

namespace State
variable (s : State V C)

/-- Some leader was elected in `t`. -/
def Led (t : Nat) : Prop := ∃ e ∈ s.elections, e.req.term = t

/-- The leader of `t` appended its `i`-th entry itself. -/
def Own (t i : Nat) : Prop :=
  0 < t ∧ i ≤ (s.led t).length ∧ lastTerm ((s.led t).take i) = t

/-- The candidate of `q` may still win. -/
def Live (q : Request V C) : Prop :=
  (s.rep q.who).role = .candidate ∧ (s.rep q.who).term = q.term ∧ (s.rep q.who).inc = q.inc

/-- It never won and never will. -/
def Dead (q : Request V C) : Prop := ¬ s.Live q ∧ ∀ e ∈ s.elections, e.req ≠ q

/-- What `c` found holds of a leader elected by `q`. -/
def Safe (c : Cert V C) (q : Request V C) : Prop :=
  match c.finding with
  | .commit => (s.led c.term).take c.upto <+: q.log
  | .vouch u k => k ≤ q.at_ u

/-- One of the first `no` certificates, of term `t` at most, keeps `q` from
winning. -/
def Doomed (q : Request V C) (t no : Nat) : Prop :=
  ∃ c ∈ s.certs, c.no < no ∧ c.term ≤ t ∧ c.term < q.term ∧ ¬ s.Safe c q

/-- The leader of `t` vouched for `u` in `k`, by an entry up to `last`. -/
def Vouched (t last : Nat) (u : V) (k : Nat) : Prop :=
  ∃ c ∈ s.certs, c.term = t ∧ c.finding = .vouch u k ∧ c.upto ≤ last

/-- `l` is committed. The first entry of the shard always is. -/
def Committed (l : Log V C) : Prop :=
  l <+: s.led 0 ∨ ∃ c ∈ s.certs, c.finding = .commit ∧ l <+: (s.led c.term).take c.upto

/-- If `l` ends in an entry of term `t`, leaders up to that term found out that
it is committed. A replica whose disk lost its term may know more. -/
def Settled (t : Nat) (l : Log V C) : Prop :=
  0 < t → lastTerm l = t → ∃ c ∈ s.certs, c.finding = .commit ∧ c.term ≤ t ∧
    l <+: (s.led c.term).take c.upto

/-- Each change of members in `l` but the last was committed before the next,
by one of the first `no` certificates. -/
def Chain (no : Nat) (l : Log V C) : Prop :=
  ∀ p x q y, p ++ [x] ++ q ++ [y] <+: l → x.isChange = true → y.isChange = true →
    ∃ c ∈ s.certs, c.no < no ∧ c.finding = .commit ∧ c.term ≤ y.term ∧
      p ++ [x] <+: (s.led c.term).take c.upto

end State

/-- Whether the log of `r`, or the one it dropped, is as up to date as `m`. -/
def Replica.Past (r : Replica V C) (m : Mark) : Prop :=
  (m ≤ ending r.log ∧ m ≤ ending r.disk) ∨ m ≤ r.ended

/-- What lets `v` be whole once its disk holds the first `n` entries of the
leader of `t`. -/
structure Mends (s : State V C) (v : V) (r : Replica V C) (t n : Nat) : Prop where
  own : s.Own t n
  term : t ≤ r.term
  log : (s.led t).take n <+: r.log
  acks : ∀ a ∈ s.acks, a.empty = false → a.who = v → a.inc < r.loss → a.term = t → a.index ≤ n
  vetted : r.vetted = true →
    ∀ a ∈ s.acks, a.empty = false → a.who = v → a.inc < r.loss → a.term ≤ t
  votes : r.vetted = true → ∀ b ∈ s.votes, b.voter = v → b.inc < r.life →
    b.req.term ≤ t ∨ s.Doomed b.req r.term s.certs.length ∨ s.Dead b.req
  vouched : r.vetted = false → ∃ k, r.life ≤ k ∧ s.Vouched t n v k

/-- What holds of what the replica `v`, which is `r`, holds and does. -/
structure Shape (s : State V C) (v : V) (r : Replica V C) : Prop where
  log : Fits s.led r.log
  disk : Fits s.led r.disk
  logTerm : lastTerm r.log ≤ r.term
  diskTerm : lastTerm r.disk ≤ r.term
  endedTerm : r.ended.term ≤ r.term
  logFirst : r.log ≠ [] → (s.led 0) <+: r.log
  diskFirst : r.disk ≠ [] → (s.led 0) <+: r.disk
  lead : r.role = .leader → r.log = s.led r.term ∧
    ∃ e ∈ s.elections, e.req.term = r.term ∧ e.req.who = v ∧ r.loss ≤ e.req.at_ v
  stood : r.role = .candidate →
    ∃ q ∈ s.reqs, q.who = v ∧ q.term = r.term ∧ q.inc = r.inc ∧ q.log = r.log
  verified : 0 < r.verified → s.Led r.term ∧ r.log ≠ [] ∧ r.log.take r.verified <+: s.led r.term
  commitLe : r.commit ≤ r.log.length
  commit : 0 < r.commit → s.Committed (r.log.take r.commit)
  settled : r.role = .leader → s.Settled r.term (r.log.take r.commit)

/-- What holds of the replica `v`, which is `r`, and of what it sent. -/
structure Local (s : State V C) (v : V) (r : Replica V C) : Prop extends Shape s v r where
  life : r.life ≤ r.loss
  loss : r.loss ≤ r.inc
  sound : r.memory = .whole ∨ r.memory = .damaged → r.vetted = true
  -- Of what it sent, and what was sent to it.
  reqAt : ∀ q ∈ s.reqs, q.at_ v ≤ r.inc
  reqTerm : ∀ q ∈ s.reqs, q.who = v → q.inc = r.inc → q.term ≤ r.term
  born : ∀ t i, s.born t i v ≤ r.inc
  voteInc : ∀ b ∈ s.votes, b.voter = v → b.inc ≤ r.inc
  vote : ∀ b ∈ s.votes, b.voter = v → r.life ≤ b.inc →
    b.req.term ≤ r.term ∧ (b.req.term = r.term → r.voted = some (b.req.who, b.req.inc))
  ackInc : ∀ a ∈ s.acks, a.empty = false → a.who = v → a.inc ≤ r.inc
  ackLoss : ∀ a ∈ s.acks, a.empty = false → a.who = v → a.inc < r.loss → a.inc + 2 ≤ r.loss
  ackLife : ∀ a ∈ s.acks, a.empty = false → a.who = v → r.life ≤ a.inc → r.vetted = true
  name : ∀ m ∈ s.apps, m.to = v → ∀ k, m.name = some k → k ≤ r.inc + 1 ∧
    (m.whole = true → r.inc = k →
      r.vetted = true ∨ s.Vouched m.term (m.prev + m.entries.length) v k)
  asked : ∀ j, (v, j) ∈ s.asks → j ≤ r.inc ∧ (r.inc = j + 1 → r.vetted = true)
  -- What it remembers.
  ackTerm : r.vetted = true → ∀ a ∈ s.acks, a.empty = false → a.who = v → a.term ≤ r.term
  past : ∀ a ∈ s.acks, a.empty = false → a.who = v →
    s.Own a.term a.index → (r.memory = .whole ∨ r.loss ≤ a.inc) → r.Past ⟨a.term, a.index⟩
  old : r.vetted = true → ∀ b ∈ s.votes, b.voter = v → b.inc < r.life →
    b.req.term < r.term ∨ (b.req.term ≤ r.term ∧ r.memory ≠ .whole) ∨ r.Past ⟨b.req.term, 0⟩ ∨
      s.Doomed b.req r.term s.certs.length ∨ s.Dead b.req
  mends : 0 < r.healing → ∃ t, Mends s v r t r.healing
  clean : r.memory = .founding ∨ (s.sown = true ∧ r.barred = false ∧ r.memory = .empty) →
    (∀ a ∈ s.acks, a.empty = false → a.who ≠ v) ∧ ∀ q ∈ s.reqs, q.at_ v < r.life → s.Dead q
  bare : r.memory = .founding → r.log = [] → r.disk = []
  founds : r.memory = .founding → r.log ≠ [] →
    s.sown = false ∧ s.apps = [] ∧ s.snaps = [] ∧ s.certs = [] ∧
    (∀ a ∈ s.acks, a.empty = true) ∧ ∀ q ∈ s.reqs, s.Dead q ∨ q.term ≤ r.term

/-- What holds of a request for votes. -/
structure Asked (s : State V C) (q : Request V C) : Prop where
  term : lastTerm q.log < q.term
  log : Fits s.led q.log
  first : (s.led 0) <+: q.log
  self : q.at_ q.who = q.inc
  named : ∀ u, q.named u ≤ q.at_ u
  born : ∀ p e, p ++ [e] <+: q.log → ∀ u, s.born e.term (p.length + 1) u ≤ q.at_ u
  order : ∀ t i, 0 < i → i ≤ (s.led t).length →
    (∀ u, q.at_ u ≤ s.born t i u) ∨ (∀ u, s.born t i u ≤ q.at_ u)

/-- What holds of a vote. -/
structure Cast (s : State V C) (b : Vote V C) : Prop where
  req : b.req ∈ s.reqs
  at_ : b.req.at_ b.voter ≤ b.inc
  named : b.req.revive = true → b.req.named b.voter = b.inc
  sound : b.req.revive = false → b.hurt = false

/-- What holds of an acknowledgement that counts. -/
structure Told (s : State V C) (a : Ack V) : Prop where
  led : s.Led a.term
  index : a.index ≤ (s.led a.term).length
  no : a.no ≤ s.certs.length
  won : ∀ e ∈ s.elections, e.req.term = a.term → e.req.at_ a.who ≤ a.inc
  born : ∀ i, 0 < i → i ≤ a.index → s.born a.term i a.who ≤ a.inc

/-- What holds of an append. -/
structure Sent (s : State V C) (m : Append V C) : Prop where
  led : s.Led m.term
  pos : 0 < m.prev + m.entries.length
  long : m.prev + m.entries.length ≤ (s.led m.term).length
  own : m.whole = true → s.Own m.term (m.prev + m.entries.length)
  entries : m.entries = ((s.led m.term).take (m.prev + m.entries.length)).drop m.prev
  prevTerm : m.prevTerm = lastTerm ((s.led m.term).take m.prev)
  commit : 0 < m.commit → s.Committed ((s.led m.term).take m.commit)
  settled : s.Settled m.term ((s.led m.term).take m.commit)
  short : m.commit ≤ (s.led m.term).length
  acks : m.whole = true → ∀ k, m.name = some k → ∀ a ∈ s.acks, a.empty = false → a.who = m.to → a.term = m.term →
    a.inc + 1 < k → a.index ≤ m.prev + m.entries.length

/-- What holds of what a leader found out. -/
structure Found (s : State V C) (c : Cert V C) : Prop where
  seen : c.seen <+: s.led c.term
  won : ∀ e ∈ s.elections, e.req.term = c.term → e.req.log <+: c.seen
  led : s.Led c.term
  own : s.Own c.term c.upto
  upto : c.upto ≤ c.seen.length
  chain : s.Chain c.no c.seen
  commit : c.finding = .commit → (members c.seen).quorum c.holders
  vouch : ∀ u k, c.finding = .vouch u k → k ≤ s.born c.term c.upto u ∧
    (members c.seen).blocked c.holders
  held : ∀ w, c.holders w = true → ∃ a ∈ s.acks,
    a.empty = false ∧ a.who = w ∧ a.term = c.term ∧ c.upto ≤ a.index ∧ a.no ≤ c.no

/-- What holds of an election. -/
structure Won (s : State V C) (e : Election V C) : Prop where
  req : e.req ∈ s.reqs
  cast : ∀ b ∈ e.ballots, b ∈ s.votes
  elects : Elects e.req e.ballots
  over : ¬ s.Live e.req
  log : ∃ tail, s.led e.req.term = e.req.log ++ tail ∧ tail ≠ [] ∧ ∀ x ∈ tail, x.term = e.req.term
  born : ∀ i, e.req.log.length < i → i ≤ (s.led e.req.term).length →
    ∀ u, e.req.at_ u ≤ s.born e.req.term i u

/-- What holds of the leaders' logs. -/
structure Ruled (initial : List V) (s : State V C) : Prop where
  zero : s.led 0 = [first initial]
  fits : ∀ t, Fits s.led (s.led t)
  capped : Capped s.led
  led : ∀ t, s.led t ≠ [] → t = 0 ∨ s.Led t
  firsts : ∀ t, s.led t ≠ [] → s.led 0 <+: s.led t
  chain : ∀ t, s.Chain s.certs.length (s.led t)
  links : ∀ t p e m, p ++ [e] <+: s.led t → e.payload = .change m →
    m.old ≠ [] ∧ m.new ≠ [] ∧ (p ≠ [] → m.old = (members p).new)
  one : ∀ e ∈ s.elections, ∀ e' ∈ s.elections, e.req.term = e'.req.term → e = e'

/-- What holds of a state besides `Local`. -/
structure World (initial : List V) (s : State V C) : Prop extends Ruled initial s where
  won : ∀ e ∈ s.elections, Won s e
  asked : ∀ q ∈ s.reqs, Asked s q
  key : ∀ q ∈ s.reqs, ∀ q' ∈ s.reqs, q.who = q'.who → q.term = q'.term → q.inc = q'.inc → q = q'
  order : ∀ q ∈ s.reqs, ∀ q' ∈ s.reqs, (∀ u, q.at_ u ≤ q'.at_ u) ∨ (∀ u, q'.at_ u ≤ q.at_ u)
  cast : ∀ b ∈ s.votes, Cast s b
  told : ∀ a ∈ s.acks, a.empty = false → Told s a
  sent : ∀ m ∈ s.apps, Sent s m
  snaps : ∀ m ∈ s.snaps, s.Led m.term ∧ m.state ≠ [] ∧ m.state <+: s.led m.term ∧
    s.Committed m.state
  certNo : ∀ c ∈ s.certs, c.no < s.certs.length
  found : ∀ c ∈ s.certs, Found s c
  /-- One vote a term and incarnation. -/
  same : ∀ b ∈ s.votes, ∀ b' ∈ s.votes, b.voter = b'.voter → b.req.term = b'.req.term →
    b.inc = b'.inc → b.req = b'.req
  /-- A voter that lost nothing of note votes for none but the one it voted for
  before, unless that one never wins. -/
  older : ∀ b ∈ s.votes, ∀ b' ∈ s.votes, b.voter = b'.voter → b.req.term = b'.req.term →
    b.inc < b'.inc → b'.hurt = false →
    b.req = b'.req ∨ s.Doomed b.req b.req.term s.certs.length ∨ s.Dead b.req
  /-- A candidate that a voter voted for, after it acknowledged an entry or
  before it forgot that vote, has a log as up to date, or never wins. -/
  rel : ∀ a ∈ s.acks, a.empty = false → s.Own a.term a.index → ∀ b ∈ s.votes, b.voter = a.who →
    a.term < b.req.term → (b.hurt = false ∨ b.inc ≤ a.inc) →
    Mark.mk a.term a.index ≤ ending b.req.log ∨ s.Doomed b.req a.term a.no ∨ s.Dead b.req
  /-- The one that founds the shard stands after all others gave up. -/
  invites : ∀ f ∈ s.reqs, f.founding = true →
    (∀ q ∈ s.reqs, (∃ u, q.at_ u < f.at_ u) → s.Dead q ∨ q.term < f.term) ∧
    ∀ a ∈ s.acks, a.empty = false → f.at_ a.who ≤ a.inc
  /-- While one founds the shard, no other holds anything. -/
  alone : ∀ v, (s.rep v).memory = .founding → (s.rep v).log ≠ [] →
    ∀ u, u ≠ v → (s.rep u).log = [] ∧ (s.rep u).disk = []
  /-- What a leader found out holds of every later leader. -/
  safe : ∀ c ∈ s.certs, ∀ e ∈ s.elections, c.term < e.req.term → s.Safe c e.req

structure Inv (initial : List V) (s : State V C) : Prop extends World initial s where
  each : ∀ v, Local s v (s.rep v)

end Raft
