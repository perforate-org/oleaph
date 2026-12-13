// -*- mode: Bluespec; -*-

/// The BFT consensus on an uncertified DAG that replaces the rounds of
/// ranked proposers (`rounds/rounds.qnt`): Mysticeti-C (Babel, Chursin,
/// Danezis, Kichidis, Kokoris-Kogias, Koshy, Sonnino, Tian, "Mysticeti:
/// Reaching the Limits of Latency with Uncertified DAGs", NDSS 2025), as
/// the design's "DAG" part lays it out. No code follows it yet: the core
/// that will (D2) names it, and runs of it will replay against that core.
///
/// Every replica proposes one block in each round. A block of round r
/// refers to blocks of round r - 1 of at least a quorum (n - F) of
/// authors, its author's own first, one block of each author at most. A
/// reference is the vote: no block is certified, and a block's one
/// signature is its author's.
///
/// Each round has `Ranks` leader slots, each with an author the schedule
/// names. For a block b of a slot (A, r):
///
/// - A block of round r + 1 supports b if it refers to b (to the first of
///   A's blocks of round r it refers to, should A have equivocated).
/// - A block of round r + 2 certifies b if it refers to a quorum of
///   authors' blocks that support b.
/// - A replica commits b directly once its DAG holds a quorum of authors'
///   blocks that certify b, and skips the slot directly once it holds a
///   quorum of authors' blocks of round r + 1 that refer to no block of
///   (A, r).
/// - Otherwise the slot waits for an anchor: the first slot of a round
///   after r + 2 that is not skipped. A committed anchor commits b if a
///   block of its causal history certifies b, and skips the slot if none
///   does; an undecided one leaves the slot undecided.
///
/// The replica decides the slots from the last back to the first, so that
/// each anchor is decided before the slots that wait on it, and commits
/// them in order up to the first undecided one. Each committed leader
/// block commits the blocks of its causal history that no earlier one
/// committed: a sub-DAG, which the code applies as one height of the
/// ledger.
///
/// Safety rests on quorums of authors sharing a correct one, which makes
/// one block of a round. Two blocks of a slot are never both certified,
/// since a correct block refers to one of them at most; and a slot that a
/// quorum certifies a block of, a quorum cannot skip. A replica that
/// commits b directly holds a quorum certifying it; a later committed
/// leader block refers, through a correct block of round r + 3, to a
/// correct certifying block, which every replica sees in its history, so
/// the indirect rule commits b too.
///
/// The model is at the level of the protocol, not of the bytes:
///
/// - Blocks are named by author, round and version: a correct author
///   makes version 0 alone, once a round, and keeps it across crashes
///   (the code syncs its own block before sending it), so crashes are
///   left out. A faulty author may make two blocks of a round, which make
///   it equivocate; more add nothing.
/// - A block refers to blocks of the round before alone. The protocol
///   lets one refer further back as well, which changes no rule here: a
///   reference further back is neither a support nor a certificate.
/// - The network is a pool of every block ever made. A replica takes in a
///   block once it holds the block's references, in any order, or never.
/// - Time is left out: the leaders' timeouts make the protocol live, not
///   safe. A correct replica moves to the next round on any quorum of the
///   round's blocks, at any time.
/// - The leaders' reputation (HammerHead) changes who a slot's author is,
///   as a function of the committed sequence that all replicas agree on;
///   the model fixes the schedule.
/// - The model runs one epoch; changes of the committee come later.
module dag {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  const Replicas: Set[str]
  /// The replicas that may sign anything.
  const Faulty: Set[str]
  /// The last round anyone proposes in.
  const MaxRound: int
  /// The leader slots of each round.
  const Ranks: int
  /// Each round's leaders, slot by slot: `Leaders.get(r).get(k)`.
  const Leaders: int -> (int -> str)

  pure val Correct: Set[str] = Replicas.exclude(Faulty)
  /// The faults the committee tolerates.
  pure val F: int = (Replicas.size() - 1) / 3
  /// The authors whose blocks a block refers to, certify a block, commit
  /// or skip a slot.
  pure val Quorum: int = Replicas.size() - F
  /// A faulty author's blocks of a round.
  pure val Versions: Set[int] = Set(0, 1)
  pure val Slots: int = MaxRound * Ranks

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Block = { author: str, round: int, version: int }
  type Slot = { round: int, rank: int }

  /// A slot's decision.
  type Decision = Commit(Block) | Skip | Undecided

  /// How a replica decided a slot: the states worth reaching.
  type Way = DirectCommit | DirectSkip | IndirectCommit | IndirectSkip

  /// The search for a slot's anchor, among the slots after it.
  type Search = Looking | Anchored(Decision)

  /// What a correct replica commits: the slots' decisions in order, and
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

  /// Every block made, with the blocks it refers to.
  var blocks: Block -> Set[Block]
  var replicas: str -> Replica
  /// Every output a correct replica has given: the replicas' agreement
  /// and each one's sticking to what it gave.
  var outputs: Set[Output]
  /// How the replicas have decided slots so far.
  var ways: Set[Way]

  // ------------------------------------------------------------------
  // The DAG
  // ------------------------------------------------------------------

  pure def block(author: str, round: int): Block = { author: author, round: round, version: 0 }
  pure val Genesis: Set[Block] = Replicas.map(r => block(r, 0))

  pure def authors(bs: Set[Block]): Set[str] = bs.map(b => b.author)

  /// The slot of number `i`, the slots numbered in their order.
  pure def slotOf(i: int): Slot = { round: 1 + i / Ranks, rank: i % Ranks }
  pure def leaderOf(slot: Slot): str = Leaders.get(slot.round).get(slot.rank)
  pure def inSlot(b: Block, slot: Slot): bool = b.author == leaderOf(slot) and b.round == slot.round

  /// The block of `bs` its author made first: of the blocks of one slot,
  /// the one a decision picks, should two qualify (which `safety` rules
  /// out).
  pure def first(bs: Set[Block]): Block = bs.filter(b => bs.forall(c => b.version <= c.version)).getOnlyElement()

  def refs(b: Block): Set[Block] = blocks.get(b)

  /// `c` supports `b`: of the blocks of `b`'s author and round, `c` refers
  /// to `b` first.
  def supports(c: Block, b: Block): bool = and {
    refs(c).contains(b),
    refs(c).forall(p => (p.author == b.author and p.round == b.round) implies b.version <= p.version),
  }

  /// `c` certifies `b`: it refers to a quorum of authors' blocks that
  /// support `b`.
  def certifies(c: Block, b: Block): bool = and {
    c.round == b.round + 2,
    authors(refs(c).filter(p => supports(p, b))).size() >= Quorum,
  }

  /// `b` and every block it reaches through references.
  def history(b: Block): Set[Block] =
    0.to(b.round).fold({ reach: Set(b), front: Set(b) }, (acc, _) => {
      val older = acc.front.fold(Set(), (found, x) => found.union(refs(x)))
      { reach: acc.reach.union(older), front: older }
    }).reach

  /// The DAG `dag` commits `b` directly: a quorum of authors certify it.
  def directlyCommits(dag: Set[Block], b: Block): bool =
    authors(dag.filter(c => certifies(c, b))).size() >= Quorum

  /// The DAG `dag` skips `slot` directly: a quorum of authors of the
  /// round after refer to no block of the slot.
  def directlySkips(dag: Set[Block], slot: Slot): bool =
    authors(dag.filter(c => c.round == slot.round + 1 and refs(c).forall(p => not(inSlot(p, slot))))).size() >= Quorum

  /// The anchor of slot `i`, by the decisions `later` of the slots after
  /// it: the decision of the first slot of a round after `i`'s round + 2
  /// that is not skipped, or undecided if none is.
  pure def anchor(later: int -> Decision, i: int): Decision = {
    val search = (i + 1).to(Slots - 1).fold(Looking, (found, j) =>
      match found {
        | Looking =>
          if (slotOf(j).round >= slotOf(i).round + 3 and later.get(j) != Skip) Anchored(later.get(j))
          else Looking
        | Anchored(_) => found
      }
    )
    match search {
      | Looking => Undecided
      | Anchored(d) => d
    }
  }

  /// Slot `i`'s decision in the DAG `dag`, by the decisions `later` of the
  /// slots after it, with how it was reached.
  def decide(dag: Set[Block], later: int -> Decision, i: int): { decision: Decision, way: Set[Way] } = {
    val slot = slotOf(i)
    val candidates = dag.filter(b => inSlot(b, slot))
    val direct = candidates.filter(b => directlyCommits(dag, b))
    if (direct != Set()) { decision: Commit(first(direct)), way: Set(DirectCommit) }
    else if (directlySkips(dag, slot)) { decision: Skip, way: Set(DirectSkip) }
    else match anchor(later, i) {
      | Commit(a) =>
        val reached = history(a)
        val certified = candidates.filter(b => reached.exists(c => certifies(c, b)))
        if (certified != Set()) { decision: Commit(first(certified)), way: Set(IndirectCommit) }
        else { decision: Skip, way: Set(IndirectSkip) }
      | Skip => { decision: Undecided, way: Set() }
      | Undecided => { decision: Undecided, way: Set() }
    }
  }

  /// Every slot's decision in the DAG `dag`, decided from the last slot
  /// back to the first, with the ways they were reached.
  def decisions(dag: Set[Block]): { decided: int -> Decision, ways: Set[Way] } =
    0.to(Slots - 1).fold({ decided: Map(), ways: Set() }, (acc, j) => {
      val i = Slots - 1 - j
      val d = decide(dag, acc.decided, i)
      { decided: acc.decided.put(i, d.decision), ways: acc.ways.union(d.way) }
    })

  /// What the DAG `dag` commits: the slots' decisions up to the first
  /// undecided one, and the sub-DAG of each committed leader block.
  def output(dag: Set[Block]): Output = {
    val each = decisions(dag).decided
    val decided = 0.to(Slots - 1).fold(List(), (out, i) =>
      if (out.length() == i and each.get(i) != Undecided) out.append(each.get(i)) else out
    )
    val subdags = decided.foldl({ out: List(), done: Set() }, (acc, d) =>
      match d {
        | Commit(b) =>
          val fresh = history(b).exclude(acc.done)
          { out: acc.out.append(fresh), done: acc.done.union(fresh) }
        | Skip => acc
        | Undecided => acc
      }
    ).out
    { decided: decided, subdags: subdags }
  }

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action init = all {
    blocks' = Genesis.mapBy(_ => Set()),
    replicas' = Correct.mapBy(_ => { round: 0, seen: Genesis }),
    outputs' = Set(),
    ways' = Set(),
  }

  /// Correct replica `v` proposes in the round after its last, on the
  /// blocks `parents` of the round before that it holds: its own first,
  /// one of each author, of a quorum of authors.
  action propose(v: str, parents: Set[Block]): bool = {
    val s = replicas.get(v)
    val r = s.round + 1
    val b = block(v, r)
    all {
      r <= MaxRound,
      parents.subseteq(s.seen),
      parents.forall(p => p.round == r - 1),
      parents.contains(block(v, r - 1)),
      authors(parents).size() == parents.size(),
      parents.size() >= Quorum,
      blocks' = blocks.put(b, parents),
      replicas' = replicas.set(v, { round: r, seen: s.seen.union(Set(b)) }),
      outputs' = outputs,
      ways' = ways,
    }
  }

  /// Correct replica `v` takes in the blocks `bs`, whose references it
  /// holds or takes in with them.
  action receive(v: str, bs: Set[Block]): bool = {
    val s = replicas.get(v)
    all {
      bs != Set(),
      bs.subseteq(blocks.keys()),
      bs.forall(b => refs(b).subseteq(s.seen.union(bs))),
      not(bs.subseteq(s.seen)),
      blocks' = blocks,
      replicas' = replicas.set(v, { ...s, seen: s.seen.union(bs) }),
      outputs' = outputs,
      ways' = ways,
    }
  }

  /// Correct replica `v` decides what its DAG commits, and gives it.
  action commit(v: str): bool = {
    val dag = replicas.get(v).seen
    all {
      blocks' = blocks,
      replicas' = replicas,
      outputs' = outputs.union(Set(output(dag))),
      ways' = ways.union(decisions(dag).ways),
    }
  }

  /// Faulty replica `f` makes its block `version` of round `r` on any
  /// blocks of the round before of a quorum of authors: any other block
  /// correct replicas do not take in.
  action faultyPropose(f: str, r: int, version: int, parents: Set[Block]): bool = {
    val b = { author: f, round: r, version: version }
    all {
      Faulty.contains(f),
      1 <= r and r <= MaxRound,
      not(blocks.keys().contains(b)),
      parents.subseteq(blocks.keys()),
      parents.forall(p => p.round == r - 1),
      authors(parents).size() >= Quorum,
      blocks' = blocks.put(b, parents),
      replicas' = replicas,
      outputs' = outputs,
      ways' = ways,
    }
  }

  /// The blocks a correct replica `v` proposes on in the round after
  /// `s.round`: one block of each author of the round before it holds,
  /// version `pick` of an author it holds two of, and none of `drop`'s
  /// unless `drop` is `v`.
  pure def chosen(v: str, s: Replica, drop: str, pick: int): Set[Block] = {
    val held = s.seen.filter(b => b.round == s.round and b.author != drop or b == block(v, s.round))
    held.filter(b => b.version == pick or not(held.contains({ ...b, version: pick })))
  }

  action correctStep = {
    nondet v = Correct.oneOf()
    val s = replicas.get(v)
    any {
      {
        nondet drop = Replicas.oneOf()
        nondet pick = Versions.oneOf()
        propose(v, chosen(v, s, drop, pick))
      },
      {
        nondet b = blocks.keys().exclude(s.seen).oneOf()
        receive(v, Set(b))
      },
      commit(v),
    }
  }

  action faultyStep = {
    nondet f = Faulty.oneOf()
    nondet r = 1.to(MaxRound).oneOf()
    nondet version = Versions.oneOf()
    nondet parents = blocks.keys().filter(b => b.round == r - 1).powerset().oneOf()
    faultyPropose(f, r, version, parents)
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

  /// Every two outputs, of two replicas or of one at two times, decide
  /// the slots alike as far as both go.
  val agreement: bool = outputs.forall(a => outputs.forall(b => consistent(a.decided, b.decided)))

  /// And commit the same sub-DAGs, one height each, in the same order.
  val ordered: bool = outputs.forall(a => outputs.forall(b => consistent(a.subdags, b.subdags)))

  /// A correct replica makes one block a round, each on a quorum of
  /// authors' blocks of the round before, its own first.
  val proposesOnce: bool =
    blocks.keys().forall(b => Correct.contains(b.author) implies and {
      b.version == 0,
      b.round <= replicas.get(b.author).round,
      b.round == 0 or refs(b).contains(block(b.author, b.round - 1)),
      authors(refs(b)).size() == refs(b).size(),
    })

  val safety: bool = and {
    agreement,
    ordered,
    proposesOnce,
  }

  // ------------------------------------------------------------------
  // States worth reaching
  // ------------------------------------------------------------------

  /// A replica committed a slot directly, skipped one directly, committed
  /// one through an anchor, skipped one through an anchor.
  val noDirectCommit: bool = not(ways.contains(DirectCommit))
  val noDirectSkip: bool = not(ways.contains(DirectSkip))
  val noIndirectCommit: bool = not(ways.contains(IndirectCommit))
  val noIndirectSkip: bool = not(ways.contains(IndirectSkip))

  /// A faulty leader equivocated in a slot, and a replica committed one of
  /// its blocks there.
  val noEquivocationCommitted: bool = outputs.forall(o => o.decided.indices().forall(i =>
    match o.decided[i] {
      | Commit(b) => not(blocks.keys().exists(c => c.author == b.author and c.round == b.round and c != b))
      | Skip => true
      | Undecided => true
    }
  ))
}

/// Each round's two leaders in turn: n1 leads round 1 first, n2 second,
/// and so on.
module schedule {
  pure val Order: int -> (int -> str) = Map(
    1 -> Map(0 -> "n1", 1 -> "n2"),
    2 -> Map(0 -> "n2", 1 -> "n3"),
    3 -> Map(0 -> "n3", 1 -> "n4"),
    4 -> Map(0 -> "n4", 1 -> "n1"),
    5 -> Map(0 -> "n1", 1 -> "n2"),
    6 -> Map(0 -> "n2", 1 -> "n3"),
  )
}

/// Four replicas, n1 faulty.
module n4f1 {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    MaxRound = 6,
    Ranks = 2,
    Leaders = Order,
  ).*

  pure def b(author: str, round: int): Block = block(author, round)
  /// A faulty author's second block of a round.
  pure def e(author: str, round: int): Block = { author: author, round: round, version: 1 }
  pure def g: Set[Block] = Genesis

  /// Round 1: n1, the faulty leader, makes two blocks, and the others one
  /// each, all on the genesis blocks.
  run roundOne =
    faultyPropose("n1", 1, 0, g)
      .then(faultyPropose("n1", 1, 1, g))
      .then(propose("n2", g))
      .then(propose("n3", g))
      .then(propose("n4", g))

  /// n1's first block of round 1 is supported by n2, n3 and n1 (a
  /// quorum) in round 2, and by no one else: n4 and n1's second block of
  /// round 2 refer to neither of n1's blocks of round 1. Round 3's blocks
  /// of n2, n3 and n1 each certify it, so n2 commits it directly; n4,
  /// which holds two blocks that refer to no block of the slot, cannot
  /// skip it with two.
  run aCertifiedSlotIsNotSkippedTest =
    init
      .then(roundOne)
      .then(receive("n2", Set(b("n1", 1), b("n3", 1), b("n4", 1))))
      .then(propose("n2", Set(b("n1", 1), b("n2", 1), b("n3", 1))))
      .then(receive("n3", Set(b("n1", 1), b("n2", 1), b("n4", 1))))
      .then(propose("n3", Set(b("n1", 1), b("n3", 1), b("n4", 1))))
      .then(receive("n4", Set(b("n2", 1), b("n3", 1))))
      .then(propose("n4", Set(b("n2", 1), b("n3", 1), b("n4", 1))))
      .then(faultyPropose("n1", 2, 0, Set(b("n1", 1), b("n2", 1), b("n3", 1))))
      .then(faultyPropose("n1", 2, 1, Set(b("n2", 1), b("n3", 1), b("n4", 1))))
      .then(receive("n2", Set(b("n1", 2), b("n3", 2))))
      .then(propose("n2", Set(b("n1", 2), b("n2", 2), b("n3", 2))))
      .then(receive("n3", Set(b("n1", 2), b("n2", 2))))
      .then(propose("n3", Set(b("n1", 2), b("n2", 2), b("n3", 2))))
      .then(faultyPropose("n1", 3, 0, Set(b("n1", 2), b("n2", 2), b("n3", 2))))
      .then(receive("n2", Set(b("n1", 3), b("n3", 3))))
      .then(commit("n2"))
      .expect(outputs.exists(o => o.decided.length() > 0 and o.decided[0] == Commit(b("n1", 1))))
      .then(receive("n4", Set(e("n1", 2))))
      .then(commit("n4"))
      .expect(safety and ways.contains(DirectCommit))
}

/// n4f1 without faults: every run is of correct replicas.
module n4f0 {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set(),
    MaxRound = 6,
    Ranks = 2,
    Leaders = Order,
  ).*
}
