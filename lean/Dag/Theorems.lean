import Dag.Line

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

end Shard
end Dag
