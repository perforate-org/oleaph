import Dag.Held

/-!
# What is proved

For a committee of any size with `n ≥ 3f + 1` and `p ≤ f`, any number of
rounds, of leaders a round and of rounds a floor lies under a block, any
schedule of leaders, whatever `f` liars do, whatever the network loses, delays
or reorders, and whenever members drop their old blocks.

`Protocol.lean` and `Run.lean` define the words used here.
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
  rcases prefix_of_alike _ _ fun i _ _ => G.alike v w i with h | h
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

end Dag
