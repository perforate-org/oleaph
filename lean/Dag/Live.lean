import Dag.Settle
import Dag.Run

/-!
# Time, and what progress takes for granted

`Run.lean` allows a committee to do nothing at all, so nothing that is ever
decided follows from it. Here a run has no end and a clock, and this file says
all that is assumed of the network, of the timers and of the honest members'
diligence. `commits_never_end` in `Theorems.lean` rests on it.

A liar still does what it likes, and the network too until some moment that no
member knows. A member's rules are those of
`crates/replication/bft/src/dag/core.rs`.
-/

namespace Dag
variable {K : Committee} {B : Type} [DecidableEq B] (C : Content K B)

/-- How long things take, in ticks of a clock that nobody has. -/
structure Bounds where
  /-- When the network and the honest members begin to keep the bounds. -/
  calm : Nat
  /-- How long after a block was made or held by one honest member every
  honest member holds it, with all it refers to. -/
  delivery : Nat
  /-- How long a member takes to make the blocks it need not wait for. -/
  work : Nat
  /-- How long a member that is stuck waits for a round's blocks once it holds
  a quorum's: its timer, at its longest. -/
  wait : Nat
  /-- The wait outlasts what it is for. -/
  long : 2 * delivery + work < wait

/-- What happens from moment `i` to the next. -/
inductive Moves (faulty : Fin K.n → Bool) (S : Nat → State K B) (i : Nat) : State K B → Prop
  | rest : Moves faulty S i (S i)
  | step {T : State K B} (step : Step C faulty (S i) T) : Moves faulty S i T
  /-- Member `v`, too far behind to be sent every block, takes over what `w`
  had decided by some moment. The code asks `f + 1` members for it
  (`specs/dag`, `leap`). -/
  | over (v w : Fin K.n) (honest : faulty w = false) (j : Nat) (past : j ≤ i)
      (behind : ((S i).members v).decided.length ≤ ((S j).members w).decided.length) :
      Moves faulty S i ((S i).set v { (S i).members v with toLedger := ((S j).members w).toLedger })

/-- An endless run: the state at each moment, and the clock. At most `f`
members lie. -/
structure Unfolds (faulty : Fin K.n → Bool) (S : Nat → State K B) (clock : Nat → Nat) : Prop where
  few : count faulty ≤ K.f
  start : ∃ first, Start C first (S 0)
  moves : ∀ i, Moves C faulty S i (S (i + 1))
  /-- Any number of things happen in a tick. -/
  ticks : ∀ i, clock (i + 1) = clock i ∨ clock (i + 1) = clock i + 1
  passes : ∀ t, ∃ i, t ≤ clock i

/-- Block `b` is made at moment `i`. -/
def New (S : Nat → State K B) (i : Nat) (b : B) : Prop := ¬ (S i).made b ∧ (S (i + 1)).made b

/-- **The network.** What an honest member made or holds, every honest member
holds soon after, and from then on. The exception is a block of a round before
the last leader block it committed: it needs none of those to decide on. -/
def Delivers (faulty : Fin K.n → Bool) (S : Nat → State K B) (clock : Nat → Nat) (T : Bounds) :
    Prop :=
  ∀ i b, ((S i).made b ∧ faulty (C.author b) = false ∨
      ∃ w, faulty w = false ∧ b ∈ ((S i).members w).dag) →
    ∀ j, max T.calm (clock i) + T.delivery ≤ clock j → ∀ v, faulty v = false →
      b ∈ ((S j).members v).dag ∨ C.round b < ((S j).members v).last

/-- **What an honest member puts in a block** that it makes while it holds
`D`. -/
structure Built (D : List B) (b : B) : Prop where
  /-- It refers to blocks it holds. -/
  held : ∀ q ∈ C.refs b, q ∈ D
  /-- It comes after a quorum's blocks of the round before. -/
  after : ∃ r, C.round b = r + 1 ∧ Quorate C D r
  /-- It votes for each leader of the round before that it holds a block of:
  for one of its blocks, if that made more. -/
  votes : ∀ t ∈ D, leads C t = true → C.round b = C.round t + 1 →
    ∃ t' ∈ C.refs b, C.author t' = C.author t ∧ C.round t' = C.round t
  /-- If it leads, it refers to a block of the round before of everyone it
  holds one of. -/
  sweeps : leads C b = true → ∀ q ∈ D, C.round q + 1 = C.round b →
    ∃ q' ∈ C.refs b, C.author q' = C.author q ∧ C.round q' = C.round q
  /-- It claims each commit that its blocks show. -/
  claims : ∀ s : Slot, C.round b = s.round + 2 → 1 ≤ s.round → s.rank < K.ranks → ∀ t,
    shows C D s (.commit t) = true → C.claim b s.rank = some (.commit t)

/-- **What an honest member does in the end**, `v` here. -/
structure Diligent (S : Nat → State K B) (clock : Nat → Nat) (T : Bounds) (v : Fin K.n) :
    Prop where
  builds : ∀ i b, New S i b → C.author b = v → Built C ((S i).members v).dag b
  /-- It goes on past each round of which it holds a quorum's blocks: its
  timer runs out. -/
  goes_on : ∀ i r, Quorate C ((S i).members v).dag r →
    ∃ j b, i ≤ j ∧ (S j).made b ∧ C.author b = v ∧ r < C.round b
  /-- It decides what its blocks decide. -/
  decides : ∀ i k, decided C ((S i).members v).dag ((S i).members v).decided.length k ≠ .undecided →
    ∃ j, ((S i).members v).decided.length < ((S j).members v).decided.length
  /-- If it commits no leader block of a later round any more, then from some
  moment on it makes no block before it held a quorum's of the round before
  for as long as its longest wait, unless a quorum went on already
  (`Core::in_step`), -/
  waits : ∀ i, (∀ j, i ≤ j → ((S j).members v).last = ((S i).members v).last) →
    ∃ i', ∀ j, i' ≤ j → ∀ b, New S j b → C.author b = v → ∀ r, C.round b = r + 1 →
      Quorate C ((S j).members v).dag (r + 1) ∨
      ∃ h, h ≤ j ∧ clock h + T.wait ≤ clock j ∧ Quorate C ((S h).members v).dag r
  /-- and where a quorum is, it soon is too. -/
  follows : ∀ i, (∀ j, i ≤ j → ((S j).members v).last = ((S i).members v).last) →
    ∃ i', ∀ j, i' ≤ j → ∀ r, Quorate C ((S j).members v).dag r →
      ∀ h, clock j + T.work ≤ clock h → ∃ b, (S h).made b ∧ C.author b = v ∧ r ≤ C.round b

/-- **The leaders.** Again and again, the first slots of three rounds on end
have honest leaders: an anchor for every slot before them, whatever its
round is. -/
def Honest3 (K : Committee) (faulty : Fin K.n → Bool) : Prop :=
  ∀ r, ∃ q, r ≤ q ∧ ∀ i, i < 3 → faulty (K.leader (1 + (q + i)) 0) = false

/-- The leaders of `Rota`: `seats` take turns, each the first of the leaders for
three rounds on end, with the next behind it where a round has more. -/
def InTurn (K : Committee) (seats : List (Fin K.n)) : Prop :=
  ∀ r k, 1 ≤ r → seats[((r - 1) / 3 + k) % seats.length]? = some (K.leader r k)

/-- All of it. -/
structure Lively (faulty : Fin K.n → Bool) (S : Nat → State K B) (clock : Nat → Nat) (T : Bounds) :
    Prop where
  unfolds : Unfolds C faulty S clock
  delivers : Delivers C faulty S clock T
  diligent : ∀ v, faulty v = false → Diligent C S clock T v
  leaders : Honest3 K faulty
  /-- FinWhale's bound on what the fast path may do without. -/
  fast : 3 * K.f + 2 * K.p ≤ K.n + 1

end Dag
