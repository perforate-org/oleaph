import Raft.Lasts

/-!
# What is proved

For a shard of any number of replicas, with any number of terms, entries and
changes of its members, whichever replicas stop, come back, or lose their disks
or a part of them, however often, and whatever the network loses, delays,
repeats or reorders. Every replica writes to its disk before it answers
(`sync` or `fast`), and nobody told the shard to forget what is lost.

`Protocol.lean` and `Fast.lean` define the words used here.
-/

set_option linter.unusedSectionVars false

namespace Raft

section Sync
variable {V C : Type} [DecidableEq V] [DecidableEq C] {initial : List V} {s s' : State V C}

--= docs/cluster.md#when-a-disk-loses-data
--# no write that `sync` or `fast` answered is lost as long as the disks of a
--# majority hold what they held.
--= docs/cluster.md#what-a-failure-costs
--# none, however many
--= docs/cluster.md#what-a-failure-costs
--# It stays so while nodes are added and removed.
/-- **A write that was answered is never lost.** Once a leader found out that
its log up to some entry is committed, and answered the clients of it, every
leader of that term or a later one holds this at every later time, whichever
replicas crashed, lost their disks, came or went. -/
theorem never_lost (some : initial ≠ []) (r : Reachable initial s) (l : Later initial s s')
    {c : Cert V C} (hc : c ∈ s.certs) (hf : c.finding = .commit) {u : V}
    (role : (s'.rep u).role = .leader) (term : c.term ≤ (s'.rep u).term) :
    (s.led c.term).take c.upto <+: (s'.rep u).log := by
  have k := l.keeps some r
  rw [← take_of_prefix (k.2 c.term) ((r.inv some).found c hc).own.2.1]
  exact ((l.reachable r).inv some).holds (k.1 c hc) hf role term

/-- **There is one history.** What any two replicas know committed, at any two
times, is one the start of the other: no entry that one applied is another at
that place, ever. -/
theorem one_history (some : initial ≠ []) (r : Reachable initial s) (l : Later initial s s')
    (u v : V) :
    (s.rep u).log.take (s.rep u).commit <+: (s'.rep v).log.take (s'.rep v).commit ∨
    (s'.rep v).log.take (s'.rep v).commit <+: (s.rep u).log.take (s.rep u).commit := by
  have h := r.inv some
  have h' := (l.reachable r).inv some
  rcases Nat.eq_zero_or_pos (s.rep u).commit with h1 | h1
  · left; rw [h1]; exact List.nil_prefix
  rcases Nat.eq_zero_or_pos (s'.rep v).commit with h2 | h2
  · right; rw [h2]; exact List.nil_prefix
  exact h'.agree (((h.each u).commit h1).lasts some r l) ((h'.each v).commit h2)

/-- Two leaders of one term are one. -/
theorem one_leader (some : initial ≠ []) (r : Reachable initial s) {u v : V}
    (hu : (s.rep u).role = .leader) (hv : (s.rep v).role = .leader)
    (term : (s.rep u).term = (s.rep v).term) : u = v := by
  have h := r.inv some
  obtain ⟨-, e, he, h1, h2, -⟩ := (h.each u).lead hu
  obtain ⟨-, d, hd, h3, h4, -⟩ := (h.each v).lead hv
  rw [← h2, ← h4, h.one e he d hd (by omega)]

--= docs/cluster.md#durability
--# A `cft` space syncs every write to the disks of a majority before it answers.
/-- **What is answered is on the disks of a quorum**, of the members that the
leader's log named then: each of them told so, and still holds it on its disk,
unless this lost something since, or it dropped a log that went as far. -/
theorem on_disk (some : initial ≠ []) (r : Reachable initial s) {c : Cert V C} (hc : c ∈ s.certs)
    (hf : c.finding = .commit) : (members c.seen).quorum c.holders ∧
      ∀ w, c.holders w = true → ∃ a ∈ s.acks, a.who = w ∧ a.term = c.term ∧
        (a.inc < (s.rep w).loss ∨ ⟨c.term, c.upto⟩ ≤ (s.rep w).ended ∨
          (s.led c.term).take c.upto <+: (s.rep w).disk) := by
  have h := r.inv some
  have hF := h.found c hc
  refine ⟨hF.commit hf, fun w hw => ?_⟩
  obtain ⟨a, ha, h1, h2, h3, h4, -⟩ := hF.held w hw
  refine ⟨a, ha, h2, h3, ?_⟩
  rcases Nat.lt_or_ge a.inc (s.rep w).loss with h5 | h5
  · exact .inl h5
  right
  have l := h.each w
  have own : s.Own a.term a.index := by
    rw [h3]
    have h6 := (h.told a ha h1).index
    rw [h3] at h6
    refine ⟨hF.own.1, h6, Nat.le_antisymm ?_ ?_⟩
    · have := (h.fits c.term).lastTerm_mono h.capped (List.take_prefix a.index _)
      obtain ⟨x, hx, h7⟩ : ∃ x ∈ (s.led c.term).take a.index,
          x.term = lastTerm ((s.led c.term).take a.index) := by
        apply lastTerm_mem
        intro h8
        have := congrArg List.length h8
        have := hF.own.pos
        simp only [List.length_take, List.length_nil] at *; omega
      exact h7 ▸ h.capped _ _ (List.mem_of_mem_take hx)
    · have h7 : (s.led c.term).take c.upto <+: (s.led c.term).take a.index :=
        prefix_of_le (List.take_prefix _ _) (List.take_prefix _ _) (by simp; omega)
      have := ((h.fits c.term).of_prefix (List.take_prefix a.index _)).lastTerm_mono h.capped h7
      rw [hF.own.2.2] at this; exact this
  have low : Mark.mk c.term c.upto ≤ ⟨a.term, a.index⟩ := .inr ⟨h3.symm, h4⟩
  rcases l.past a ha h1 h2 own (.inr h5) with ⟨-, h6⟩ | h6
  · right
    have h6 := Mark.trans low h6
    simp only [Mark.le_def, ending_term, ending_index] at h6
    have pos := hF.own.1
    have hn : (s.rep w).disk ≠ [] := by
      rintro h7; rw [h7] at h6; simp at h6; omega
    have h7 := l.disk.last hn
    rcases h6 with h6 | ⟨h6, h8⟩
    · obtain ⟨e, he, h9⟩ := h.led_of_last l.disk (by omega)
      have h10 := h.safe c hc e he (by omega)
      unfold State.Safe at h10
      rw [hf] at h10
      exact h10.trans (h.holds_won he l.disk h9.symm).1
    · rw [← h6] at h7
      exact prefix_of_le (List.take_prefix _ _) h7 (by simp; omega)
  · exact .inl (Mark.trans low h6)

/-- An append that would cut what `v` knows is committed shows it: it ends within
that, in an entry of a later term than the last of it. The code no longer has
the entries that its snapshot covers, and has to tell by this. -/
theorem shows (some : initial ≠ []) (r : Reachable initial s) {v : V} {m : Append V C} (sent : m ∈ s.apps)
    (term : m.term = (s.rep v).term) (prev : m.prev ≤ (s.rep v).log.length)
    (prevTerm : m.prevTerm = lastTerm ((s.rep v).log.take m.prev))
    (within : m.prev + m.entries.length ≤ (s.rep v).commit)
    (old : m.term ≤ lastTerm ((s.rep v).log.take (s.rep v).commit)) :
    graft (s.rep v).log m.prev m.entries = (s.rep v).log := by
  have h := r.inv some
  have l := h.each v
  have M := h.sent m sent
  have pos := M.own.pos
  have hc := l.commitLe
  rw [graft_sent h.toWorld l.toShape M term prev prevTerm]
  refine ite_eq_left ?_
  have hf := l.log.of_prefix (List.take_prefix (s.rep v).commit _)
  have ne : (s.rep v).log.take (s.rep v).commit ≠ [] := by
    intro h1; have := congrArg List.length h1; simp only [List.length_take, List.length_nil] at this; omega
  have h1 := l.log.lastTerm_mono h.capped (List.take_prefix (s.rep v).commit _)
  have h2 := l.logTerm
  have h3 := hf.last ne
  rw [show lastTerm ((s.rep v).log.take (s.rep v).commit) = (s.rep v).term by omega] at h3
  exact (prefix_of_le (List.take_prefix _ _) h3 (by simp; omega)).trans (List.take_prefix _ _)

end Sync

/-! ## The fast path

A write is done here once enough replicas noted it, before any follower has it
in its log. -/

section Fast
variable {V W C : Type} [DecidableEq V] [DecidableEq W] [DecidableEq C] {initial : List V}
  {clash : W → W → Prop} {s : Fast V W C} {d : Done V W}

--= docs/cluster.md#when-a-disk-loses-data
--# no write that `sync` or `fast` answered is lost as long as the disks of a
--# majority hold what they held.
--= docs/cluster.md#what-a-failure-costs
--# none, however many
--= docs/cluster.md#what-a-failure-costs
--# It stays so while nodes are added and removed.
--= docs/cluster.md#durability
--# as safe as `sync`
/-- **A write done on the fast path is never lost.** Every leader of the term it
was done in or of a later one holds it, whichever replicas crashed, lost their
disks, came or went; and never after an entry that drops it. -/
theorem fast_never_lost (some : initial ≠ []) (r : Fast.Reachable initial clash s)
    (hd : d ∈ s.dones) {u : V} (role : (s.base.rep u).role = .leader)
    (term : d.offer.term ≤ (s.base.rep u).term) :
    ∃ p e q, (s.base.rep u).log = p ++ e :: q ∧ e.payload = .command (.write d.offer.write) ∧
      ∀ x ∈ p, x.payload ≠ .command (.drop d.offer.write) := by
  have i := r.inv some
  obtain ⟨h1, h2, -, -⟩ := i.inv.leads u role
  rw [h1]
  obtain ⟨h3, h4⟩ := i.leads hd h2 term
  obtain ⟨p, e, q, h5, h6, h7⟩ := h3.first
  refine ⟨p, e, q, h5, h6, fun x hx hdrop => h7 ?_⟩
  obtain ⟨a, b, rfl⟩ := List.append_of_mem hx
  exact (h4 a x (b ++ e :: q) (by rw [h5]; simp) (.inl hdrop)).of_prefix (List.prefix_append _ _)

/-- **Nor is it overtaken.** Whatever a replica knows committed, a write that
clashes with it, and was sent once it was done, comes after it. -/
theorem fast_in_order (some : initial ≠ []) (r : Fast.Reachable initial clash s) {w : W}
    {ds : List (Done V W)} (sent : (w, ds) ∈ s.sent) (hd : d ∈ ds)
    (clashes : clash d.offer.write w) (v : V) {p q : Log V (Order W C)} {e : Entry V (Order W C)}
    (known : (s.base.rep v).log.take (s.base.rep v).commit = p ++ e :: q)
    (is : e.payload = .command (.write w)) :
    ∃ x ∈ p, x.payload = .command (.write d.offer.write) := by
  have i := r.inv some
  have h := i.inv
  have hd' := hd
  have hd : d ∈ s.dones := (i.fair.before w ds sent d hd).1
  have bars : Bars clash s d e := .inr ⟨w, ds, sent, hd', clashes, is⟩
  have he : e ∈ (s.base.rep v).log.take (s.base.rep v).commit := by rw [known]; simp
  have pos : 0 < (s.base.rep v).commit := by
    apply Nat.pos_of_ne_zero; intro h1; rw [h1] at he; simp at he
  refine Behind.of_prefix (l' := (s.base.rep v).log.take (s.base.rep v).commit) ?_
    (List.prefix_refl _) p e q known bars
  rcases (h.each v).commit pos with h1 | ⟨c, hc, h1, h2⟩
  · have := h1.subset he
    rw [h.zero] at this
    simp only [List.mem_singleton] at this; subst this; simp [Raft.first] at is
  have C := h.found c hc
  rcases Nat.lt_or_ge c.term d.offer.term with h3 | h3
  · -- An earlier leader committed it, so the one that answered began with it.
    have O := i.fair.offered _ (i.fair.offer d hd)
    obtain ⟨x, hx, h4, -⟩ := O.led
    have h5 := h.safe c hc x hx (by omega)
    unfold State.Safe at h5
    rw [h1] at h5
    obtain ⟨tail, h6, -⟩ := (h.won x hx).log
    rw [h4] at h6
    have h7 := h2.trans (h5.trans ⟨tail, h6.symm⟩)
    refine (i.clean hd e ((prefix_of_le h7 (List.take_prefix _ _) ?_).subset he) bars).elim
    apply Classical.byContradiction; intro h8
    have h9 := (h.fits c.term).of_prefix (h2.trans (List.take_prefix _ _))
    have h10 := h9.lastTerm_mono h.capped (prefix_of_le (List.take_prefix d.offer.index _) h7 (by omega))
    obtain ⟨p', h11, -⟩ := O.entry
    rw [h11, lastTerm_concat] at h10
    obtain ⟨y, hy, h12⟩ := lastTerm_mem (List.ne_nil_of_mem he)
    have := h.capped _ y ((h2.trans (List.take_prefix _ _)).subset hy)
    simp only at h10; omega
  · exact (i.leads hd C.led h3).2.of_prefix (h2.trans (List.take_prefix _ _))

end Fast

end Raft
