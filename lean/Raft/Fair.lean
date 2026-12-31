import Raft.Fast
import Raft.Firm

/-! # What holds of the notes and the answers on the fast path -/

set_option linter.unusedSectionVars false

namespace Raft
variable {V W C : Type} [DecidableEq V] [DecidableEq W] [DecidableEq C] {initial : List V}
  {clash : W → W → Prop}

/-- Who has a log that `reach` holds of, and heard of leaders that `seen` holds
of, needs no note of `w` that it made in `t`: the log is of a later term, or it
goes on to an entry of the leader of `t` that says what became of `w`; or
that comes before all that this one appended, in the log of a leader seen. -/
def State.Over (s : State V (Order W C)) (t : Nat) (w : W) (reach : Mark → Prop)
    (seen : Nat → Prop) : Prop :=
  reach ⟨t + 1, 0⟩ ∨ (∃ n, n ≤ (s.led t).length ∧ Settles w ((s.led t).take n) ∧ reach ⟨t, n⟩) ∨
    ∃ t' l, t ≤ t' ∧ seen t' ∧ s.Led t' ∧ l <+: s.led t' ∧ lastTerm l < t ∧ Settles w l

theorem State.Over.imp {s s' : State V (Order W C)} {t : Nat} {w : W} {reach reach' : Mark → Prop}
    {seen seen' : Nat → Prop} (o : s.Over t w reach seen) (led : ∀ t, s.led t <+: s'.led t)
    (elections : ∀ e ∈ s.elections, e ∈ s'.elections) (h : ∀ m, reach m → reach' m)
    (h' : ∀ t, s.Led t → seen t → seen' t) : s'.Over t w reach' seen' := by
  rcases o with h1 | ⟨n, h1, h2, h3⟩ | ⟨t', l, h1, h2, h3, h4, h5⟩
  · exact .inl (h _ h1)
  · exact .inr (.inl ⟨n, Nat.le_trans h1 (led t).length_le,
      by rw [take_of_prefix (led t) h1]; exact h2, h _ h3⟩)
  · exact .inr (.inr ⟨t', l, h1, h' _ h3 h2, let ⟨e, he, h6⟩ := h3; ⟨e, elections e he, h6⟩,
      h4.trans (led t'), h5⟩)

/-- `v` needs no note of `w` that it made in `t`. -/
def State.Gone (s : State V (Order W C)) (v : V) (t : Nat) (w : W) : Prop :=
  s.Over t w (s.rep v).Past (· ≤ (s.rep v).term)

/-- As `v` voted by `b`, it needed none. -/
def State.Spent (s : State V (Order W C)) (b : Ballot V W C) (t : Nat) (w : W) : Prop :=
  s.Over t w (· ≤ ending b.vote.req.log)
    fun t' => t' < b.vote.req.term ∨ (t' = b.vote.req.term ∧ b.late = true)

/-- What holds of an answer of a leader. -/
structure Offered (s : State V (Order W C)) (o : Offer V W) : Prop where
  led : ∃ e ∈ s.elections, e.req.term = o.term ∧ e.req.who = o.who
  index : o.index ≤ (s.led o.term).length
  entry : ∃ p, (s.led o.term).take o.index = p ++ [⟨o.term, .command (.write o.write)⟩] ∧
    ∀ e ∈ p, e.payload ≠ .command (.drop o.write)
  known : ∃ c ∈ s.certs, c.finding = .commit ∧ c.term = o.term ∧ o.known ≤ c.upto
  began : lastTerm ((s.led o.term).take o.known) = o.term
  voters : ∀ l, (s.led o.term).take o.known <+: l → l <+: (s.led o.term).take o.index →
    (members l).old = o.voters ∧ (members l).new = o.voters
  held : ∃ a ∈ s.acks, a.empty = false ∧ a.who = o.who ∧ a.term = o.term ∧ a.index = o.index
  names : ∀ u k, o.names u = some k → u ≠ o.who ∧
    (∃ a ∈ s.acks, a.empty = false ∧ a.who = u ∧ a.term = o.term ∧ a.inc = k) ∧
    ∀ n, s.Brought u o.term k n → o.index ≤ n

structure Fair (clash : W → W → Prop) (s : Fast V W C) : Prop where
  /-- A replica holds the notes it told of, or needs them no more. -/
  kept : ∀ n ∈ s.noted, (s.base.rep n.who).loss ≤ n.inc →
    (∃ x ∈ s.pool n.who, x.write = n.write ∧ n.term ≤ x.term) ∨
      s.base.Gone n.who n.term n.write
  inc : ∀ n ∈ s.noted, n.inc ≤ (s.base.rep n.who).inc
  cast : ∀ b ∈ s.ballots, b.vote ∈ s.base.votes
  late : ∀ b ∈ s.ballots, b.late = true → s.base.Led b.vote.req.term
  /-- It told those with every later vote. -/
  held : ∀ v, ∀ n ∈ s.pool v, ∀ b ∈ s.ballots, b.vote.voter = v →
    (s.base.rep v).loss ≤ b.vote.inc → n.term < b.vote.req.term → n.write ∈ b.held
  brought : ∀ n ∈ s.noted, ∀ b ∈ s.ballots, b.vote.voter = n.who → n.term < b.vote.req.term →
    b.vote.loss ≤ n.inc → n.inc ≤ b.vote.inc →
    n.write ∈ b.held ∨ s.base.Spent b n.term n.write
  offered : ∀ o ∈ s.offers, Offered s.base o
  offer : ∀ d ∈ s.dones, d.offer ∈ s.offers
  noted : ∀ d ∈ s.dones, ∀ u, d.holders u = true → ∃ k, d.offer.names u = some k ∧
    ⟨u, d.offer.write, d.offer.term, k⟩ ∈ s.noted
  enough : ∀ d ∈ s.dones, superquorum d.offer.voters.length ≤
    d.offer.voters.countP fun u => decide (u = d.offer.who) || d.holders u
  /-- Nobody has a write before it is sent. -/
  led : ∀ t, ∀ e ∈ s.base.led t, ∀ w, e.payload = .command (.write w) → ∃ d, (w, d) ∈ s.sent
  pool : ∀ v, ∀ n ∈ s.pool v, ∃ d, (n.write, d) ∈ s.sent
  ballot : ∀ b ∈ s.ballots, ∀ w ∈ b.held, ∃ d, (w, d) ∈ s.sent
  /-- What was done as a write was sent. -/
  before : ∀ w ds, (w, ds) ∈ s.sent → ∀ d ∈ ds, d ∈ s.dones ∧
    ∀ e ∈ (s.base.led d.offer.term).take d.offer.index, e.payload ≠ .command (.write w)
  /-- One that noted a write that is done notes none that clashes with it before
  it needs this note no more. -/
  apart : ∀ w ds, (w, ds) ∈ s.sent → ∀ d ∈ ds, clash d.offer.write w → ∀ u k,
    d.holders u = true → d.offer.names u = some k → (s.base.rep u).loss ≤ k →
    ∀ n ∈ s.pool u, n.write = w → s.base.Gone u d.offer.term d.offer.write
  parted : ∀ w ds, (w, ds) ∈ s.sent → ∀ d ∈ ds, clash d.offer.write w → ∀ u k,
    d.holders u = true → d.offer.names u = some k → ∀ b ∈ s.ballots, b.vote.voter = u →
    b.vote.loss ≤ k → d.offer.term < b.vote.req.term → w ∈ b.held →
    s.base.Spent b d.offer.term d.offer.write
  won : ∀ e ∈ s.base.elections, ∃ bs, (∀ b ∈ bs, b ∈ s.ballots ∧ b.late = false) ∧ TakesBack e bs

theorem Fair.start (known : V → Bool) :
    Fair clash ({ base := State.start initial known } : Fast V W C) where
  led t e he w hw := by
    simp only [State.start] at he
    split at he
    · simp only [List.mem_singleton] at he; subst he; simp [first] at hw
    · simp at he
  kept := by simp
  inc := by simp
  cast := by simp
  late := by simp
  held := by simp
  brought := by simp
  offered := by simp
  offer := by simp
  noted := by simp
  enough := by simp
  pool := by simp
  ballot := by simp
  before := by simp
  apart := by simp
  parted := by simp
  won := by simp [State.start]

namespace Fair
variable {s : Fast V W C} (f : Fair clash s) (h : Inv initial s.base)
include f h

/-- A step of the consensus, but for who votes or is elected by it. -/
theorem move {b : State V (Order W C)} {p : V → List (Note W)} (g : Since s.base b)
    (fewer : ∀ v, ∀ n ∈ p v, n ∈ s.pool v)
    (same : ∀ v, (b.rep v).loss = (s.base.rep v).loss → p v = s.pool v)
    (led : ∀ t, ∀ e ∈ b.led t, ∀ w, e.payload = .command (.write w) → ∃ d, (w, d) ∈ s.sent)
    (won : ∀ e ∈ b.elections, ∃ bs, (∀ b ∈ bs, b ∈ s.ballots ∧ b.late = false) ∧
      TakesBack e bs) :
    Fair clash { s with base := b, pool := p } := by
  have isLed : ∀ {t}, s.base.Led t → b.Led t := fun ⟨e, he, h1⟩ => ⟨e, g.elections e he, h1⟩
  -- What a replica said before it lost something counts no more.
  have still : ∀ {v k}, k ≤ (s.base.rep v).inc → (b.rep v).loss ≤ k →
      (b.rep v).loss = (s.base.rep v).loss := by
    intro v k h1 h2; have := g.loss v; omega
  have gone : ∀ {v t w}, (b.rep v).loss = (s.base.rep v).loss → s.base.Gone v t w →
      b.Gone v t w := fun h1 h2 =>
    h2.imp g.led g.elections (g.past _ h1) fun _ _ h3 => Nat.le_trans h3 (g.term _ h1)
  have spent : ∀ {x t w}, s.base.Spent x t w → b.Spent x t w := fun h1 =>
    h1.imp g.led g.elections (fun _ => id) fun _ _ => id
  exact {
    kept := fun n hn hl => by
      have h1 := still (f.inc n hn) hl
      simp only at hl h1 ⊢
      rw [same _ h1]
      exact (f.kept n hn (h1 ▸ hl)).imp id (gone h1)
    inc := fun n hn => Nat.le_trans (f.inc n hn) (g.inc _)
    cast := fun x hx => g.votes _ (f.cast x hx)
    late := fun x hx h1 => isLed (f.late x hx h1)
    held := fun v n hn x hx hv hl => by
      have h1 := still ((h.each v).voteInc _ (f.cast x hx) hv) hl
      exact f.held v n (fewer v n hn) x hx hv (h1 ▸ hl)
    brought := fun n hn x hx h1 h2 h3 h4 => (f.brought n hn x hx h1 h2 h3 h4).imp id spent
    offered := fun o ho => by
      have O := f.offered o ho
      obtain ⟨e, he, h1⟩ := O.led
      obtain ⟨c, hc, h2, h3, h4⟩ := O.known
      obtain ⟨a, ha, h5⟩ := O.held
      have h6 := O.index
      have h7 := take_of_prefix (g.led o.term) h6
      have h9 : o.known ≤ (s.base.led o.term).length := by
        have := (h.found c hc).own.2.1; rw [h3] at this; omega
      have h8 := take_of_prefix (g.led o.term) h9
      exact {
        led := ⟨e, g.elections e he, h1⟩
        index := Nat.le_trans h6 (g.led _).length_le
        entry := by rw [h7]; exact O.entry
        known := ⟨c, g.certs c hc, h2, h3, h4⟩
        began := by rw [h8]; exact O.began
        voters := by rw [h7, h8]; exact O.voters
        held := ⟨a, g.acks a ha, h5⟩
        names := fun u k hu => by
          obtain ⟨h10, ⟨a, ha, h11⟩, h12⟩ := O.names u k hu
          refine ⟨h10, ⟨a, g.acks a ha, h11⟩, ?_⟩
          rintro n ⟨m, hm, h13, h14, h15, h16⟩
          rcases g.app m hm with h17 | h17
          · exact h12 n ⟨m, h17, h13, h14, h15, h16⟩
          · rw [h14, h16] at h17; omega }
    offer := f.offer, noted := f.noted, enough := f.enough, led := led
    pool := fun v n hn => f.pool v n (fewer v n hn)
    ballot := f.ballot
    before := fun w ds hw d hd => by
      obtain ⟨h1, h2⟩ := f.before w ds hw d hd
      refine ⟨h1, ?_⟩
      simp only
      rw [take_of_prefix (g.led _) (f.offered _ (f.offer d h1)).index]; exact h2
    apart := fun w ds hw d hd hc u k hu hk hl n hn h1 => by
      obtain ⟨k', h2, h3⟩ := f.noted d (f.before w ds hw d hd).1 u hu
      rw [hk] at h2; simp only [Option.some.injEq] at h2; subst h2
      have h4 := still (f.inc _ h3) hl
      exact gone h4 (f.apart w ds hw d hd hc u k hu hk (h4 ▸ hl) n (fewer u n hn) h1)
    parted := fun w ds hw d hd hc u k hu hk x hx h1 h2 h3 h4 =>
      spent (f.parted w ds hw d hd hc u k hu hk x hx h1 h2 h3 h4)
    won := won }

/-- A replica votes: it tells its notes, or its log makes up for them. -/
theorem vote {b : State V (Order W C)} {x : Vote V (Order W C)} {late : Bool} (g : Since s.base b)
    (votes : b.votes = x :: s.base.votes) (elections : b.elections = s.base.elections)
    (led : b.led = s.base.led) (new : Votes s.base b x)
    (is : late = true ↔ s.base.Led x.req.term) :
    Fair clash { s with
      base := b, ballots := ⟨x, (s.pool x.voter).map (·.write), late⟩ :: s.ballots } := by
  have f' := f.move h (p := s.pool) g (fun _ _ => id) (fun _ _ => rfl) (by rw [led]; exact f.led)
    (by rw [elections]; exact f.won)
  have isLed : s.base.Led x.req.term → b.Led x.req.term := fun ⟨e, he, h1⟩ =>
    ⟨e, g.elections e he, h1⟩
  have spent : ∀ {t w}, s.base.Gone x.voter t w →
      b.Spent ⟨x, (s.pool x.voter).map (·.write), late⟩ t w := fun h1 =>
    h1.imp g.led g.elections new.past fun t ht h2 => by
      have h3 := Nat.le_trans h2 new.later
      rcases Nat.lt_or_eq_of_le h3 with h4 | h4
      · exact .inl h4
      · exact .inr ⟨h4, is.2 (h4 ▸ ht)⟩
  exact { f' with
    cast := fun y hy => by
      rcases List.mem_cons.1 hy with rfl | hy
      · simp only; rw [votes]; exact List.mem_cons_self
      · exact f'.cast y hy
    late := fun y hy h1 => by
      rcases List.mem_cons.1 hy with rfl | hy
      · exact isLed (is.1 h1)
      · exact f'.late y hy h1
    held := fun v n hn y hy hv hl ht => by
      rcases List.mem_cons.1 hy with rfl | hy
      · simp only at hv; subst hv; exact List.mem_map_of_mem hn
      · exact f'.held v n hn y hy hv hl ht
    brought := fun n hn y hy h1 h2 h3 h4 => by
      rcases List.mem_cons.1 hy with rfl | hy
      · simp only at h1 h3
        rcases f.kept n hn (by rw [← h1, ← new.loss]; exact h3) with ⟨r, hr, h5, -⟩ | h5
        · left; simp only [h1]; exact h5 ▸ List.mem_map_of_mem hr
        · exact .inr (spent (h1 ▸ h5))
      · exact f'.brought n hn y hy h1 h2 h3 h4
    ballot := fun y hy w hw => by
      rcases List.mem_cons.1 hy with rfl | hy
      · obtain ⟨n, hn, rfl⟩ := List.mem_map.1 hw
        exact f.pool _ n hn
      · exact f'.ballot y hy w hw
    parted := fun w ds hw d hd hc u k hu hk y hy h1 h2 h3 h4 => by
      rcases List.mem_cons.1 hy with rfl | hy
      · simp only at h1 h2 h4; subst h1
        obtain ⟨n, hn, h5⟩ := List.mem_map.1 h4
        exact spent (f.apart w ds hw d hd hc _ k hu hk (new.loss ▸ h2) n hn h5)
      · exact f'.parted w ds hw d hd hc u k hu hk y hy h1 h2 h3 h4
    won := fun e he => by
      obtain ⟨bs, h1, h2⟩ := f'.won e he
      exact ⟨bs, fun y hy => ⟨List.mem_cons_of_mem _ (h1 y hy).1, (h1 y hy).2⟩, h2⟩ }

/-- A leader is elected, by ballots cast before its term had one. -/
theorem elect {b : State V (Order W C)} {e : Election V (Order W C)} {bs : List (Ballot V W C)}
    (g : Since s.base b) (elections : b.elections = e :: s.base.elections)
    (unled : ¬ s.base.Led e.req.term) (elects : Elects e.req e.ballots)
    (blank : ∀ t, ∀ x ∈ b.led t, (∃ t', x ∈ s.base.led t') ∨ x ∈ e.back ∨ x.payload = .blank)
    (cast : ∀ x ∈ bs, x ∈ s.ballots) (takes : TakesBack e bs) :
    Fair clash { s with base := b } := by
  refine f.move h (p := s.pool) g (fun _ _ => id) (fun _ _ => rfl) ?_ ?_
  · intro t x hx w hw
    rcases blank t x hx with ⟨t', h1⟩ | h1 | h1
    · exact f.led t' x h1 w hw
    · obtain ⟨w', h2, h3, -⟩ := takes.only x h1
      rw [hw] at h2; simp only [Payload.command.injEq, Order.write.injEq] at h2; subst h2
      have key : ∀ g : List V, recovers g.length ≤ g.countP (holds bs w) →
          ∃ d, (w, d) ∈ s.sent := by
        intro g h4
        have : 0 < g.countP (holds bs w) := by
          have : 0 < recovers g.length := by unfold recovers superquorum; omega
          omega
        obtain ⟨v, -, h5⟩ := List.countP_pos_iff.1 this
        obtain ⟨y, hy, h6⟩ := List.any_eq_true.1 h5
        simp only [Bool.and_eq_true, decide_eq_true_eq] at h6
        exact f.ballot y (cast y hy) w h6.2
      exact h3.elim (key _) (key _)
    · rw [h1] at hw; simp at hw
  · intro x hx
    rw [elections] at hx
    rcases List.mem_cons.1 hx with rfl | hx
    · refine ⟨bs, fun y hy => ⟨cast y hy, ?_⟩, takes⟩
      cases hl : y.late
      · rfl
      · have h1 := elects.1 _ (takes.own y hy)
        exact (unled (h1 ▸ f.late y (cast y hy) hl)).elim
    · exact f.won x hx

theorem send {w : W} (new : ∀ d, (w, d) ∉ s.sent) :
    Fair clash { s with sent := (w, s.dones) :: s.sent } := by
  have old : ∀ {x}, (∃ d, (x, d) ∈ s.sent) → ∃ d, (x, d) ∈ (w, s.dones) :: s.sent :=
    fun ⟨d, h1⟩ => ⟨d, List.mem_cons_of_mem _ h1⟩
  exact { f with
    led := fun t e he x hx => old (f.led t e he x hx)
    pool := fun v n hn => old (f.pool v n hn)
    ballot := fun b hb x hx => old (f.ballot b hb x hx)
    before := fun x ds hx d hd => by
      rcases List.mem_cons.1 hx with h1 | hx
      · simp only [Prod.mk.injEq] at h1; obtain ⟨rfl, rfl⟩ := h1
        refine ⟨hd, fun e he h1 => ?_⟩
        obtain ⟨d', h2⟩ := f.led _ e (List.mem_of_mem_take he) x h1
        exact new d' h2
      · exact f.before x ds hx d hd
    apart := fun x ds hx d hd hc u k hu hk hl n hn h1 => by
      rcases List.mem_cons.1 hx with h2 | hx
      · simp only [Prod.mk.injEq] at h2; obtain ⟨rfl, rfl⟩ := h2
        obtain ⟨d', h2⟩ := f.pool u n hn
        exact (new d' (h1 ▸ h2)).elim
      · exact f.apart x ds hx d hd hc u k hu hk hl n hn h1
    parted := fun x ds hx d hd hc u k hu hk b hb h1 h2 h3 h4 => by
      rcases List.mem_cons.1 hx with h5 | hx
      · simp only [Prod.mk.injEq] at h5; obtain ⟨rfl, rfl⟩ := h5
        obtain ⟨d', h2⟩ := f.ballot b hb x h4
        exact (new d' h2).elim
      · exact f.parted x ds hx d hd hc u k hu hk b hb h1 h2 h3 h4 }

/-- One that voted in this incarnation is in no earlier a term. -/
theorem voted {v : V} {b : Ballot V W C} (hb : b ∈ s.ballots) (hv : b.vote.voter = v)
    (hl : (s.base.rep v).loss ≤ b.vote.inc) : b.vote.req.term ≤ (s.base.rep v).term :=
  ((h.each v).vote _ (f.cast b hb) hv (Nat.le_trans (h.each v).life hl)).1

/-- `v` takes notes of `w` in its term. -/
theorem notes {v : V} {w : W} (sent : ∃ d, (w, d) ∈ s.sent)
    (apart : ∀ ds, (w, ds) ∈ s.sent → ∀ d ∈ ds, clash d.offer.write w → ∀ k,
      d.holders v = true → d.offer.names v = some k → (s.base.rep v).loss ≤ k →
      s.base.Gone v d.offer.term d.offer.write) :
    Fair clash { s with
      pool := fun u => if u = v then ⟨w, (s.base.rep v).term⟩ :: s.pool v else s.pool u } := by
  have cases_ : ∀ {u : V} {n : Note W},
      n ∈ (if u = v then ⟨w, (s.base.rep v).term⟩ :: s.pool v else s.pool u) →
      n ∈ s.pool u ∨ (u = v ∧ n = ⟨w, (s.base.rep v).term⟩) := by
    intro u n hn
    split at hn
    · next hu =>
      subst hu
      rcases List.mem_cons.1 hn with h1 | h1
      · exact .inr ⟨rfl, h1⟩
      · exact .inl h1
    · exact .inl hn
  exact { f with
    kept := fun n hn hl => (f.kept n hn hl).imp (fun ⟨x, hx, h1⟩ => ⟨x, by
      simp only; split
      · next hu => rw [hu] at hx; exact List.mem_cons_of_mem _ hx
      · exact hx, h1⟩) id
    held := fun u n hn b hb hv hl ht => by
      rcases cases_ hn with hn | ⟨rfl, rfl⟩
      · exact f.held u n hn b hb hv hl ht
      · have := f.voted h hb hv hl; simp only at ht; omega
    pool := fun u n hn => by
      rcases cases_ hn with hn | ⟨-, rfl⟩
      · exact f.pool u n hn
      · exact sent
    apart := fun x ds hx d hd hc u k hu hk hl n hn h1 => by
      rcases cases_ hn with hn | ⟨rfl, rfl⟩
      · exact f.apart x ds hx d hd hc u k hu hk hl n hn h1
      · simp only at h1; subst h1; exact apart ds hx d hd hc k hu hk hl }

/-- `v` tells a writer of a note that it holds. -/
theorem tell {v : V} {n : Note W} (held : n ∈ s.pool v) :
    Fair clash { s with
      noted := ⟨v, n.write, n.term, (s.base.rep v).inc⟩ :: s.noted } := by
  exact { f with
    kept := fun m hm hl => by
      rcases List.mem_cons.1 hm with rfl | hm
      · exact .inl ⟨n, held, rfl, Nat.le_refl _⟩
      · exact f.kept m hm hl
    inc := fun m hm => by
      rcases List.mem_cons.1 hm with rfl | hm
      · exact Nat.le_refl _
      · exact f.inc m hm
    brought := fun m hm b hb h1 h2 h3 h4 => by
      rcases List.mem_cons.1 hm with rfl | hm
      · exact .inl (f.held v n held b hb h1 (Nat.le_trans (h.each v).loss h4) h2)
      · exact f.brought m hm b hb h1 h2 h3 h4
    noted := fun d hd u hu =>
      let ⟨k, h1, h2⟩ := f.noted d hd u hu; ⟨k, h1, List.mem_cons_of_mem _ h2⟩ }

theorem note {v : V} {w : W} (sent : ∃ d, (w, d) ∈ s.sent)
    (free : ∀ n ∈ s.pool v, ¬ clash n.write w) :
    Fair clash { s with
      pool := fun u => if u = v then ⟨w, (s.base.rep v).term⟩ :: s.pool v else s.pool u
      noted := ⟨v, w, (s.base.rep v).term, (s.base.rep v).inc⟩ :: s.noted } := by
  have f' := f.notes h (v := v) (w := w) sent fun ds hw d hd hc k hu hk hl => by
    obtain ⟨k', h1, h2⟩ := f.noted d (f.before w ds hw d hd).1 v hu
    rw [hk] at h1; simp only [Option.some.injEq] at h1; subst h1
    rcases f.kept _ h2 hl with ⟨x, hx, h3, -⟩ | h3
    · exact (free x hx (h3 ▸ hc)).elim
    · exact h3
  exact f'.tell h (v := v) (n := ⟨w, (s.base.rep v).term⟩) (by simp)

/-- What the leader of `t` answered, it alone did. -/
theorem same {v : V} {o : Offer V W} (ho : o ∈ s.offers) (role : (s.base.rep v).role = .leader)
    (term : (s.base.rep v).term = o.term) : v = o.who := by
  obtain ⟨-, e, he, h1, h2, -⟩ := (h.each v).lead role
  obtain ⟨e', he', h3, h4⟩ := (f.offered o ho).led
  rw [← h2, ← h4, h.one e he e' he' (by omega)]

theorem record {v : V} {w : W} {k : Nat} (sent : ∃ d, (w, d) ∈ s.sent)
    (role : (s.base.rep v).role = .leader)
    (own : lastTerm ((s.base.rep v).log.take k) = (s.base.rep v).term)
    (held : (s.base.rep v).log.take k <+: (s.base.rep v).disk) :
    Fair clash { s with
      pool := fun u => if u = v then ⟨w, (s.base.rep v).term⟩ :: s.pool v else s.pool u } := by
  refine f.notes h sent fun ds hw d hd hc k' hu hk hl => .inl ?_
  have l := h.each v
  have O := f.offered _ (f.offer d (f.before w ds hw d hd).1)
  obtain ⟨h1, ⟨a, ha, h2, h3, h4, h5⟩, -⟩ := O.names v k' hk
  have h6 := l.ackTerm (l.ackLife a ha h2 h3 (by have := l.life; omega)) a ha h2 h3
  have h7 : (s.base.rep v).term ≠ d.offer.term := fun h7 =>
    h1 (f.same h (f.offer d (f.before w ds hw d hd).1) role h7)
  have h8 := l.log.lastTerm_mono h.capped (List.take_prefix k _)
  have h9 := l.disk.lastTerm_mono h.capped held
  left; simp only [Mark.le_def, ending_term]; omega

theorem forget {v : V} {n : Note W} {p : List (Note W)} {k t : Nat}
    (held : (s.base.rep v).log.take k <+: (s.base.rep v).disk)
    (led : s.base.Led t) (since : n.term ≤ t) (term : t ≤ (s.base.rep v).term)
    (from_ : (s.base.rep v).log.take k <+: s.base.led t)
    (settled : Settles n.write ((s.base.rep v).log.take k) ∨
      ∃ e ∈ (s.base.rep v).log.take k, e.payload = .blank ∧ n.term < e.term)
    (fewer : ∀ x ∈ p, x ∈ s.pool v) (rest : ∀ x ∈ s.pool v, x ∈ p ∨ x = n) :
    Fair clash { s with pool := fun u => if u = v then p else s.pool u } := by
  have less : ∀ {u : V} {x : Note W}, x ∈ (if u = v then p else s.pool u) → x ∈ s.pool u := by
    intro u x hx; split at hx
    · next hu => subst hu; exact fewer x hx
    · exact hx
  -- What it forgets, it needs no more.
  have gone : ∀ t', t' ≤ n.term → s.base.Gone v t' n.write := by
    intro t' ht
    have l := h.each v
    have fit := l.log.of_prefix (List.take_prefix k _)
    have h1 := l.further h.toWorld (List.take_prefix k _)
    have h2 := l.disk.ending_mono h.capped held
    generalize (s.base.rep v).log.take k = c at *
    have past : ∀ m, m ≤ ending c → (s.base.rep v).Past m := fun m hm =>
      .inl ⟨Mark.trans hm h1, Mark.trans hm h2⟩
    rcases Nat.lt_or_ge t' (lastTerm c) with h3 | h3
    · exact .inl (past _ (by simp only [Mark.le_def, ending_term]; omega))
    · rcases settled with h4 | ⟨e, he, -, h4⟩
      · rcases Nat.lt_or_eq_of_le h3 with h5 | h5
        · exact .inr (.inr ⟨t, c, by omega, term, led, from_, h5, h4⟩)
        · have ne : c ≠ [] := by obtain ⟨e, he, -⟩ := h4; exact List.ne_nil_of_mem he
          have h6 := fit.last ne
          rw [h5] at h6
          refine .inr (.inl ⟨c.length, h6.length_le, ?_, past _ ?_⟩)
          · rw [← List.prefix_iff_eq_take.1 h6]; exact h4
          · simp only [Mark.le_def, ending_term, ending_index]; omega
      · have := fit.le_last h.capped he; omega
  exact { f with
    kept := fun m hm hl => by
      rcases f.kept m hm hl with ⟨x, hx, h1, h2⟩ | h1
      · by_cases hu : m.who = v
        · rcases rest x (hu ▸ hx) with h3 | rfl
          · exact .inl ⟨x, by simp only [hu, ite_true]; exact h3, h1, h2⟩
          · right; rw [hu, ← h1]; exact gone _ h2
        · exact .inl ⟨x, by simp only [hu, ite_false]; exact hx, h1, h2⟩
      · exact .inr h1
    held := fun u x hx => f.held u x (less hx)
    pool := fun u x hx => f.pool u x (less hx)
    apart := fun w ds hw d hd hc u k hu hk hl x hx => f.apart w ds hw d hd hc u k hu hk hl x (less hx) }

theorem finish {d : Done V W} (offer : d.offer ∈ s.offers)
    (noted : ∀ u, d.holders u = true → ∃ k, d.offer.names u = some k ∧
      ⟨u, d.offer.write, d.offer.term, k⟩ ∈ s.noted)
    (enough : superquorum d.offer.voters.length ≤
      d.offer.voters.countP fun u => decide (u = d.offer.who) || d.holders u) :
    Fair clash { s with dones := d :: s.dones } :=
  { f with
    offer := fun x hx => by
      rcases List.mem_cons.1 hx with rfl | hx
      · exact offer
      · exact f.offer x hx
    noted := fun x hx => by
      rcases List.mem_cons.1 hx with rfl | hx
      · exact noted
      · exact f.noted x hx
    enough := fun x hx => by
      rcases List.mem_cons.1 hx with rfl | hx
      · exact enough
      · exact f.enough x hx
    before := fun w ds hw x hx =>
      ⟨List.mem_cons_of_mem _ (f.before w ds hw x hx).1, (f.before w ds hw x hx).2⟩ }

theorem offer_ {o : Offer V W} {p : Log V (Order W C)}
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
    Fair clash { s with offers := o :: s.offers } := by
  have l := h.each o.who
  obtain ⟨h1, h2, -, -⟩ := h.leads o.who role
  obtain ⟨-, e, he, h3, h4, -⟩ := l.lead role
  rw [← term] at h1 h2 h3
  have pos := h.led_pos h2
  refine { f with
    offered := fun x hx => (List.mem_cons.1 hx).elim (fun h0 => ?_) (f.offered x)
    offer := fun d hd => List.mem_cons_of_mem _ (f.offer d hd) }
  subst h0
  exact {
    led := ⟨e, he, h3, h4⟩
    index := by
      obtain ⟨a, ha, h5, -, h6, h7⟩ := held
      have := (h.told a ha h5).index; rw [h6, h7] at this; exact this
    entry := ⟨p, by rw [← h1]; exact entry, undropped⟩
    known := by
      have h5 := l.settled role (by omega) (by rw [← known, began, term])
      obtain ⟨c, hc, h6, h7, h8⟩ := h5
      have h9 : x.term ≤ c.term := by
        rw [← known] at h8
        rw [← began]
        refine Nat.le_trans ((h.fits c.term).lastTerm_mono h.capped (h8.trans (List.take_prefix _ _))) ?_
        rcases Classical.em (s.base.led c.term = []) with h9 | h9
        · rw [h9]; simp
        · obtain ⟨y, hy, h10⟩ := lastTerm_mem h9
          exact h10 ▸ h.capped _ y hy
      refine ⟨c, hc, h6, by omega, ?_⟩
      have h10 := h8.length_le
      have := l.commitLe
      simp only [List.length_take] at h10; omega
    began := by rw [← h1]; exact began
    voters := by
      rw [← h1]
      intro c h5 h6
      obtain ⟨q, hq⟩ := h6.trans (List.take_prefix _ _)
      have h7 : ∀ y ∈ q, y.isChange = false := by
        intro y hy
        cases h8 : y.isChange
        · rfl
        · obtain ⟨a, b, rfl⟩ := List.append_of_mem hy
          have h9 := calm (c ++ a) y b (by rw [← hq]; simp) h8
          have h10 := h5.length_le
          have := l.commitLe
          simp only [List.length_take, List.length_append] at *; omega
      have h8 := members_append_calm c h7
      rw [hq] at h8
      rw [← h8]; exact ⟨old, new⟩
    held := held
    names := fun u k hu => by
      obtain ⟨h5, h6, h7⟩ := names u k hu
      refine ⟨h5, h6, ?_⟩
      rintro n ⟨m, hm, h8, h9, ⟨j, h10, h11⟩, -⟩
      have := h7 m hm h8 h9 j h10; omega }

end Fair

/-! ## In every state -/

/-- All that holds. -/
structure Fast.Inv (initial : List V) (clash : W → W → Prop) (s : Fast V W C) : Prop where
  inv : Raft.Inv initial s.base
  firm : Firm s.base
  fair : Fair clash s

/-- An election appends to its leader's log alone. -/
theorem Step.appends {s s' : State V (Order W C)} (h : Inv initial s) (st : Step initial s s')
    {e : Election V (Order W C)} (new : s'.elections = e :: s.elections) :
    ∀ t, ∀ x ∈ s'.led t, (∃ t', x ∈ s.led t') ∨ x ∈ e.back ∨ x.payload = .blank := by
  cases st
  case elect v r bs back writes sent who role term inc cast won =>
    simp only [List.cons.injEq, and_true] at new
    subst new
    intro t x hx
    simp only [State.leads] at hx
    split at hx
    · rcases List.mem_append.1 hx with h1 | h1
      · -- What it stood with was some leader's.
        exact .inl ⟨_, ((h.each v).log.last (List.ne_nil_of_mem h1)).subset h1⟩
      · rcases List.mem_append.1 h1 with h1 | h1
        · exact .inr (.inl h1)
        · simp only [List.mem_singleton] at h1; subst h1; exact .inr (.inr rfl)
    · exact .inl ⟨t, hx⟩
  all_goals
    have := congrArg List.length new
    simp [State.put, State.leads] at this

theorem Fast.Inv.step {s s' : Fast V W C} (i : Fast.Inv initial clash s)
    (st : Fast.Step initial clash s s') : Fast.Inv initial clash s' := by
  obtain ⟨h, firm, f⟩ := i
  cases st with
  | move b p step votes elections fewer same writes =>
    refine ⟨h.step step, firm.step h (h.step step) step,
      f.move h (step.since h) fewer same ?_ (by rw [elections]; exact f.won)⟩
    intro t e he w hw
    rcases writes t e he with h1 | h1
    · exact f.led t e h1 w hw
    · exact h1 w hw
  | vote b x late step votes elections led is =>
    have g := step.since h
    refine ⟨h.step step, firm.step h (h.step step) step, f.vote h g votes elections led ?_ is⟩
    rcases g.cast with h1 | ⟨y, h1, h2⟩
    · rw [votes] at h1; have := congrArg List.length h1; simp at this
    · rw [votes] at h1; simp only [List.cons.injEq, and_true] at h1; exact h1 ▸ h2
  | elect b e bs step votes elections cast takes =>
    have h' := h.step step
    exact ⟨h', firm.step h h' step, f.elect h (step.since h) elections (step.unled h elections)
      (h'.won e (by rw [elections]; exact List.mem_cons_self)).elects
      (step.appends h elections) cast takes⟩
  | send w new => exact ⟨h, firm, f.send h new⟩
  | note v w sent role free => exact ⟨h, firm, f.note h sent free⟩
  | tell v n held => exact ⟨h, firm, f.tell h held⟩
  | record v w sent role k own held => exact ⟨h, firm, f.record h sent role own held⟩
  | forget v n p k t known held led since term from_ settled fewer rest =>
    exact ⟨h, firm, f.forget h held led since term from_ settled fewer rest⟩
  | offer o p role term entry undropped held known began old new calm names =>
    exact ⟨h, firm, f.offer_ h role term entry undropped held known began old new calm names⟩
  | finish d offer noted enough => exact ⟨h, firm, f.finish h offer noted enough⟩

theorem Fast.Reachable.inv {s : Fast V W C} (some : initial ≠ [])
    (r : Fast.Reachable initial clash s) : Fast.Inv initial clash s := by
  induction r with
  | start known => exact ⟨.start some known, .start known, .start known⟩
  | step _ st ih => exact ih.step st

end Raft
