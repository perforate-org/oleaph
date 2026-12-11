// -*- mode: Bluespec; -*-

/// The BFT consensus of `oleaph-bft` in rounds of ranked proposers, as the
/// Internet Computer's consensus runs them (see the design, "ICP-style
/// rounds"): `Core` in `crates/replication/bft/src/core.rs`, whose views
/// are the rounds, `propose`, `notarize`, `leave` and `observe`.
///
/// Each round has up to R proposers in an order its seed draws, rank 0
/// first. A correct proposer of rank k proposes once in the round, on a
/// block of the round before that a quorum notarized. A correct replica
/// shares notarization for blocks of its round, one block of each rank at
/// most, for no rank it saw propose twice (disqualified), and for none
/// above a lower rank it saw a valid block of that is not disqualified. A
/// quorum's shares notarize a block, and a replica leaves its round for
/// the next on any notarized block of it (or of a later round). Leaving
/// the round with block b notarized, it shares finalization for b if it
/// shared notarization for no other block of the round. A quorum's
/// finalization shares finalize b and every block before it.
///
/// Safety rests on two quorums sharing a correct replica: a round with a
/// finalized block has no other notarized block, since a correct replica
/// that shared finalization for b shared notarization for nothing else in
/// b's round, and notarizes in no round it left. And notarized blocks
/// extend notarized blocks of the round right before, so a block finalized
/// in a later round extends the one finalized in an earlier one. Neither
/// the lock nor the uniqueness of a round's certificate of `HotStuff-2` is
/// needed: a round may notarize several blocks, and finalizes one at most.
///
/// The model is at the level of the protocol, not of the bytes:
///
/// - Signatures are unforgeable, so a share names its signer, and only
///   the faulty replicas sign what the protocol does not say. A member
///   signs with one-time leaves of a Leighton-Micali key, one leaf for
///   each kind of message a round holds: its proposal, its notarization
///   share for each rank, its finalization share. So the assumption rests
///   on `proposesOnce`, `oneSharePerRank` and `finalizesOnce`, crashes
///   included.
/// - The network is a pool of every share ever sent. Any replica may read
///   any block or share at any time, in any order, or never. A replica may
///   learn any notarization at any time: whoever holds the shares can pass
///   them on.
/// - Time is left out. The delays that keep a higher rank from proposing
///   or being notarized before a lower one has had its chance make the
///   protocol live and fast, not safe: in the model, any order of arrival
///   is possible, so every outcome of the delays is.
/// - Faults are counted by operator: one replica per operator, so the
///   faulty set is a set of replicas.
/// - The model runs one epoch; changes of the committee come later.
module rounds {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  const Replicas: Set[str]
  /// The replicas that may do anything a signature lets them.
  const Faulty: Set[str]
  /// The last round anyone proposes in.
  const MaxRound: int
  /// Each round's proposers by rank: rank 0 first.
  const Ranks: int -> (int -> str)

  pure val Correct: Set[str] = Replicas.exclude(Faulty)
  /// The faults the committee tolerates.
  pure val F: int = (Replicas.size() - 1) / 3
  /// The shares that notarize or finalize a block.
  pure val Quorum: int = Replicas.size() - F
  pure val Rounds: Set[int] = 1.to(MaxRound)
  /// The blocks a faulty proposer signs in a round at most: two make it
  /// equivocate, more add nothing.
  pure val Forks: int = 2

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type BlockId = int

  type Block = {
    round: int,
    rank: int,
    proposer: str,
    parent: BlockId,
    // Every block before it, genesis included.
    ancestors: Set[BlockId],
  }

  /// A notarization or finalization share.
  type Share = { signer: str, block: BlockId }

  /// A correct replica: what its journal keeps (`round`, `noted`,
  /// `finished`, `proposed`, `decided`) and what a crash loses (`seen`).
  type Replica = {
    // The round it is in.
    round: int,
    // The blocks it shared notarization for.
    noted: Set[BlockId],
    // The rounds it shared finalization in.
    finished: Set[int],
    // The rounds it proposed in.
    proposed: Set[int],
    // The valid blocks of its round it holds.
    seen: Set[BlockId],
    // The blocks it knows are finalized.
    decided: Set[BlockId],
  }

  pure val Genesis: BlockId = 0
  pure val GenesisBlock: Block = { round: 0, rank: 0, proposer: "", parent: Genesis, ancestors: Set() }
  pure val Fresh: Replica = {
    round: 1, noted: Set(), finished: Set(), proposed: Set(), seen: Set(), decided: Set(),
  }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  var replicas: str -> Replica
  var blocks: BlockId -> Block
  var notes: Set[Share]
  var finals: Set[Share]

  // ------------------------------------------------------------------
  // Notarization, finalization, validity
  // ------------------------------------------------------------------

  /// Whether a quorum shared notarization for `b`.
  def notarized(b: BlockId): bool =
    b == Genesis or notes.filter(n => n.block == b).size() >= Quorum

  /// Whether a quorum shared finalization for `b`.
  def finalized(b: BlockId): bool =
    b != Genesis and finals.filter(n => n.block == b).size() >= Quorum

  /// Whether `r` holds a rank in `round`, and which: its ranks there.
  pure def ranksOf(r: str, round: int): Set[int] =
    if (Ranks.keys().contains(round)) {
      val order = Ranks.get(round)
      order.keys().filter(k => order.get(k) == r)
    } else Set()

  /// `Proposal::verify`: the block's proposer holds its rank in its round,
  /// and it extends a notarized block of the round right before.
  def valid(b: BlockId): bool = {
    val block = blocks.get(b)
    val parent = blocks.get(block.parent)
    and {
      b != Genesis,
      ranksOf(block.proposer, block.round).contains(block.rank),
      parent.round + 1 == block.round,
      notarized(block.parent),
    }
  }

  /// Whether the blocks `s` holds show `rank` proposing two in `round`.
  def disqualified(s: Replica, round: int, rank: int): bool =
    s.seen.filter(c => blocks.get(c).round == round and blocks.get(c).rank == rank).size() > 1

  /// Whether `s` may share notarization for `b`.
  def mayNotarize(s: Replica, b: BlockId): bool = {
    val block = blocks.get(b)
    and {
      block.round == s.round,
      s.seen.contains(b),
      // One block of each rank at most.
      s.noted.forall(c => not(blocks.get(c).round == block.round and blocks.get(c).rank == block.rank)),
      not(disqualified(s, block.round, block.rank)),
      // None above a lower rank that it saw propose once only.
      s.seen.forall(c =>
        val lower = blocks.get(c)
        (lower.round == block.round and lower.rank < block.rank) implies disqualified(s, lower.round, lower.rank)
      ),
    }
  }

  /// The blocks `s` shared notarization for in `round`.
  def notedIn(s: Replica, round: int): Set[BlockId] =
    s.noted.filter(c => blocks.get(c).round == round)

  // ------------------------------------------------------------------
  // Actions of the correct replicas
  // ------------------------------------------------------------------

  /// `r` proposes in its round, holding a rank there, on top of `parent`,
  /// a notarized block of the round before. It holds its own block.
  action propose(r: str, parent: BlockId): bool = {
    val s = replicas.get(r)
    val ranks = ranksOf(r, s.round)
    all {
      ranks != Set(),
      not(s.proposed.contains(s.round)),
      blocks.keys().contains(parent),
      blocks.get(parent).round + 1 == s.round,
      notarized(parent),
      nondet rank = ranks.oneOf()
      val id = blocks.keys().size()
      all {
        blocks' = blocks.put(id, {
          round: s.round,
          rank: rank,
          proposer: r,
          parent: parent,
          ancestors: blocks.get(parent).ancestors.union(Set(parent)),
        }),
        replicas' = replicas.set(r, { ...s, proposed: s.proposed.union(Set(s.round)), seen: s.seen.union(Set(id)) }),
        notes' = notes,
        finals' = finals,
      },
    }
  }

  /// `r` receives `b`, a valid block of its round.
  action receive(r: str, b: BlockId): bool = {
    val s = replicas.get(r)
    all {
      valid(b),
      blocks.get(b).round == s.round,
      not(s.seen.contains(b)),
      replicas' = replicas.set(r, { ...s, seen: s.seen.union(Set(b)) }),
      blocks' = blocks,
      notes' = notes,
      finals' = finals,
    }
  }

  /// `r` shares notarization for `b`, after its journal holds the share.
  action notarize(r: str, b: BlockId): bool = {
    val s = replicas.get(r)
    all {
      mayNotarize(s, b),
      replicas' = replicas.set(r, { ...s, noted: s.noted.union(Set(b)) }),
      notes' = notes.union(Set({ signer: r, block: b })),
      blocks' = blocks,
      finals' = finals,
    }
  }

  /// `r` leaves its round on `b`, a notarized block of it or of a later
  /// round. Leaving on a block of its round that it shared notarization
  /// for alone, or shared for none, it shares finalization for it.
  action advance(r: str, b: BlockId): bool = {
    val s = replicas.get(r)
    val block = blocks.get(b)
    val finishes = block.round == s.round and notedIn(s, s.round).subseteq(Set(b))
    all {
      b != Genesis,
      notarized(b),
      block.round >= s.round,
      replicas' = replicas.set(r, {
        ...s,
        round: block.round + 1,
        seen: Set(),
        finished: if (finishes) s.finished.union(Set(s.round)) else s.finished,
      }),
      finals' = if (finishes) finals.union(Set({ signer: r, block: b })) else finals,
      blocks' = blocks,
      notes' = notes,
    }
  }

  /// `r` learns that `b` is finalized, and so is every block before it.
  action finalize(r: str, b: BlockId): bool = {
    val s = replicas.get(r)
    all {
      finalized(b),
      not(s.decided.contains(b)),
      replicas' = replicas.set(r, {
        ...s,
        decided: s.decided.union(blocks.get(b).ancestors.exclude(Set(Genesis))).union(Set(b)),
      }),
      blocks' = blocks,
      notes' = notes,
      finals' = finals,
    }
  }

  /// `r` crashes and restarts from its journal: it loses the blocks it held.
  action crash(r: str): bool = all {
    replicas' = replicas.set(r, { ...replicas.get(r), seen: Set() }),
    blocks' = blocks,
    notes' = notes,
    finals' = finals,
  }

  // ------------------------------------------------------------------
  // Actions of the faulty replicas
  // ------------------------------------------------------------------

  /// Faulty `f` proposes in `round`, where it holds a rank, on any block
  /// before it, notarized or not, of the round right before or not.
  action faultyPropose(f: str, round: int, parent: BlockId): bool = {
    val ranks = ranksOf(f, round)
    all {
      ranks != Set(),
      blocks.keys().filter(b => blocks.get(b).round == round and blocks.get(b).proposer == f).size() < Forks,
      blocks.keys().contains(parent),
      blocks.get(parent).round < round,
      nondet rank = ranks.oneOf()
      val id = blocks.keys().size()
      all {
        blocks' = blocks.put(id, {
          round: round,
          rank: rank,
          proposer: f,
          parent: parent,
          ancestors: blocks.get(parent).ancestors.union(Set(parent)),
        }),
        replicas' = replicas,
        notes' = notes,
        finals' = finals,
      },
    }
  }

  /// Faulty `f` shares notarization for any block.
  action faultyNotarize(f: str, b: BlockId): bool = all {
    b != Genesis,
    notes' = notes.union(Set({ signer: f, block: b })),
    replicas' = replicas,
    blocks' = blocks,
    finals' = finals,
  }

  /// Faulty `f` shares finalization for any block.
  action faultyFinalize(f: str, b: BlockId): bool = all {
    b != Genesis,
    finals' = finals.union(Set({ signer: f, block: b })),
    replicas' = replicas,
    blocks' = blocks,
    notes' = notes,
  }

  // ------------------------------------------------------------------
  // Runs
  // ------------------------------------------------------------------

  action init: bool = all {
    replicas' = Correct.mapBy(_ => Fresh),
    blocks' = Map(Genesis -> GenesisBlock),
    notes' = Set(),
    finals' = Set(),
  }

  /// A step of a correct replica. Each action picks among the blocks it
  /// may take, so that random runs seldom stall: blocks to receive, to
  /// share for, to leave the round on, to learn finalized.
  action correctStep: bool = {
    nondet r = Correct.oneOf()
    val s = replicas.get(r)
    val ofRound = blocks.keys().filter(b => blocks.get(b).round == s.round)
    val parents = blocks.keys().filter(b => blocks.get(b).round + 1 == s.round and notarized(b))
    val arrived = ofRound.filter(b => not(s.seen.contains(b)) and valid(b))
    val shareable = s.seen.filter(b => mayNotarize(s, b))
    val ahead = blocks.keys().filter(b => b != Genesis and blocks.get(b).round >= s.round and notarized(b))
    val learned = finalizedBlocks.exclude(s.decided)
    all {
      s.round <= MaxRound,
      any {
        all { parents != Set(), nondet b = parents.oneOf() propose(r, b) },
        all { arrived != Set(), nondet b = arrived.oneOf() receive(r, b) },
        all { shareable != Set(), nondet b = shareable.oneOf() notarize(r, b) },
        all { ahead != Set(), nondet b = ahead.oneOf() advance(r, b) },
        all { learned != Set(), nondet b = learned.oneOf() finalize(r, b) },
        crash(r),
      },
    }
  }

  action faultyStep: bool = all {
    Faulty != Set(),
    nondet f = Faulty.oneOf()
    nondet b = blocks.keys().oneOf()
    nondet round = Rounds.oneOf()
    any { faultyPropose(f, round, b), faultyNotarize(f, b), faultyFinalize(f, b) },
  }

  action step: bool = any { correctStep, faultyStep }

  // ------------------------------------------------------------------
  // Safety
  // ------------------------------------------------------------------

  /// Whether one of `a` and `b` is the other or comes before it.
  def onOneChain(a: BlockId, b: BlockId): bool =
    a == b or blocks.get(a).ancestors.contains(b) or blocks.get(b).ancestors.contains(a)

  def finalizedBlocks: Set[BlockId] = blocks.keys().filter(b => finalized(b))

  def notarizedBlocks: Set[BlockId] = blocks.keys().filter(b => notarized(b))

  def decidedByCorrect: Set[BlockId] = Correct.map(r => replicas.get(r).decided).flatten()

  /// Agreement: every finalized block, and every block a correct replica
  /// decides, is on one chain.
  val agreement: bool = {
    val final = finalizedBlocks.union(decidedByCorrect)
    final.forall(a => final.forall(b => onOneChain(a, b)))
  }

  /// A round with a finalized block notarizes no other.
  val finalizedAlone: bool =
    finalizedBlocks.forall(a => notarizedBlocks.forall(b =>
      blocks.get(a).round == blocks.get(b).round implies a == b
    ))

  /// A notarized block extends a notarized block of the round right
  /// before.
  val notarizedChains: bool =
    notarizedBlocks.forall(b =>
      b == Genesis or {
        val block = blocks.get(b)
        notarized(block.parent) and blocks.get(block.parent).round + 1 == block.round
      }
    )

  /// A correct proposer proposes once in a round at most, crashes or not:
  /// so it signs with each proposal leaf once at most.
  val proposesOnce: bool =
    blocks.keys().forall(a => blocks.keys().forall(b => {
      val x = blocks.get(a)
      val y = blocks.get(b)
      (a != Genesis and Correct.contains(x.proposer) and x.proposer == y.proposer and x.round == y.round) implies a == b
    }))

  /// A correct replica shares notarization for one block of each rank of
  /// a round at most: so it signs with each notarization leaf once.
  val oneSharePerRank: bool =
    notes.forall(m => notes.forall(n => {
      val x = blocks.get(m.block)
      val y = blocks.get(n.block)
      (Correct.contains(m.signer) and m.signer == n.signer and x.round == y.round and x.rank == y.rank) implies m == n
    }))

  /// A correct replica shares finalization once in a round at most, for a
  /// block it shared notarization for no other block of the round beside.
  val finalizesOnce: bool =
    finals.forall(m => Correct.contains(m.signer) implies {
      val round = blocks.get(m.block).round
      and {
        finals.forall(n => (n.signer == m.signer and blocks.get(n.block).round == round) implies n == m),
        notes.forall(n => (n.signer == m.signer and blocks.get(n.block).round == round) implies n.block == m.block),
      }
    })

  val safety: bool = and {
    agreement,
    finalizedAlone,
    notarizedChains,
    proposesOnce,
    oneSharePerRank,
    finalizesOnce,
  }

  // ------------------------------------------------------------------
  // States worth reaching
  // ------------------------------------------------------------------

  /// A block of a round after the first is finalized.
  val finalizedLater: bool = finalizedBlocks.exists(b => blocks.get(b).round > 1)

  /// A round notarized two blocks.
  val notarizedFork: bool =
    notarizedBlocks.exists(a => notarizedBlocks.exists(b => a != b and blocks.get(a).round == blocks.get(b).round))

  /// A block not of rank 0 is finalized.
  val finalizedBelowTheTop: bool = finalizedBlocks.exists(b => blocks.get(b).rank > 0)
}

/// The proposers' order of each round: a faulty n4 heads round 1 and
/// trails round 2.
module schedule {
  pure val Order: int -> (int -> str) = Map(
    1 -> Map(0 -> "n4", 1 -> "n1"),
    2 -> Map(0 -> "n2", 1 -> "n4"),
    3 -> Map(0 -> "n3", 1 -> "n2"),
    4 -> Map(0 -> "n1", 1 -> "n3"),
  )
}

module n4f1 {
  import schedule.*
  import rounds(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n4"),
    MaxRound = 4,
    Ranks = Order,
  ).*

  /// n4 heads round 1 and says nothing; n1, second, proposes, and all
  /// three correct replicas notarize and finalize its block.
  run aSilentTopRankIsPassedOverTest =
    init
      .then(propose("n1", Genesis))
      .then(receive("n2", 1))
      .then(receive("n3", 1))
      .then(notarize("n1", 1))
      .then(notarize("n2", 1))
      .then(notarize("n3", 1))
      .expect(notarized(1))
      .then(advance("n1", 1))
      .then(advance("n2", 1))
      .then(advance("n3", 1))
      .expect(finalized(1) and finalizedBelowTheTop)
      .then(finalize("n2", 1))
      .expect(replicas.get("n2").decided == Set(1) and safety)

  /// Two faulty shares and one correct one are not a quorum.
  run twoSharesNotarizeNothingTest =
    init
      .then(propose("n1", Genesis))
      .then(faultyNotarize("n4", 1))
      .then(notarize("n1", 1))
      .expect(not(notarized(1)))

  /// n4 proposes late in round 1, after n1's block: n2 shares for n1's
  /// block, then for n4's, which is above it, and with n3's and the faulty
  /// n4's shares both are notarized. n1 alone shares finalization for its
  /// block, so no one finalizes round 1, but round 2 finalizes its block
  /// and n4's block of round 1 that it extends.
  run aNotarizedForkIsFinalizedLaterTest =
    init
      .then(propose("n1", Genesis))
      .then(faultyPropose("n4", 1, Genesis))
      .then(receive("n2", 1))
      .then(receive("n3", 1))
      .then(notarize("n1", 1))
      .then(notarize("n2", 1))
      .then(notarize("n3", 1))
      .then(receive("n2", 2))
      .then(notarize("n2", 2))
      .then(faultyNotarize("n4", 2))
      .then(receive("n3", 2))
      .then(notarize("n3", 2))
      .expect(notarizedFork)
      .then(advance("n1", 1))
      .then(advance("n2", 2))
      .then(advance("n3", 2))
      .expect(finals == Set({ signer: "n1", block: 1 }))
      .then(propose("n2", 2))
      .then(receive("n1", 3))
      .then(receive("n3", 3))
      .then(notarize("n1", 3))
      .then(notarize("n2", 3))
      .then(notarize("n3", 3))
      .then(advance("n1", 3))
      .then(advance("n2", 3))
      .then(advance("n3", 3))
      .expect(finalizedLater)
      .then(finalize("n1", 3))
      .expect(replicas.get("n1").decided == Set(2, 3) and safety)

  /// n4 heads round 1 and proposes twice: n1 shares for the first, then
  /// sees the second, and shares for no other block of the rank; n2,
  /// seeing both, shares for n1's block below them.
  run anEquivocatingRankIsDisqualifiedTest =
    init
      .then(faultyPropose("n4", 1, Genesis))
      .then(faultyPropose("n4", 1, Genesis))
      .then(propose("n1", Genesis))
      .then(receive("n2", 1))
      .then(notarize("n2", 1))
      .then(receive("n2", 2))
      .expect(not(mayNotarize(replicas.get("n2"), 2)))
      .then(receive("n3", 1))
      .then(receive("n3", 2))
      .then(receive("n3", 3))
      .expect(not(mayNotarize(replicas.get("n3"), 1)))
      .then(notarize("n3", 3))
      .expect(safety)

  /// A replica that holds a lower rank's block shares for none above it.
  run notAboveALowerRankTest =
    init
      .then(faultyPropose("n4", 1, Genesis))
      .then(propose("n1", Genesis))
      .then(receive("n2", 1))
      .then(receive("n2", 2))
      .expect(not(mayNotarize(replicas.get("n2"), 2)))
      .then(notarize("n2", 1))

  /// A replica that shared for a block of rank 1, then, after a crash, for
  /// one of rank 0, shares finalization for neither.
  run twoSharesFinalizeNothingTest =
    init
      .then(propose("n1", Genesis))
      .then(faultyPropose("n4", 1, Genesis))
      .then(receive("n2", 1))
      .then(notarize("n2", 1))
      .then(crash("n2"))
      .then(receive("n2", 2))
      .then(notarize("n2", 2))
      .then(faultyNotarize("n4", 2))
      .then(receive("n3", 2))
      .then(notarize("n3", 2))
      .then(advance("n2", 2))
      .expect(finals == Set())

  /// A replica that crashed shares for no second block of a rank.
  run aCrashKeepsTheSharesTest =
    init
      .then(faultyPropose("n4", 1, Genesis))
      .then(faultyPropose("n4", 1, Genesis))
      .then(receive("n2", 1))
      .then(notarize("n2", 1))
      .then(crash("n2"))
      .then(receive("n2", 2))
      .expect(not(mayNotarize(replicas.get("n2"), 2)))

  /// A replica in round 2 shares for no block of round 1.
  run noShareForAnEarlierRoundTest =
    init
      .then(propose("n1", Genesis))
      .then(receive("n2", 1))
      .then(receive("n3", 1))
      .then(notarize("n1", 1))
      .then(notarize("n2", 1))
      .then(faultyNotarize("n4", 1))
      .then(advance("n3", 1))
      .then(faultyPropose("n4", 1, Genesis))
      .expect(not(mayNotarize({ ...replicas.get("n3"), seen: Set(2) }, 2)))

  /// A block whose parent is not notarized is not valid.
  run noShareOnAnUnnotarizedParentTest =
    init
      .then(propose("n1", Genesis))
      .then(faultyPropose("n4", 2, 1))
      .expect(not(valid(2)))

  /// A block whose parent is of an earlier round than the one right
  /// before is not valid.
  run noShareOnASkippedRoundTest =
    init
      .then(faultyPropose("n4", 2, Genesis))
      .expect(not(valid(1)))

  /// A proposer that crashed proposes no second block in its round.
  run aCrashKeepsTheProposalTest =
    init
      .then(propose("n1", Genesis))
      .then(crash("n1"))
      .expect(replicas.get("n1").proposed == Set(1))
}

/// n4f1 without faults: every run is of correct replicas.
module n4f0 {
  import schedule.*
  import rounds(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set(),
    MaxRound = 4,
    Ranks = Order,
  ).*
}

/// Two faulty replicas, more than four tolerate: they finalize a block
/// beside a notarized one, which shows `safety` can fail.
module n4f2 {
  import schedule.*
  import rounds(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n3", "n4"),
    MaxRound = 4,
    Ranks = Order,
  ).*

  run twoFaultsBreakSafetyTest =
    init
      .then(propose("n1", Genesis))
      .then(faultyPropose("n4", 1, Genesis))
      .then(notarize("n1", 1))
      .then(receive("n2", 2))
      .then(notarize("n2", 2))
      .then(faultyNotarize("n3", 1))
      .then(faultyNotarize("n4", 1))
      .then(faultyNotarize("n3", 2))
      .then(faultyNotarize("n4", 2))
      .then(advance("n2", 2))
      .then(faultyFinalize("n3", 2))
      .then(faultyFinalize("n4", 2))
      .expect(finalized(2) and notarized(1) and not(safety))
}
