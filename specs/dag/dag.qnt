// -*- mode: Bluespec; -*-

/// The BFT consensus on an uncertified DAG that replaces the rounds of
/// ranked proposers (`rounds/rounds.qnt`): the sparse DAG of Bluestreak
/// (Polyanskii, Vorobyev, Müller, "Bluestreak: Uncertified DAG BFT with
/// Sparse Metadata", IACR ePrint 2026/898) with the two-round fast path of
/// FinWhale (Ladelsky, Friedman, "FinWhale: An Optimally Resilient
/// Two-Round Terminating DAG Protocol", DISC 2026), over the commit rule
/// of Mysticeti (Babel et al., NDSS 2025). No code follows it yet: the
/// core that will names it, and runs of it will replay against that core.
///
/// Every member makes one block in each round. Each round has `Ranks`
/// leader slots, each with a member the schedule names.
///
/// - A block that leads no slot of its round refers to its author's block
///   of the round before, and to one block at most of each leader slot of
///   the round before: the reference is its vote for that block, and none
///   its vote to skip the slot.
/// - A block that leads a slot refers as well to the latest block it
///   holds of every member (the sweep), those of the round before among
///   them of a quorum (n - f) of members.
/// - A block of round r claims, of each leader slot of round r - 2, what
///   its author's DAG shows: that a quorum of members' blocks of round
///   r - 1 vote for a block of the slot (`CertCommit`), or that a quorum's
///   vote to skip it (`CertSkip`), or neither.
///
/// A member takes a block in once it holds what the block refers to and
/// blocks of the round before of a quorum, and has checked each claim of
/// the block against its own DAG. So every claim of a block a correct
/// member holds is true, whoever made the block.
///
/// For a slot (L, r), a member decides, the last slot first:
///
/// 1. `n - p` members' blocks of round r + 1 vote for a block: commit it
///    (the fast path, two message delays).
/// 2. A quorum's blocks of round r + 2 claim `CertCommit` of a block:
///    commit it.
/// 3. A quorum's blocks of round r + 2 claim `CertSkip`: skip the slot.
/// 4. Else the slot waits for an anchor: a committed slot of a round
///    after r + 2, the first that settles it, the skipped ones passed
///    over, and none past an undecided one. In the anchor's causal
///    history, a `CertCommit` claim commits its block and a `CertSkip`
///    claim skips the slot. With neither, a block of the slot is
///    eliminated when more than `f + p` members' blocks of round r + 1 in
///    the history do not vote for it, or, the leader having made two
///    blocks, `f + p` members' but the leader: the fast path cannot have
///    committed it. No block left skips the slot, one commits it, and
///    more leave it to the next anchor.
///
/// The decided slots up to the first undecided one are the output. Each
/// committed leader block commits the blocks of its causal history that
/// no earlier one committed: a sub-DAG, one height of the ledger.
///
/// Safety rests on quorums of members sharing a correct one, which makes
/// one block of a round. `CertCommit` claims of two blocks of a slot, or
/// of one and `CertSkip`, would each take a quorum's blocks of round
/// r + 1, so never both hold. A block the fast path committed has `n - p`
/// votes, `n - p - f` of them of correct members: every anchor's history
/// holds a quorum's blocks of round r + 1, so one of those votes and the
/// block; a quorum never votes to skip, and at most `f + p` members' do
/// not vote for it, so it is never eliminated, while every other block
/// lacks those votes. `n >= 3f + 2p - 1` makes that hold.
///
/// The model is at the level of the protocol, not of the bytes:
///
/// - Blocks are named by author, round and version: a correct author
///   makes version 0 alone, once a round, and keeps it across crashes
///   (the code syncs its own block before sending it), so crashes are
///   left out. A faulty author may make two blocks of a round, which make
///   it equivocate; more add nothing.
/// - The network is a pool of every block ever made. A member takes in a
///   block it may, in any order, or never.
/// - Time is left out: the leaders' timeouts make the protocol live, not
///   safe. A correct member moves to the next round on any quorum of the
///   round's blocks, at any time, and votes for a leader's block if it
///   holds one.
/// - The leaders' reputation changes who a slot's leader is, as a
///   function of the committed sequence that all members agree on; the
///   model fixes the schedule.
/// - The payload, the headers' attested state and the rule a member
///   stops by when idle are left out here.
/// - The model runs one epoch; changes of the committee come later.
module dag {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  const Replicas: Set[str]
  /// The replicas that may sign anything.
  const Faulty: Set[str]
  /// The faults the committee is set to tolerate (`Tolerance::faults`).
  const F: int
  /// The votes the fast path does without (`Tolerance::spare`).
  const P: int
  /// The last round anyone proposes in.
  const MaxRound: int
  /// The leader slots of each round.
  const Ranks: int
  /// Each round's leaders, slot by slot: `Leaders.get(r).get(k)`.
  const Leaders: int -> (int -> str)

  pure val Correct: Set[str] = Replicas.exclude(Faulty)
  pure val N: int = Replicas.size()
  /// The members whose blocks a leader sweeps, that back a claim, that
  /// claim a slot committed or skipped (`Tolerance::quorum`).
  pure val Quorum: int = N - F
  /// The votes that commit a block on the fast path
  /// (`Tolerance::fast_quorum`).
  pure val FastQuorum: int = N - P
  /// More members' blocks than this that do not vote for a block
  /// eliminate it (`Tolerance::unlocking` less one).
  pure val Opposing: int = F + P
  /// The most votes the fast path may do without: the most `p` with
  /// `n >= 3F + 2p - 1`, and no more than `F`.
  pure val FastP: int = {
    val most = (N - 3 * F + 1) / 2
    if (most < F) most else F
  }
  /// A faulty author's blocks of a round.
  pure val Versions: Set[int] = Set(0, 1)
  pure val Slots: int = MaxRound * Ranks

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Block = { author: str, round: int, version: int }
  type Slot = { round: int, rank: int }

  /// What a block claims of a leader slot two rounds before it.
  type Claim = NoClaim | CertCommit(Block) | CertSkip

  type Content = {
    refs: Set[Block],
    // By the rank of the slot, of the round two before.
    claims: int -> Claim,
  }

  /// A slot's decision.
  type Decision = Commit(Block) | Skip | Undecided

  /// How a member decided a slot: the states worth reaching.
  type Way =
    | FastCommit
    | SlowCommit
    | DirectSkip
    | ClaimedCommit
    | ClaimedSkip
    | SurvivorCommit
    | EliminatedSkip
    | Deferred

  type Decided = { decision: Decision, ways: Set[Way] }

  /// The search for the anchor that settles a slot.
  type Search = { settled: bool, found: Decided }

  /// What a correct member commits: the slots' decisions in order, and
  /// the sub-DAG each committed leader block commits.
  type Output = { decided: List[Decision], subdags: List[Set[Block]] }

  type Replica = {
    // The last round it proposed in.
    round: int,
    // The blocks it holds: its DAG.
    seen: Set[Block],
  }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// Every block made, with what it refers to and claims.
  var blocks: Block -> Content
  var replicas: str -> Replica
  /// Every output a correct member has given: the members' agreement and
  /// each one's sticking to what it gave.
  var outputs: Set[Output]
  /// How the members have decided slots so far.
  var ways: Set[Way]

  // ------------------------------------------------------------------
  // The DAG
  // ------------------------------------------------------------------

  pure def block(author: str, round: int): Block = { author: author, round: round, version: 0 }
  pure val Genesis: Set[Block] = Replicas.map(r => block(r, 0))
  pure val NoClaims: int -> Claim = 0.to(Ranks - 1).mapBy(_ => NoClaim)

  pure def authors(bs: Set[Block]): Set[str] = bs.map(b => b.author)

  /// The slot of number `i`, the slots numbered in their order.
  pure def slotOf(i: int): Slot = { round: 1 + i / Ranks, rank: i % Ranks }
  pure def leaderOf(slot: Slot): str = Leaders.get(slot.round).get(slot.rank)
  pure def inSlot(b: Block, slot: Slot): bool = b.author == leaderOf(slot) and b.round == slot.round
  /// The leader slots of `round`: genesis has none.
  pure def slotsOf(round: int): Set[Slot] =
    if (round < 1) Set() else 0.to(Ranks - 1).map(k => { round: round, rank: k })
  pure def leads(author: str, round: int): bool = slotsOf(round).exists(s => leaderOf(s) == author)

  /// The block of `bs` its author made first: of the blocks of one slot,
  /// the one a decision picks, should two qualify (which `safety` rules
  /// out).
  pure def first(bs: Set[Block]): Block = bs.filter(b => bs.forall(c => b.version <= c.version)).getOnlyElement()

  def refs(b: Block): Set[Block] = blocks.get(b).refs
  def claimOf(b: Block, rank: int): Claim = blocks.get(b).claims.get(rank)

  /// The members whose blocks in `dag` vote for `t`.
  def supporters(dag: Set[Block], t: Block): Set[str] =
    authors(dag.filter(x => x.round == t.round + 1 and refs(x).contains(t)))

  /// The members with a block in `dag` of the round after `slot` that
  /// does not vote for `t`.
  def opponents(dag: Set[Block], slot: Slot, t: Block): Set[str] =
    authors(dag.filter(x => x.round == slot.round + 1 and not(refs(x).contains(t))))

  /// The members with a block in `dag` that votes to skip `slot`.
  def skippers(dag: Set[Block], slot: Slot): Set[str] =
    authors(dag.filter(x => x.round == slot.round + 1 and refs(x).forall(p => not(inSlot(p, slot)))))

  /// The members with a block in `dag`, two rounds after `slot`, that
  /// claims `claim` of it.
  def claimers(dag: Set[Block], slot: Slot, claim: Claim): Set[str] =
    authors(dag.filter(c => c.round == slot.round + 2 and claimOf(c, slot.rank) == claim))

  /// What `dag` shows of `slot`: the claim a correct member with that DAG
  /// makes two rounds on.
  def shown(dag: Set[Block], slot: Slot): Claim = {
    val backed = dag.filter(t => inSlot(t, slot) and supporters(dag, t).size() >= Quorum)
    if (backed != Set()) CertCommit(first(backed))
    else if (skippers(dag, slot).size() >= Quorum) CertSkip
    else NoClaim
  }

  /// The claims a correct member with `dag` makes in `round`.
  def claimsIn(dag: Set[Block], round: int): int -> Claim =
    if (round < 3) NoClaims else 0.to(Ranks - 1).mapBy(k => shown(dag, { round: round - 2, rank: k }))

  /// Whether `content` may be that of `b`, whatever DAG it is seen from:
  /// it refers to earlier blocks, one of an author and round at most, its
  /// author's of the round before among them; no further unless it leads,
  /// but to blocks of the leader slots of the round before; and if it
  /// leads, to blocks of the round before of a quorum.
  pure def wellFormed(b: Block, content: Content): bool = and {
    b.round >= 1,
    content.refs.forall(p => p.round < b.round),
    content.refs.forall(p => content.refs.forall(q => (p.author == q.author and p.round == q.round) implies p == q)),
    content.refs.exists(p => p.author == b.author and p.round == b.round - 1),
    leads(b.author, b.round) or content.refs.forall(p =>
      p.round == b.round - 1 and (p.author == b.author or leads(p.author, p.round))
    ),
    not(leads(b.author, b.round)) or b.round == 1
      or authors(content.refs.filter(p => p.round == b.round - 1)).size() >= Quorum,
    b.round >= 3 or content.claims == NoClaims,
  }

  /// Whether a member with `dag` takes `b` in: it holds what `b` refers
  /// to and a quorum's blocks of the round before, and each claim of `b`
  /// is true of its own DAG.
  def acceptable(dag: Set[Block], b: Block): bool = and {
    wellFormed(b, blocks.get(b)),
    refs(b).subseteq(dag),
    b.round < 2 or authors(dag.filter(p => p.round == b.round - 1)).size() >= Quorum,
    0.to(Ranks - 1).forall(k => {
      val slot = { round: b.round - 2, rank: k }
      match claimOf(b, k) {
        | NoClaim => true
        | CertCommit(t) => dag.contains(t) and inSlot(t, slot) and supporters(dag, t).size() >= Quorum
        | CertSkip => skippers(dag, slot).size() >= Quorum
      }
    }),
  }

  /// `dag` with the blocks of `bs` a member with it takes in, each once
  /// it may: a block may wait for another of `bs`.
  def taking(dag: Set[Block], bs: Set[Block]): Set[Block] =
    range(0, MaxRound + 1).foldl(dag, (had, _) => had.union(bs.filter(b => acceptable(had, b))))

  /// `b` and every block it reaches through references.
  def history(b: Block): Set[Block] =
    range(0, b.round + 1).foldl({ reach: Set(b), front: Set(b) }, (acc, _) => {
      val older = acc.front.fold(Set(), (found, x) => found.union(refs(x)))
      { reach: acc.reach.union(older), front: older }
    }).reach

  /// Whether the blocks of `reached` show that the fast path cannot have
  /// committed `t`.
  def eliminated(reached: Set[Block], slot: Slot, t: Block): bool = {
    val against = opponents(reached, slot, t)
    or {
      against.size() > Opposing,
      and {
        reached.filter(d => inSlot(d, slot)).size() >= 2,
        against.exclude(Set(leaderOf(slot))).size() >= Opposing,
      },
    }
  }

  /// What the committed anchor `a` settles of `slot`, if it does.
  def anchored(a: Block, slot: Slot): Search = {
    val reached = history(a)
    val claimed = reached.filter(t => inSlot(t, slot) and claimers(reached, slot, CertCommit(t)) != Set())
    if (claimed != Set())
      { settled: true, found: { decision: Commit(first(claimed)), ways: Set(ClaimedCommit) } }
    else if (claimers(reached, slot, CertSkip) != Set())
      { settled: true, found: { decision: Skip, ways: Set(ClaimedSkip) } }
    else {
      val survivors = reached.filter(t => inSlot(t, slot) and not(eliminated(reached, slot, t)))
      if (survivors == Set())
        { settled: true, found: { decision: Skip, ways: Set(EliminatedSkip) } }
      else if (survivors.size() == 1)
        { settled: true, found: { decision: Commit(first(survivors)), ways: Set(SurvivorCommit) } }
      else
        { settled: false, found: { decision: Undecided, ways: Set(Deferred) } }
    }
  }

  /// Slot `i`'s decision by the anchors after it, whose decisions are
  /// `later`.
  def indirect(later: int -> Decision, i: int): Decided = {
    val slot = slotOf(i)
    range(i + 1, Slots).foldl({ settled: false, found: { decision: Undecided, ways: Set() } }, (search, j) =>
      if (search.settled or slotOf(j).round < slot.round + 3) search
      else match later.get(j) {
        | Skip => search
        | Undecided => { ...search, settled: true }
        | Commit(a) => {
          val by = anchored(a, slot)
          { settled: by.settled, found: { ...by.found, ways: search.found.ways.union(by.found.ways) } }
        }
      }
    ).found
  }

  /// Slot `i`'s decision in `dag`, by the decisions `later` of the slots
  /// after it, with how it was reached.
  def decide(dag: Set[Block], later: int -> Decision, i: int): Decided = {
    val slot = slotOf(i)
    val candidates = dag.filter(t => inSlot(t, slot))
    val fast = candidates.filter(t => supporters(dag, t).size() >= FastQuorum)
    val slow = candidates.filter(t => claimers(dag, slot, CertCommit(t)).size() >= Quorum)
    if (fast != Set()) { decision: Commit(first(fast)), ways: Set(FastCommit) }
    else if (slow != Set()) { decision: Commit(first(slow)), ways: Set(SlowCommit) }
    else if (claimers(dag, slot, CertSkip).size() >= Quorum) { decision: Skip, ways: Set(DirectSkip) }
    else indirect(later, i)
  }

  /// Every slot's decision in `dag`, decided from the last slot back to
  /// the first, with the ways they were reached.
  def decisions(dag: Set[Block]): { decided: int -> Decision, ways: Set[Way] } =
    range(0, Slots).foldl({ decided: Map(), ways: Set() }, (acc, j) => {
      val i = Slots - 1 - j
      val d = decide(dag, acc.decided, i)
      { decided: acc.decided.put(i, d.decision), ways: acc.ways.union(d.ways) }
    })

  /// The slots' decisions up to the first undecided one.
  pure def decidedPrefix(each: int -> Decision): List[Decision] =
    range(0, Slots).foldl(List(), (out, i) =>
      if (out.length() == i and each.get(i) != Undecided) out.append(each.get(i)) else out
    )

  /// The sub-DAG each committed leader block of `decided` commits.
  def subdagsOf(decided: List[Decision]): List[Set[Block]] =
    decided.foldl({ out: List(), done: Set() }, (acc, d) =>
      match d {
        | Commit(b) => {
          val fresh = history(b).exclude(acc.done)
          { out: acc.out.append(fresh), done: acc.done.union(fresh) }
        }
        | Skip => acc
        | Undecided => acc
      }
    ).out

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action init = all {
    blocks' = Genesis.mapBy(_ => { refs: Set(), claims: NoClaims }),
    replicas' = Correct.mapBy(_ => { round: 0, seen: Genesis }),
    outputs' = Set(),
    ways' = Set(),
  }

  /// The blocks of `dag` before `round`, one of an author and round:
  /// version `pick` where `dag` holds two.
  pure def picked(dag: Set[Block], round: int, pick: int): Set[Block] = {
    val earlier = dag.filter(b => b.round < round)
    earlier.filter(b => b.version == pick or not(earlier.contains({ ...b, version: pick })))
  }

  /// What a member with `dag` refers to from its block of `round` after
  /// `own`: to `own`, to a block it holds of each leader slot of the
  /// round before, and if it leads to the latest block it holds of every
  /// member.
  pure def referred(dag: Set[Block], own: Block, round: int, pick: int): Set[Block] = {
    val others = picked(dag, round, pick).filter(b => b.author != own.author)
    val votes = others.filter(b => b.round == round - 1 and leads(b.author, b.round))
    val tips = others.filter(b => others.forall(c => c.author != b.author or c.round <= b.round))
    if (leads(own.author, round)) Set(own).union(votes).union(tips) else Set(own).union(votes)
  }

  /// Correct member `v` proposes in the round after its last, once it
  /// holds a quorum's blocks of that one, with `pick` for the block of an
  /// equivocating author to refer to.
  action propose(v: str, pick: int): bool = {
    val s = replicas.get(v)
    val r = s.round + 1
    val b = block(v, r)
    all {
      r <= MaxRound,
      r == 1 or authors(s.seen.filter(p => p.round == r - 1)).size() >= Quorum,
      blocks' = blocks.put(b, { refs: referred(s.seen, block(v, r - 1), r, pick), claims: claimsIn(s.seen, r) }),
      replicas' = replicas.set(v, { round: r, seen: s.seen.union(Set(b)) }),
      outputs' = outputs,
      ways' = ways,
    }
  }

  /// Correct member `v` takes in those of the blocks `bs` it may.
  action take(v: str, bs: Set[Block]): bool = {
    val s = replicas.get(v)
    val had = taking(s.seen, bs.intersect(blocks.keys()))
    all {
      had != s.seen,
      blocks' = blocks,
      replicas' = replicas.set(v, { ...s, seen: had }),
      outputs' = outputs,
      ways' = ways,
    }
  }

  /// Correct member `v` takes in the block `b`.
  action receive(v: str, b: Block): bool = all {
    blocks.keys().contains(b),
    acceptable(replicas.get(v).seen, b),
    take(v, Set(b)),
  }

  /// Correct member `v` decides what its DAG commits, and gives it.
  action commit(v: str): bool = {
    val each = decisions(replicas.get(v).seen)
    val decided = decidedPrefix(each.decided)
    all {
      blocks' = blocks,
      replicas' = replicas,
      outputs' = outputs.union(Set({ decided: decided, subdags: subdagsOf(decided) })),
      ways' = ways.union(each.ways),
    }
  }

  /// Faulty member `f` makes its block `version` of round `r` with any
  /// content: correct members take in none that is not well formed.
  action faultyPropose(f: str, r: int, version: int, content: Content): bool = {
    val b = { author: f, round: r, version: version }
    all {
      Faulty.contains(f),
      1 <= r and r <= MaxRound,
      not(blocks.keys().contains(b)),
      content.refs.subseteq(blocks.keys()),
      wellFormed(b, content),
      blocks' = blocks.put(b, content),
      replicas' = replicas,
      outputs' = outputs,
      ways' = ways,
    }
  }

  action correctStep = {
    nondet v = Correct.oneOf()
    val s = replicas.get(v)
    any {
      {
        nondet pick = Versions.oneOf()
        propose(v, pick)
      },
      {
        nondet b = blocks.keys().exclude(s.seen).oneOf()
        receive(v, b)
      },
      take(v, blocks.keys()),
      commit(v),
    }
  }

  /// A faulty member's block: what a correct member would refer to and
  /// claim from all the blocks made but those of `drop`, after either of
  /// its own blocks, with or without the claims.
  action faultyStep = {
    nondet f = Faulty.oneOf()
    nondet r = 1.to(MaxRound).oneOf()
    nondet version = Versions.oneOf()
    nondet before = Versions.oneOf()
    nondet pick = Versions.oneOf()
    nondet drop = Replicas.oneOf()
    nondet claiming = Set(true, false).oneOf()
    val own = { author: f, round: r - 1, version: before }
    val dag = blocks.keys().filter(b => b.author != drop)
    all {
      blocks.keys().contains(own),
      faultyPropose(f, r, version, {
        refs: referred(dag, own, r, pick),
        claims: if (claiming) claimsIn(dag, r) else NoClaims,
      }),
    }
  }

  action step = any {
    correctStep,
    faultyStep,
  }

  // ------------------------------------------------------------------
  // Invariants
  // ------------------------------------------------------------------

  pure def prefix(a: List[t], b: List[t]): bool =
    a.length() <= b.length() and a.indices().forall(i => a[i] == b[i])

  pure def consistent(a: List[t], b: List[t]): bool = prefix(a, b) or prefix(b, a)

  /// Every two outputs, of two members or of one at two times, decide
  /// the slots alike as far as both go.
  val agreement: bool = outputs.forall(a => outputs.forall(b => consistent(a.decided, b.decided)))

  /// And commit the same sub-DAGs, one height each, in the same order.
  val ordered: bool = outputs.forall(a => outputs.forall(b => consistent(a.subdags, b.subdags)))

  /// A correct member makes one block a round, well formed.
  val proposesOnce: bool =
    blocks.keys().forall(b => (Correct.contains(b.author) and b.round >= 1) implies and {
      b.version == 0,
      b.round <= replicas.get(b.author).round,
      wellFormed(b, blocks.get(b)),
    })

  /// The blocks correct members hold.
  val kept: Set[Block] = Correct.fold(Set(), (every, v) => every.union(replicas.get(v).seen))

  /// The blocks correct members hold claim no two things of a slot.
  val claimsAgree: bool =
    kept.forall(a => kept.forall(b => 0.to(Ranks - 1).forall(k =>
      (a.round == b.round and claimOf(a, k) != NoClaim and claimOf(b, k) != NoClaim)
        implies claimOf(a, k) == claimOf(b, k)
    )))

  /// A correct member's DAG holds what its blocks refer to.
  val closed: bool = Correct.forall(v => replicas.get(v).seen.forall(b => refs(b).subseteq(replicas.get(v).seen)))

  val safety: bool = and {
    agreement,
    ordered,
    proposesOnce,
    claimsAgree,
    closed,
  }

  // ------------------------------------------------------------------
  // States worth reaching
  // ------------------------------------------------------------------

  /// Each way of deciding a slot is reached: broken by a run that does.
  val noFastCommit: bool = not(ways.contains(FastCommit))
  val noSlowCommit: bool = not(ways.contains(SlowCommit))
  val noDirectSkip: bool = not(ways.contains(DirectSkip))
  val noClaimedCommit: bool = not(ways.contains(ClaimedCommit))
  val noClaimedSkip: bool = not(ways.contains(ClaimedSkip))
  val noSurvivorCommit: bool = not(ways.contains(SurvivorCommit))
  val noEliminatedSkip: bool = not(ways.contains(EliminatedSkip))
  val noDeferred: bool = not(ways.contains(Deferred))

  /// The parameters are those `Tolerance` derives.
  pure val tolerated: bool = and {
    N >= 1,
    0 <= F and 3 * F + 1 <= N,
    0 <= P and P <= FastP,
  }
}

/// Four members' leaders in turn: n1 leads round 1 first, n2 second, and
/// so on.
module four {
  pure val Order: int -> (int -> str) = Map(
    1 -> Map(0 -> "n1", 1 -> "n2"),
    2 -> Map(0 -> "n2", 1 -> "n3"),
    3 -> Map(0 -> "n3", 1 -> "n4"),
    4 -> Map(0 -> "n4", 1 -> "n1"),
    5 -> Map(0 -> "n1", 1 -> "n2"),
    6 -> Map(0 -> "n2", 1 -> "n3"),
  )
}

/// Four members, n1 faulty, one leader a round.
module n4f1 {
  import four.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    F = 1,
    P = 1,
    MaxRound = 6,
    Ranks = 1,
    Leaders = Order,
  ).*

  run toleratedTest = assert(tolerated)
}

/// n4f1 without faults: every run is of correct members.
module n4f0 {
  import four.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set(),
    F = 1,
    P = 1,
    MaxRound = 6,
    Ranks = 1,
    Leaders = Order,
  ).*

  run toleratedTest = assert(tolerated)
}

/// n4f1 with two leaders a round.
module n4f1k2 {
  import four.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    F = 1,
    P = 1,
    MaxRound = 5,
    Ranks = 2,
    Leaders = Order,
  ).*

  run toleratedTest = assert(tolerated)
}
