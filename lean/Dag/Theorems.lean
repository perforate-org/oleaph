import Dag.Handover
import Dag.Turns

/-!
# What is proved

## Of one committee

For a committee of any size with `n ≥ 3f + 1` and `p ≤ f`, any number of
rounds, of leaders a round and of rounds a floor lies under a block, any
schedule of leaders, whatever `f` liars do, whatever the network loses, delays
or reorders, and whenever members drop their old blocks.

`Protocol.lean`, `Run.lean` and `Epochs.lean` define the words used here.
-/

namespace Dag
variable {K : Committee} {B : Type} [DecidableEq B] {C : Content K B}
variable {faulty : Fin K.n → Bool} {S T : State K B}

--= docs/bft.md#byzantine-fault-tolerant-spaces
--# With `3f + 1` members, the data stays correct
--= docs/apps.md#install-an-app
--# all switch at the same height
--= docs/architecture.md#consensus
--# With `3f + 1` members, the shard stays correct even if `f` of them fail or
--# lie.
--= docs/cluster.md#spaces
--# the data stays correct even if fewer than a third of them fail or lie
/-- Two members never decide the slots differently: of what one decided at one
time and another at that time or later, one list begins with the other.
(`agreement` in `dag.qnt`.) -/
theorem agreement (run : Run C faulty S) (on : Steps C faulty S T) (v w : Fin K.n) :
    (S.members v).decided <+: (T.members w).decided ∨
      (T.members w).decided <+: (S.members v).decided := by
  have G := on.good run.good
  have own := (on.grows v).1
  rcases (G.held v).alike G.world (G.held w) with h | h
  · exact .inl (own.trans h)
  · exact List.prefix_or_prefix_of_prefix own h

/-- Nor do they commit different sub-DAGs, or in another order.
(`ordered` in `dag.qnt`.) -/
theorem ordered (run : Run C faulty S) (on : Steps C faulty S T) (v w : Fin K.n) :
    (S.members v).subdags <+: (T.members w).subdags ∨
      (T.members w).subdags <+: (S.members v).subdags := by
  rw [(run.good.held v).subdags, ((on.good run.good).held w).subdags]
  exact (agreement run on v w).imp subdagsOf_prefix subdagsOf_prefix

/-- Once `n - p` members' blocks vote for a leader block, whoever holds them,
each member that decides the slot commits that block.
(`votesBind` in `dag.qnt`.) -/
theorem votes_bind (run : Run C faulty S) {E : List B} (made : ∀ x ∈ E, S.made x) {i : Nat}
    {t : B} (slot : inSlot C (slotAt K i) t = true)
    (enough : K.fastQuorum ≤ tally C E (votes C t)) (v : Fin K.n) {d : Decision B}
    (h : (S.members v).decided[i]? = some d) : d = .commit t := by
  obtain ⟨hd, D, k, V, rfl⟩ := (run.good.held v).backed i d h
  exact (firm_binds run.good.world V (Nat.le_refl _) (.fast t E made slot enough) k).resolve_right hd

/-- What a member decided and committed stands. -/
theorem stands (on : Steps C faulty S T) (v : Fin K.n) :
    (S.members v).decided <+: (T.members v).decided ∧
      (S.members v).subdags <+: (T.members v).subdags :=
  on.grows v

/-!
## That it goes on

For a committee of any size with `n ≥ 3f + 2p - 1` besides, whatever `f` liars
do for ever, if the network is calm from some moment on that nobody knows. What
that asks of the network, the timers and the honest members, `Lively` in
`Live.lean` says in full.
-/

variable {R : Nat → State K B} {clock : Nat → Nat} {time : Bounds}

--= docs/bft.md#byzantine-fault-tolerant-spaces
--# available even if up to `f` of them stop, lie or sign two different things
/-- The committee never comes to a halt: each honest member commits a leader
block of a later round than any that one may name. -/
theorem commits_never_end (lively : Lively C faulty R clock time) (r : Nat) {v : Fin K.n}
    (honest : faulty v = false) :
    ∃ i b, r < C.round b ∧ Decision.commit b ∈ ((R i).members v).decided := by
  obtain ⟨i, hi⟩ := lively.commits (r + 1) v honest
  have H := (lively.unfolds.good i).held v
  rcases lastOf_mem (C := C) ((R i).members v).decided 0 with h | ⟨n, b, h, hb⟩
  · rw [← H.latest] at h; omega
  · rw [← H.latest] at hb
    exact ⟨i, b, by omega, List.mem_of_getElem? h⟩

--= docs/bft.md#byzantine-fault-tolerant-spaces
--# available even if up to `f` of them stop, lie or sign two different things
/-- Every slot is decided in the end: from some moment on, each honest member
has decided it, all alike and for good. -/
theorem every_slot_is_decided (lively : Lively C faulty R clock time) (s : Nat) :
    ∃ i d, ∀ j, i ≤ j → ∀ v, faulty v = false → ((R j).members v).decided[s]? = some d := by
  have U := lively.unfolds
  obtain ⟨i, long⟩ := in_the_end (P := fun v j => s < ((R j).members v).decided.length)
    fun v hv => by
      obtain ⟨i, hi⟩ := lively.commits (s + 2) v hv
      refine ⟨i, fun j hj => ?_⟩
      have := U.last_le hj v
      have := ((U.good j).held v).ahead
      apply Classical.byContradiction
      intro no
      have := Nat.div_le_self ((R j).members v).decided.length K.ranks
      simp only [slotAt] at *
      omega
  obtain ⟨w, hw⟩ := lively.someone
  have first := long i (Nat.le_refl _) w hw
  refine ⟨i, ((R i).members w).decided[s], fun j hj v hv => ?_⟩
  have G := U.good j
  have ours := long j hj v hv
  have old := ((U.good i).held w).mono fun b hb => U.made hj hb
  rcases old.alike G.world (G.held v) with ⟨M, h⟩ | ⟨M, h⟩
  · rw [← h, List.getElem?_append_left first, List.getElem?_eq_getElem first]
  · rw [List.getElem?_eq_getElem ours, Option.some.injEq]
    simp only [← h]
    rw [List.getElem_append_left ours]

/-- Leaders that take turns as `Rota` has them will do for both, if more than
`f` of them do: whoever lies, honest ones lead three rounds on end again and
again. -/
theorem turns_are_honest {seats : List (Fin K.n)} (turns : InTurn K seats) (once : seats.Nodup)
    (few : count faulty ≤ K.f) (many : K.f < seats.length) : Honest3 K faulty :=
  turns.honest once few many

/-!
## Of a shard, whose committees follow one another

For any number of epochs, committees of any size, any nodes in their seats and
any rule for when an epoch ends, whatever the loose seats of each do, at most
`f` of them, and however far behind a node is. A thief may have any key of an
ended epoch that was not erased, once more than `f` of its members went on and
the checks that nodes made there lapsed.
-/

namespace Shard
variable {Node : Type} [DecidableEq Node] {H : Shard Node B} {S T : Course Node B}

--= docs/bft.md#byzantine-fault-tolerant-spaces
--# With `3f + 1` members, the data stays correct
--= docs/architecture.md#consensus
--# With `3f + 1` members, the shard stays correct even if `f` of them fail or
--# lie.
--= docs/cluster.md#spaces
--# the data stays correct even if fewer than a third of them fail or lie
/-- What two nodes say was committed since the shard's start never differs: of
what one committed by one time and another by that time or later, one list
begins with the other, whatever epochs they are in. -/
theorem one_ledger (run : H.Steps H.start S) (on : H.Steps S T) (n m : Node) :
    (S.nodes n).ledger <+: (T.nodes m).ledger ∨
      (T.nodes m).ledger <+: (S.nodes n).ledger := by
  have G := run.sane start_sane
  have own := on.stands G n
  rcases (on.sane G).alike n m with h | h
  · exact .inl (own.trans h)
  · exact List.prefix_or_prefix_of_prefix own h

/-- No node takes back what it said was committed, also when it takes a state
over or goes on to another epoch. -/
theorem ledger_stands (run : H.Steps H.start S) (on : H.Steps S T) (n : Node) :
    (S.nodes n).ledger <+: (T.nodes n).ledger :=
  on.stands (run.sane start_sane) n

/-- Nobody is ever shown two ends of an epoch that some node was in, whoever
has the keys of it since. (`oneLine` in `tenure.qnt`.) -/
theorem one_end (run : H.Steps H.start S) {n : Node} {e : Epoch B}
    (was : e <+: (S.nodes n).epoch) {l l' : Ledger B}
    (shown : H.Vouched S e l) (shown' : H.Vouched S e l')
    (over : H.ended e l.subdags = true) (over' : H.ended e l'.subdags = true) :
    l.subdags = l'.subdags := by
  have G := run.sane start_sane
  have few := ((G.way n).before was).few
  exact same_end (G.world _ few) (G.vouched few shown) (G.vouched few shown') over over'

/-!
## That its committees change

If the committee of an epoch is asked to change, it does, whatever its `f`
liars do and however late the blocks of an honest member come. What that takes
of the network and the nodes, `Attends` in `Onward.lean` says in full, with
`Consent.lean` and `Live.lean`.
-/

variable {R : Nat → Course Node B} {clock : Nat → Nat} {up : Node → Prop} {Key Change : Type}

--= docs/bft.md#replacing-members-automatically
--# It completes even if up to `f` members stop or lie, as long as the
--# others can reach each other in time.
/-- A change of the committee completes: once all nodes that are `up` came to an
epoch whose committee is to change, that ends, and all of them go on to the
one after it, from the same end. -/
theorem changes_complete (goes : H.Goes R clock)
    (seated : ∀ e v, H.loose e v = false → up (H.seat e v)) {e : Epoch B}
    {N : Renewal (H.committee e) B Key Change} (came : ∀ n, up n → ∃ i, Reached R e i n)
    (attends : H.Attends R clock up e N) :
    ∃ L, H.ended e L = true ∧
      ∀ n, up n → ∃ i, ∀ j, i ≤ j → e ++ [L] <+: ((R j).nodes n).epoch := by
  obtain ⟨L, ended, all⟩ := goes.next seated came attends
  exact ⟨L, ended, fun n hn => (all n hn).imp fun _ r _ hj => r.trans (goes.onward hj n)⟩

/-- And so again and again, however often each committee is asked to. -/
theorem changes_never_end (goes : H.Goes R clock)
    (seated : ∀ e v, H.loose e v = false → up (H.seat e v))
    (attends : ∀ e, (∀ n, up n → ∃ i, Reached R e i n) →
      ∃ N : Renewal (H.committee e) B Key Change, H.Attends R clock up e N) (k : Nat) :
    ∃ e : Epoch B, e.length = k ∧ ∀ n, up n → ∃ i, Reached R e i n := by
  induction k with
  | zero => exact ⟨[], rfl, fun _ _ => ⟨0, List.nil_prefix⟩⟩
  | succ k ih =>
    obtain ⟨e, rfl, came⟩ := ih
    obtain ⟨N, a⟩ := attends e came
    obtain ⟨L, _, all⟩ := goes.next seated came a
    exact ⟨e ++ [L], by simp, all⟩

end Shard
end Dag
