import Raft.Fair

/-!
# A write done on the fast path is never lost, nor overtaken

`Fast.Inv.lasts` says so of every election after the one of the leader that
appended the write; the theorems at the end say what follows for a client.
-/

set_option linter.unusedSectionVars false

namespace Raft
variable {V W C : Type} [DecidableEq V] [DecidableEq W] [DecidableEq C] {initial : List V}
  {clash : W → W → Prop}

/-! ## Counting -/

theorem countP_both {α : Type} (a b c : α → Bool) : ∀ (l : List α),
    (∀ x ∈ l, a x = true → b x = true → c x = true) → l.countP a + l.countP b ≤ l.length + l.countP c
  | [], _ => by simp
  | x :: l, both => by
    have := countP_both a b c l fun y hy => both y (List.mem_cons_of_mem _ hy)
    have hx := both x List.mem_cons_self
    simp only [List.countP_cons, List.length_cons]
    cases ha : a x <;> cases hb : b x <;> cases hc : c x <;> simp [ha, hb, hc] at hx ⊢ <;> omega

/-! ## Logs that hold a write in its place -/

/-- An entry that is not to be before the write of `d`: it drops it, or is a
write that clashes with it and was sent once it was done. -/
def Bars (clash : W → W → Prop) (s : Fast V W C) (d : Done V W) (e : Entry V (Order W C)) : Prop :=
  e.payload = .command (.drop d.offer.write) ∨
    ∃ w ds, (w, ds) ∈ s.sent ∧ d ∈ ds ∧ clash d.offer.write w ∧ e.payload = .command (.write w)

/-- `l` holds the write `w`. -/
def Has (w : W) (l : Log V (Order W C)) : Prop := ∃ e ∈ l, e.payload = .command (.write w)

/-- Nothing in `l` that is not to be before the write of `d` is before it. -/
def Behind (clash : W → W → Prop) (s : Fast V W C) (d : Done V W) (l : Log V (Order W C)) : Prop :=
  ∀ p e q, l = p ++ e :: q → Bars clash s d e → Has d.offer.write p

variable {s : Fast V W C} {d : Done V W}

theorem Has.of_prefix {w : W} {l l' : Log V (Order W C)} (h : Has w l) (hp : l <+: l') : Has w l' :=
  let ⟨e, he, h1⟩ := h; ⟨e, hp.subset he, h1⟩

/-- Where it holds it first. -/
theorem Has.first {w : W} : ∀ {l : Log V (Order W C)}, Has w l →
    ∃ p e q, l = p ++ e :: q ∧ e.payload = .command (.write w) ∧ ¬ Has w p
  | [], h => by obtain ⟨e, he, -⟩ := h; simp at he
  | x :: l, h => by
    rcases Classical.em (x.payload = .command (.write w)) with h1 | h1
    · exact ⟨[], x, l, rfl, h1, by rintro ⟨e, he, -⟩; simp at he⟩
    · obtain ⟨e, he, h2⟩ := h
      have he := (List.mem_cons.1 he).resolve_left (by rintro rfl; exact h1 h2)
      obtain ⟨p, y, q, h3, h4, h5⟩ := Has.first ⟨e, he, h2⟩
      refine ⟨x :: p, y, q, by rw [h3]; rfl, h4, ?_⟩
      rintro ⟨z, hz, h6⟩
      rcases List.mem_cons.1 hz with rfl | hz
      · exact h1 h6
      · exact h5 ⟨z, hz, h6⟩

theorem Behind.of_none {l : Log V (Order W C)} (h : ∀ e ∈ l, ¬ Bars clash s d e) :
    Behind clash s d l := fun p e q hl hb => (h e (by rw [hl]; simp) hb).elim

theorem Behind.goes {l l' : Log V (Order W C)} (b : Behind clash s d l) (h : Has d.offer.write l)
    (hp : l <+: l') : Behind clash s d l' := by
  intro p e q hl hb
  rcases Nat.lt_or_ge p.length l.length with h1 | h1
  · have h2 : p ++ [e] <+: l :=
      prefix_of_le (l := l') ⟨q, by rw [hl]; simp⟩ hp (by simp; omega)
    obtain ⟨r, h3⟩ := h2
    exact b p e r (by rw [← h3]; simp) hb
  · exact h.of_prefix (prefix_of_le (l := l') hp ⟨e :: q, by rw [hl]⟩ h1)

theorem Behind.of_prefix {l l' : Log V (Order W C)} (b : Behind clash s d l') (hp : l <+: l') :
    Behind clash s d l := by
  intro p e q hl hb
  obtain ⟨r, h1⟩ := hp
  exact b p e (q ++ r) (by rw [← h1, hl]; simp) hb

/-! ## The elections that follow -/

namespace Fast.Inv
variable (i : Fast.Inv initial clash s)
include i

/-- An elected candidate was not doomed. -/
theorem undoomed {e : Election V (Order W C)} (he : e ∈ s.base.elections) {t no : Nat} :
    ¬ (s.base.Doomed e.req t no ∨ s.base.Dead e.req) := by
  rintro (⟨c, hc, -, -, h1, h2⟩ | h1)
  · exact h2 (i.inv.safe c hc e he h1)
  · exact h1.2 e he rfl

/-- What the leader had, as it answered the writer, lies before all that is not
to be before the write. -/
theorem clean (hd : d ∈ s.dones) : ∀ e ∈ (s.base.led d.offer.term).take d.offer.index,
    ¬ Bars clash s d e := by
  intro e he hb
  have O := i.fair.offered _ (i.fair.offer d hd)
  rcases hb with hb | ⟨w, ds, h1, h2, -, h3⟩
  · obtain ⟨p, h1, h2⟩ := O.entry
    rw [h1] at he
    rcases List.mem_append.1 he with h3 | h3
    · exact h2 e h3 hb
    · simp only [List.mem_singleton] at h3; subst h3; simp at hb
  · exact (i.fair.before w ds h1 d h2).2 e he h3

theorem has (hd : d ∈ s.dones) :
    Has d.offer.write ((s.base.led d.offer.term).take d.offer.index) := by
  obtain ⟨p, h1, -⟩ := (i.fair.offered _ (i.fair.offer d hd)).entry
  exact ⟨⟨d.offer.term, .command (.write d.offer.write)⟩, by rw [h1]; simp, rfl⟩

/-- Every later leader has what was committed as the leader answered. -/
theorem kept (hd : d ∈ s.dones) {e : Election V (Order W C)} (he : e ∈ s.base.elections)
    (later : d.offer.term < e.req.term) :
    (s.base.led d.offer.term).take d.offer.known <+: e.req.log := by
  obtain ⟨c, hc, h1, h2, h3⟩ := (i.fair.offered _ (i.fair.offer d hd)).known
  have := i.inv.safe c hc e he (by omega)
  unfold State.Safe at this
  rw [h1, h2] at this
  refine .trans ?_ this
  exact prefix_of_le (List.take_prefix _ _) (List.take_prefix _ _) (by simp; omega)

/-- A candidate stood with the log of the leader that answered, or a part of it
that lacks the write. Each voter that lost nothing, and noted the write, told it
so. -/
theorem told (hd : d ∈ s.dones) {e : Election V (Order W C)} (he : e ∈ s.base.elections)
    (later : d.offer.term < e.req.term) (last : lastTerm e.req.log = d.offer.term)
    (short : e.req.log.length < d.offer.index) (unsettled : ¬ Settles d.offer.write e.req.log)
    {b : Ballot V W C} (hb : b ∈ s.ballots) (early : b.late = false) (cast : b.vote ∈ e.ballots)
    (sound : b.vote.hurt = false) :
    b.vote.voter ≠ d.offer.who ∧ (d.holders b.vote.voter = true → d.offer.write ∈ b.held ∧
      ∀ w ds, (w, ds) ∈ s.sent → d ∈ ds → clash d.offer.write w → w ∉ b.held) := by
  obtain ⟨h, firm, f⟩ := i
  have O := f.offered _ (f.offer d hd)
  have req : b.vote.req = e.req := (h.won e he).elects.1 _ cast
  have asked := h.asked _ (h.won e he).req
  have ne : e.req.log ≠ [] := by
    intro h1; have := (h.won e he).req
    obtain ⟨x, hx, h2, -⟩ := O.led
    have h3 := h.led_pos ⟨x, hx, h2⟩
    rw [h1] at last; simp at last; omega
  have part : e.req.log <+: s.base.led d.offer.term := last ▸ asked.log.last ne
  constructor
  · -- The leader acknowledged the write itself.
    intro hw
    obtain ⟨a, ha, h1, h2, h3, h4⟩ := O.held
    have own : s.base.Own a.term a.index := by
      obtain ⟨p, h5, -⟩ := O.entry
      obtain ⟨x, hx, h6, -⟩ := O.led
      refine ⟨by rw [h3]; exact h.led_pos ⟨x, hx, h6⟩, by rw [h3, h4]; exact O.index, ?_⟩
      rw [h3, h4, h5, lastTerm_concat]
    rcases h.rel a ha h1 own b.vote (f.cast b hb) (hw.trans h2.symm)
      (by rw [h3, req]; exact later) (.inl sound) with h5 | h5
    · rw [req, h3, h4] at h5
      simp only [Mark.le_def, ending_term, ending_index] at h5; omega
    · rw [req] at h5; exact undoomed ⟨h, firm, f⟩ he h5
  · intro hu
    obtain ⟨k, h1, h2⟩ := f.noted d hd _ hu
    obtain ⟨-, ⟨a, ha, h3, h4, h5, h6⟩, h7⟩ := O.names _ k h1
    -- It voted after it acknowledged the leader,
    have after : k ≤ b.vote.inc := by
      apply Classical.byContradiction; intro h8
      have := firm.early a ha h3 _ (f.cast b hb) h4.symm (by rw [h5, req]; exact later) (by omega)
      rw [req] at this; exact undoomed ⟨h, firm, f⟩ he this
    -- lost nothing between the two,
    have whole : b.vote.loss ≤ k := by
      apply Classical.byContradiction; intro h8
      rcases firm.votes _ (f.cast b hb) sound a ha h3 h4 (by omega) with h9 | ⟨n, h9, h10⟩
      · rw [req, h5] at h9; simp only [Mark.le_def, ending_term, ending_index] at h9; omega
      · rw [h5, h6] at h9
        have := h7 n h9
        rw [req, h5] at h10; simp only [Mark.le_def, ending_term, ending_index] at h10; omega
    -- and so still needed its note.
    have needs : ¬ s.base.Spent b d.offer.term d.offer.write := by
      have sub : ∀ {l l' : Log V (Order W C)}, l <+: l' → Settles d.offer.write l →
          Settles d.offer.write l' := fun h8 ⟨x, hx, h9⟩ => ⟨x, h8.subset hx, h9⟩
      rintro (h8 | ⟨n, h8, h9, h10⟩ | ⟨t, l, h8, h9, h10, h11, h12, h13⟩)
      · simp only [req, Mark.le_def, ending_term, ending_index] at h8; omega
      · simp only [req, Mark.le_def, ending_term, ending_index] at h10
        exact unsettled (sub (prefix_of_le (List.take_prefix _ _) part (by simp; omega)) h9)
      · have h14 : t < e.req.term := by
          rcases h9 with h9 | ⟨-, h9⟩
          · exact req ▸ h9
          · rw [early] at h9; simp at h9
        have h15 : (s.base.led d.offer.term).take d.offer.known <+: s.base.led t := by
          rcases Nat.lt_or_eq_of_le h8 with h16 | h16
          · obtain ⟨x, hx, h17⟩ := h10
            obtain ⟨tail, h18, -⟩ := (h.won x hx).log
            rw [h17] at h18
            exact (kept ⟨h, firm, f⟩ hd hx (by omega)).trans ⟨tail, h18.symm⟩
          · rw [← h16]; exact List.take_prefix _ _
        refine unsettled (sub (.trans ?_ (kept ⟨h, firm, f⟩ hd he later)) h13)
        refine prefix_of_le h11 h15 ?_
        apply Classical.byContradiction; intro h16
        have h17 := ((h.fits t).of_prefix h11).lastTerm_mono h.capped
          (prefix_of_le h15 h11 (by omega))
        rw [O.began] at h17; omega
    refine ⟨?_, fun w ds h8 h9 h10 h11 => needs ?_⟩
    · exact (f.brought _ h2 b hb rfl (by rw [req]; exact later) whole after).resolve_right needs
    · exact f.parted w ds h8 d h9 h10 _ k hu h1 b hb rfl whole (by rw [req]; exact later) h11

/-- **Every later leader begins with the write, in its place.** -/
theorem lasts (hd : d ∈ s.dones) : ∀ t, ∀ e ∈ s.base.elections, e.req.term = t →
    d.offer.term < t → Has d.offer.write (e.req.log ++ e.back) ∧
      Behind clash s d (e.req.log ++ e.back) := by
  intro t
  induction t using Nat.strongRecOn with
  | ind t ih =>
  intro e he ht later
  subst ht
  have h := i.inv
  have O := i.fair.offered _ (i.fair.offer d hd)
  have won := h.won e he
  have asked := h.asked _ won.req
  have h1 := i.kept hd he later
  have low : d.offer.term ≤ lastTerm e.req.log := by
    have := asked.log.lastTerm_mono h.capped h1; rw [O.began] at this; exact this
  obtain ⟨x, hx, hxt, -⟩ := O.led
  have pos : 0 < d.offer.term := h.led_pos ⟨x, hx, hxt⟩
  have ne : e.req.log ≠ [] := by intro h2; rw [h2] at low; simp at low; omega
  have part := asked.log.last ne
  have goes : ∀ {l}, l <+: e.req.log → Has d.offer.write l → Behind clash s d l →
      Has d.offer.write (e.req.log ++ e.back) ∧ Behind clash s d (e.req.log ++ e.back) :=
    fun h2 h3 h4 =>
      have h5 := h2.trans (List.prefix_append e.req.log e.back)
      ⟨h3.of_prefix h5, h4.goes h3 h5⟩
  rcases Nat.lt_or_eq_of_le low with h2 | h2
  · -- It ends in the log of a leader between the two, which began with it.
    obtain ⟨y, hy, h3⟩ := h.led_of_last asked.log (by omega)
    obtain ⟨h4, h5⟩ := ih _ asked.term y hy h3 h2
    refine goes ?_ h4 h5
    obtain ⟨h6, h7⟩ := i.firm.trunk y hy
    rw [h3] at h6
    refine prefix_of_le h6 part ?_
    apply Classical.byContradiction; intro h8
    have h9 := prefix_of_le part h6 (by omega)
    have h10 := (i.firm.reqs _ won.req).resolve_left (by omega)
    have h11 := h.asked _ (h.won y hy).req
    rcases List.mem_append.1 (h9.subset h10) with h12 | h12
    · have := h11.log.le_last h.capped h12
      have := h11.term; simp only at *; omega
    · obtain ⟨c, h13⟩ := h7 _ h12; simp at h13
  -- It ends in the log of the leader that answered.
  rw [← h2] at part
  have clean := i.clean hd
  rcases (Nat.lt_or_ge e.req.log.length d.offer.index).symm with long | short
  · refine goes (l := (s.base.led d.offer.term).take d.offer.index) ?_ (i.has hd) (.of_none clean)
    exact prefix_of_le (List.take_prefix _ _) part (by simp; omega)
  have inside : e.req.log <+: (s.base.led d.offer.term).take d.offer.index :=
    prefix_of_le part (List.take_prefix _ _) (by have := O.index; simp; omega)
  have none : ∀ z ∈ e.req.log, ¬ Bars clash s d z := fun z hz => clean z (inside.subset hz)
  rcases Classical.em (Has d.offer.write e.req.log) with h3 | h3
  · exact goes (List.prefix_refl _) h3 (.of_none none)
  have unsettled : ¬ Settles d.offer.write e.req.log := by
    rintro ⟨z, hz, h4 | h4⟩
    · exact h3 ⟨z, hz, h4⟩
    · exact none z hz (.inl h4)
  -- It lacks the write, and its voters told enough of it.
  obtain ⟨bs, h4, takes⟩ := i.fair.won e he
  have voters := O.voters _ h1 inside
  have told := fun b hb => i.told hd he later h2.symm short unsettled (h4 b hb).1 (h4 b hb).2
    (takes.own b hb)
  have enough := i.fair.enough d hd
  have sound := won.elects.blocks (.inl rfl)
  rw [voters.1] at sound
  have soundly : ∀ v, Raft.sound e.ballots v = true → ∃ b ∈ bs, b.vote.voter = v ∧
      b.vote.hurt = false := by
    intro v hv
    obtain ⟨b, hb, h5, h6⟩ := sound_iff.1 hv
    obtain ⟨y, hy, rfl⟩ := takes.all b hb
    exact ⟨y, hy, h5, h6⟩
  have holds_iff : ∀ {w : W} {v : V}, holds bs w v = true ↔
      ∃ b ∈ bs, b.vote.voter = v ∧ b.vote.hurt = false ∧ w ∈ b.held := by
    intro w v; simp [holds, and_assoc]
  have back : ∃ z ∈ e.back, z.payload = .command (.write d.offer.write) := by
    refine (takes.back _ (.inl ?_)).resolve_left unsettled
    rw [voters.1]
    have := countP_both (Raft.sound e.ballots)
      (fun u => decide (u = d.offer.who) || d.holders u)
      (holds bs d.offer.write) d.offer.voters fun v _ h5 h6 => by
        obtain ⟨b, hb, rfl, h7⟩ := soundly v h5
        obtain ⟨h8, h9⟩ := told b hb h7
        simp only [Bool.or_eq_true, decide_eq_true_eq] at h6
        exact holds_iff.2 ⟨b, hb, rfl, h7, (h9 (h6.resolve_left h8)).1⟩
    unfold Blocks at sound
    unfold recovers superquorum at *; omega
  refine ⟨let ⟨z, hz, h5⟩ := back; ⟨z, List.mem_append_right _ hz, h5⟩, .of_none ?_⟩
  intro z hz hbar
  rcases List.mem_append.1 hz with hz | hz
  · exact none z hz hbar
  obtain ⟨w, h5, h6, -⟩ := takes.only z hz
  rcases hbar with h7 | ⟨w', ds, h7, h8, h9, h10⟩
  · rw [h5] at h7; simp at h7
  rw [h5] at h10
  simp only [Payload.command.injEq, Order.write.injEq] at h10; subst h10
  -- None of those that noted the write told of the one that clashes with it.
  have few := countP_both (holds bs w) (fun u => decide (u = d.offer.who) || d.holders u)
    (fun _ => false) d.offer.voters fun v _ h10 h11 => by
      obtain ⟨b, hb, rfl, h12, h13⟩ := holds_iff.1 h10
      obtain ⟨h14, h15⟩ := told b hb h12
      simp only [Bool.or_eq_true, decide_eq_true_eq] at h11
      exact ((h15 (h11.resolve_left h14)).2 w ds h7 h8 h9 h13).elim
  have : recovers d.offer.voters.length ≤ d.offer.voters.countP (holds bs w) := by
    unfold Enough at h6; rw [voters.1, voters.2] at h6; exact h6.elim id id
  simp only [List.countP_false, Function.const_apply] at few
  unfold recovers superquorum at *; omega

/-- So does the log of every leader from the one that answered on. -/
theorem leads (hd : d ∈ s.dones) {t : Nat} (led : s.base.Led t) (later : d.offer.term ≤ t) :
    Has d.offer.write (s.base.led t) ∧ Behind clash s d (s.base.led t) := by
  rcases Nat.lt_or_eq_of_le later with h1 | h1
  · obtain ⟨e, he, rfl⟩ := led
    obtain ⟨h2, h3⟩ := i.lasts hd _ e he rfl h1
    have h4 := (i.firm.trunk e he).1
    exact ⟨h2.of_prefix h4, h3.goes h2 h4⟩
  · subst h1
    have h2 := i.has hd
    have h4 := List.take_prefix d.offer.index (s.base.led d.offer.term)
    exact ⟨h2.of_prefix h4, (Behind.of_none (i.clean hd)).goes h2 h4⟩

end Fast.Inv

/-! ## What a client may rely on -/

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

end Raft
