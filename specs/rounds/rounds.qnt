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
/// The model is at the level of the protocol, not of the bytes, but its
/// correct replicas do what `Core` does, step for step, so that runs of it
/// replay against the code (`core/trace.rs`):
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
///   them on. A block carries the notarization it extends, so whether it
///   is valid is fixed when it is made.
/// - Time is the turns of the ranks: a replica's `turn` is the last rank
///   whose delay ran out in its round, and `wait` lets the next one's run
///   out, at any time. A replica shares notarization, as the code does, as
///   soon as it may: on a block's arrival, on a turn, on a new round. The
///   delays make the protocol live and fast, not safe: in the model, any
///   order of turns and arrivals is possible, so every outcome of the
///   delays is.
/// - A correct proposer proposes when it has commands, which the model
///   leaves to chance: once its turn came, it may propose on the
///   notarization it entered its round on, unless a lower rank's block it
///   holds is in the way.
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
    // Whether the notarization it carries is one: a quorum's shares for
    // its parent when it was made.
    justified: bool,
  }

  /// A notarization or finalization share.
  type Share = { signer: str, block: BlockId }

  /// The notarization a replica entered its round on, which it proposes
  /// on: a restart forgets it, until a notarization of the round before
  /// comes again.
  type Entered = Known(BlockId) | Forgotten

  /// A correct replica: what its journal keeps (`round`, `noted`,
  /// `finished`, `proposed`, `seen`, `decided`) and what a crash loses
  /// (`turn`, `entered`).
  type Replica = {
    // The round it is in.
    round: int,
    // The last rank whose turn came in its round.
    turn: int,
    // The notarization it entered its round on.
    entered: Entered,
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
  pure val GenesisBlock: Block = {
    round: 0, rank: 0, proposer: "", parent: Genesis, ancestors: Set(), justified: true,
  }
  pure val Fresh: Replica = {
    round: 1,
    turn: 0,
    entered: Known(Genesis),
    noted: Set(),
    finished: Set(),
    proposed: Set(),
    seen: Set(),
    decided: Set(),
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

  /// The last rank of `round`.
  pure def lastRank(round: int): int =
    if (Ranks.keys().contains(round)) Ranks.get(round).keys().size() - 1 else 0

  /// `Proposal::verify`: the block's proposer holds its rank in its round,
  /// and it carries a notarization of a block of the round right before.
  def valid(b: BlockId): bool = {
    val block = blocks.get(b)
    and {
      b != Genesis,
      ranksOf(block.proposer, block.round).contains(block.rank),
      blocks.get(block.parent).round + 1 == block.round,
      block.justified,
    }
  }

  /// Whether the blocks `s` holds, of `bs`, show `rank` proposing two in
  /// its round.
  pure def disqualified(bs: BlockId -> Block, s: Replica, rank: int): bool =
    s.seen.filter(c => bs.get(c).round == s.round and bs.get(c).rank == rank).size() > 1

  /// Whether `s` holds a block of its round of a rank below `rank`, of a
  /// proposer it did not see propose twice.
  pure def outranked(bs: BlockId -> Block, s: Replica, rank: int): bool =
    s.seen.exists(c => bs.get(c).rank < rank and not(disqualified(bs, s, bs.get(c).rank)))

  /// `Core::check_notarize`: whether `s` may share notarization for `b`,
  /// one of `bs`.
  pure def mayNotarizeIn(bs: BlockId -> Block, s: Replica, b: BlockId): bool = {
    val block = bs.get(b)
    and {
      block.round == s.round,
      s.seen.contains(b),
      block.rank <= s.turn,
      // One block of each rank at most.
      s.noted.forall(c => not(bs.get(c).round == block.round and bs.get(c).rank == block.rank)),
      not(disqualified(bs, s, block.rank)),
      // None above a lower rank that it saw propose once only.
      not(outranked(bs, s, block.rank)),
    }
  }

  def mayNotarize(s: Replica, b: BlockId): bool = mayNotarizeIn(blocks, s, b)

  /// `s` once it shared notarization for every block it may.
  pure def settled(bs: BlockId -> Block, s: Replica): Replica =
    { ...s, noted: s.noted.union(s.seen.filter(b => mayNotarizeIn(bs, s, b))) }

  /// The blocks `s` shared notarization for in `round`.
  def notedIn(s: Replica, round: int): Set[BlockId] =
    s.noted.filter(c => blocks.get(c).round == round)

  /// Whether `r` may propose in its round: its turn came, it did not
  /// propose there yet, it knows the notarization it entered on, and it
  /// holds no lower rank's block.
  def mayPropose(r: str): bool = {
    val s = replicas.get(r)
    and {
      ranksOf(r, s.round).exists(rank => rank <= s.turn and not(outranked(blocks, s, rank))),
      not(s.proposed.contains(s.round)),
      s.entered != Forgotten,
    }
  }

  // ------------------------------------------------------------------
  // Actions of the correct replicas
  // ------------------------------------------------------------------

  /// `r` becomes `s` with the blocks `bs` and shares notarization for all
  /// it may then, each after its journal holds it.
  action settle(r: str, s: Replica, bs: BlockId -> Block): bool = {
    val after = settled(bs, s)
    all {
      replicas' = replicas.set(r, after),
      notes' = notes.union(after.noted.exclude(s.noted).map(b => { signer: r, block: b })),
      blocks' = bs,
    }
  }

  /// `r` proposes in its round on the notarization it entered on, and
  /// shares notarization for its block like any other.
  action propose(r: str): bool = {
    val s = replicas.get(r)
    val parent = match s.entered { | Known(b) => b | Forgotten => Genesis }
    all {
      mayPropose(r),
      nondet rank = ranksOf(r, s.round).oneOf()
      val id = blocks.keys().size()
      val bs = blocks.put(id, {
        round: s.round,
        rank: rank,
        proposer: r,
        parent: parent,
        ancestors: blocks.get(parent).ancestors.union(Set(parent)),
        justified: true,
      })
      all {
        settle(r, { ...s, proposed: s.proposed.union(Set(s.round)), seen: s.seen.union(Set(id)) }, bs),
        finals' = finals,
      },
    }
  }

  /// `r` receives `b`, a valid block of its round. A replica that forgot
  /// the notarization it entered on learns it again from the one `b`
  /// carries.
  action receive(r: str, b: BlockId): bool = {
    val s = replicas.get(r)
    val parent = blocks.get(b).parent
    all {
      valid(b),
      blocks.get(b).round == s.round,
      not(s.seen.contains(b)),
      settle(r, {
        ...s,
        seen: s.seen.union(Set(b)),
        entered: if (s.entered == Forgotten) Known(parent) else s.entered,
      }, blocks),
      finals' = finals,
    }
  }

  /// The next rank's turn comes in `r`'s round.
  action wait(r: str): bool = {
    val s = replicas.get(r)
    all {
      s.turn < lastRank(s.round),
      settle(r, { ...s, turn: s.turn + 1 }, blocks),
      finals' = finals,
    }
  }

  /// `r` learns of `b`, a notarized block. Of its round or a later one, it
  /// leaves its round for the one after `b`'s, on `b`: leaving on a block
  /// of its round that it shared notarization for alone, or shared for
  /// none, it shares finalization for it. Of the round before its own, `b`
  /// is what it entered on, if it forgot that.
  action advance(r: str, b: BlockId): bool = {
    val s = replicas.get(r)
    val block = blocks.get(b)
    val finishes = block.round == s.round and notedIn(s, s.round).subseteq(Set(b))
    all {
      b != Genesis,
      notarized(b),
      if (block.round >= s.round) all {
        replicas' = replicas.set(r, {
          ...s,
          round: block.round + 1,
          turn: 0,
          entered: Known(b),
          seen: Set(),
          finished: if (finishes) s.finished.union(Set(s.round)) else s.finished,
        }),
        finals' = if (finishes) finals.union(Set({ signer: r, block: b })) else finals,
        blocks' = blocks,
        notes' = notes,
      } else all {
        block.round + 1 == s.round,
        s.entered == Forgotten,
        replicas' = replicas.set(r, { ...s, entered: Known(b) }),
        finals' = finals,
        blocks' = blocks,
        notes' = notes,
      },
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

  /// `r` crashes and restarts from its journal: its turn starts again from
  /// the top, and it forgets the notarization it entered on, which in the
  /// first round is the genesis block's. It shared for every block of the
  /// top rank it holds that it may as the block came, so it shares for
  /// none now.
  action crash(r: str): bool = {
    val s = replicas.get(r)
    all {
      replicas' = replicas.set(r, {
        ...s,
        turn: 0,
        entered: if (s.round == 1) Known(Genesis) else Forgotten,
      }),
      blocks' = blocks,
      notes' = notes,
      finals' = finals,
    }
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
          justified: notarized(parent),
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

  /// A step of a correct replica, which learns finalized blocks of any
  /// round, or with `Earlier` only of rounds before its own. Each action
  /// picks among the blocks it may take, so that random runs seldom
  /// stall: blocks to receive, to leave the round on, to learn finalized.
  /// A crash takes one step in ten it could, or runs crash more than they
  /// get anywhere.
  action correctStepOf(learns: Learns): bool = {
    nondet r = Correct.oneOf()
    nondet luck = 0.to(9).oneOf()
    val s = replicas.get(r)
    val ofRound = blocks.keys().filter(b => blocks.get(b).round == s.round)
    val arrived = ofRound.filter(b => not(s.seen.contains(b)) and valid(b))
    val ahead = blocks.keys().filter(b =>
      b != Genesis and notarized(b) and or {
        blocks.get(b).round >= s.round,
        blocks.get(b).round + 1 == s.round and s.entered == Forgotten,
      }
    )
    val learned = finalizedBlocks.exclude(s.decided).filter(b =>
      learns == Any or blocks.get(b).round < s.round
    )
    all {
      s.round <= MaxRound,
      any {
        propose(r),
        all { arrived != Set(), nondet b = arrived.oneOf() receive(r, b) },
        wait(r),
        all { ahead != Set(), nondet b = ahead.oneOf() advance(r, b) },
        all { learned != Set(), nondet b = learned.oneOf() finalize(r, b) },
        all { luck == 0, crash(r) },
      },
    }
  }

  /// Which finalized blocks a replica may learn of.
  type Learns = Any | Earlier

  action correctStep: bool = correctStepOf(Any)

  action faultyStep: bool = all {
    Faulty != Set(),
    nondet f = Faulty.oneOf()
    nondet b = blocks.keys().oneOf()
    nondet round = Rounds.oneOf()
    any { faultyPropose(f, round, b), faultyNotarize(f, b), faultyFinalize(f, b) },
  }

  /// The steps of the runs replayed against the code: a replica that
  /// learns a block of its round or a later one is finalized fetches it,
  /// which the model's replicas do not hold, so the runs leave that out.
  action recordStep: bool = any { correctStepOf(Earlier), faultyStep }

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

  /// Broken by a run that notarizes two blocks of a round and finalizes a
  /// block of a later round: the run `traces/` keeps.
  val noFinalizedFork: bool = not(notarizedFork and finalizedLater)

  /// A block not of rank 0 is finalized.
  val finalizedBelowTheTop: bool = finalizedBlocks.exists(b => blocks.get(b).rank > 0)
}

/// The proposers' order of each round: the order the code's test
/// committee draws (`crate::fixture::committee`), so that runs of the model
/// replay against the code. n1 heads rounds 1 and 4 and trails round 2.
module schedule {
  pure val Order: int -> (int -> str) = Map(
    1 -> Map(0 -> "n1", 1 -> "n4", 2 -> "n2", 3 -> "n3"),
    2 -> Map(0 -> "n3", 1 -> "n2", 2 -> "n4", 3 -> "n1"),
    3 -> Map(0 -> "n2", 1 -> "n1", 2 -> "n4", 3 -> "n3"),
    4 -> Map(0 -> "n1", 1 -> "n2", 2 -> "n4", 3 -> "n3"),
  )
}

module n4f1 {
  import schedule.*
  import rounds(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    MaxRound = 4,
    Ranks = Order,
  ).*

  /// n1 heads round 1 and says nothing; n4, second, proposes once its
  /// turn comes, and all three correct replicas notarize and finalize its
  /// block.
  run aSilentTopRankIsPassedOverTest =
    init
      .expect(not(mayPropose("n4")))
      .then(wait("n4"))
      .then(propose("n4"))
      .then(wait("n2"))
      .then(receive("n2", 1))
      .then(wait("n3"))
      .then(receive("n3", 1))
      .expect(notarized(1))
      .then(advance("n4", 1))
      .then(advance("n2", 1))
      .then(advance("n3", 1))
      .expect(finalized(1) and finalizedBelowTheTop)
      .then(finalize("n2", 1))
      .expect(replicas.get("n2").decided == Set(1) and safety)

  /// A replica shares for a block of a rank whose turn has not come once
  /// it comes.
  run aBlockWaitsForItsRanksTurnTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(receive("n2", 1))
      .expect(replicas.get("n2").noted == Set())
      .then(wait("n2"))
      .expect(replicas.get("n2").noted == Set(1))

  /// Two faulty shares and one correct one are not a quorum.
  run twoSharesNotarizeNothingTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(faultyNotarize("n1", 1))
      .expect(not(notarized(1)))

  /// n1 proposes late in round 1, after n4's block: n2 and n3 share for
  /// n4's block, then for n1's, which is below it, and with the faulty
  /// n1's shares both are notarized. n4 alone shares finalization for its
  /// block, so no one finalizes round 1, but round 2 finalizes its block
  /// and n1's block of round 1 that it extends.
  run aNotarizedForkIsFinalizedLaterTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(faultyPropose("n1", 1, Genesis))
      .then(wait("n2"))
      .then(receive("n2", 1))
      .then(wait("n3"))
      .then(receive("n3", 1))
      .then(receive("n2", 2))
      .then(faultyNotarize("n1", 2))
      .then(receive("n3", 2))
      .expect(notarizedFork)
      .then(advance("n4", 1))
      .then(advance("n2", 2))
      .then(advance("n3", 2))
      .expect(finals == Set({ signer: "n4", block: 1 }))
      .then(propose("n3"))
      .then(receive("n2", 3))
      .then(receive("n4", 3))
      .then(advance("n2", 3))
      .then(advance("n3", 3))
      .then(advance("n4", 3))
      .expect(finalizedLater)
      .then(finalize("n4", 3))
      .expect(replicas.get("n4").decided == Set(2, 3) and safety)

  /// n1 heads round 1 and proposes twice: n2 shares for the first, then
  /// sees the second, and shares for no other block of the rank; n3,
  /// seeing both, shares for n4's block above them.
  run anEquivocatingRankIsDisqualifiedTest =
    init
      .then(faultyPropose("n1", 1, Genesis))
      .then(faultyPropose("n1", 1, Genesis))
      .then(wait("n4"))
      .then(propose("n4"))
      .then(receive("n2", 1))
      .expect(replicas.get("n2").noted == Set(1))
      .then(receive("n2", 2))
      .expect(not(mayNotarize(replicas.get("n2"), 2)))
      .then(receive("n3", 1))
      .then(receive("n3", 2))
      .then(wait("n3"))
      .then(receive("n3", 3))
      .expect(replicas.get("n3").noted == Set(1, 3) and safety)

  /// n1, last in round 2, proposes twice there: a replica that holds both
  /// blocks before n1's turn comes shares for neither when it does.
  run aRankThatProposedTwiceBeforeItsTurnGetsNoShareTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(wait("n2"))
      .then(receive("n2", 1))
      .then(wait("n3"))
      .then(receive("n3", 1))
      .then(advance("n2", 1))
      .then(faultyPropose("n1", 2, 1))
      .then(faultyPropose("n1", 2, 1))
      .then(receive("n2", 2))
      .then(receive("n2", 3))
      .then(wait("n2"))
      .then(wait("n2"))
      .then(wait("n2"))
      .expect(replicas.get("n2").turn == 3 and notedIn(replicas.get("n2"), 2) == Set())

  /// A replica that holds a lower rank's block shares for none above it,
  /// but one that shared for a higher rank's block first shares for the
  /// lower one too.
  run notAboveALowerRankTest =
    init
      .then(faultyPropose("n1", 1, Genesis))
      .then(wait("n4"))
      .then(propose("n4"))
      .then(wait("n2"))
      .then(receive("n2", 1))
      .then(receive("n2", 2))
      .expect(not(mayNotarize(replicas.get("n2"), 2)) and replicas.get("n2").noted == Set(1))
      .then(wait("n3"))
      .then(receive("n3", 2))
      .then(receive("n3", 1))
      .expect(replicas.get("n3").noted == Set(1, 2))

  /// A replica that shared for a block of rank 1, then, after a crash, for
  /// one of rank 0, shares finalization for neither.
  run twoSharesFinalizeNothingTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(faultyPropose("n1", 1, Genesis))
      .then(wait("n2"))
      .then(receive("n2", 1))
      .then(crash("n2"))
      .then(receive("n2", 2))
      .expect(replicas.get("n2").noted == Set(1, 2))
      .then(faultyNotarize("n1", 2))
      .then(receive("n3", 2))
      .then(advance("n2", 2))
      .expect(finals == Set())

  /// A replica that crashed shares for no second block of a rank.
  run aCrashKeepsTheSharesTest =
    init
      .then(faultyPropose("n1", 1, Genesis))
      .then(faultyPropose("n1", 1, Genesis))
      .then(receive("n2", 1))
      .then(crash("n2"))
      .then(receive("n2", 2))
      .expect(not(mayNotarize(replicas.get("n2"), 2)))

  /// A replica in round 2 shares for no block of round 1.
  run noShareForAnEarlierRoundTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(wait("n2"))
      .then(receive("n2", 1))
      .then(wait("n3"))
      .then(receive("n3", 1))
      .then(advance("n3", 1))
      .then(faultyPropose("n1", 1, Genesis))
      .expect(not(mayNotarize({ ...replicas.get("n3"), seen: Set(2) }, 2)))

  /// A block whose parent was not notarized when it was made is not
  /// valid, even once it is.
  run noShareOnAnUnnotarizedParentTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(faultyPropose("n1", 2, 1))
      .then(wait("n2"))
      .then(receive("n2", 1))
      .then(wait("n3"))
      .then(receive("n3", 1))
      .expect(notarized(1) and not(valid(2)))

  /// A block whose parent is of an earlier round than the one right
  /// before is not valid.
  run noShareOnASkippedRoundTest =
    init
      .then(faultyPropose("n1", 2, Genesis))
      .expect(not(valid(1)))

  /// A proposer that crashed proposes no second block in its round.
  run aCrashKeepsTheProposalTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(crash("n4"))
      .then(wait("n4"))
      .expect(replicas.get("n4").proposed == Set(1) and not(mayPropose("n4")))

  /// A replica that crashed in round 2 forgets the notarization it
  /// entered on, and proposes once it learns it again; a block of its
  /// round shows it too.
  run aRestartRelearnsTheNotarizationItEnteredOnTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(wait("n2"))
      .then(receive("n2", 1))
      .then(wait("n3"))
      .then(receive("n3", 1))
      .then(advance("n2", 1))
      .then(advance("n3", 1))
      .then(advance("n4", 1))
      .then(crash("n2"))
      .then(wait("n2"))
      .expect(not(mayPropose("n2")))
      .then(advance("n2", 1))
      .expect(mayPropose("n2"))
      .then(crash("n4"))
      .then(propose("n3"))
      .then(receive("n4", 2))
      .expect(replicas.get("n4").entered == Known(1))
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
    Faulty = Set("n1", "n4"),
    MaxRound = 4,
    Ranks = Order,
  ).*

  run twoFaultsBreakSafetyTest =
    init
      .then(wait("n2"))
      .then(wait("n2"))
      .then(propose("n2"))
      .then(faultyPropose("n1", 1, Genesis))
      .then(receive("n3", 2))
      .then(faultyNotarize("n1", 1))
      .then(faultyNotarize("n4", 1))
      .then(faultyNotarize("n1", 2))
      .then(faultyNotarize("n4", 2))
      .then(advance("n3", 2))
      .then(faultyFinalize("n1", 2))
      .then(faultyFinalize("n4", 2))
      .expect(finalized(2) and notarized(1) and not(safety))
}
