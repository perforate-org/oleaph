// -*- mode: Bluespec; -*-

/// The BFT consensus of `oleaph-bft` in rounds of ranked proposers, as the
/// Internet Computer's consensus runs them (see the design, "ICP-style
/// rounds"): `Core` in `crates/replication/bft/src/core.rs`, whose views
/// are the rounds, `propose`, `notarize`, `leave` and `observe`.
///
/// Each round has up to R proposers in an order its seed draws, rank 0
/// first. A correct proposer of rank k proposes once in the round, on a
/// block of the round before that a quorum notarized. A correct replica
/// shares notarization for blocks of its round: for every block of the top
/// rank, and one block of each rank after at most, for no rank it saw
/// propose twice (disqualified), and for none above a lower rank it saw a
/// valid block of that is not disqualified. A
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
/// A fast path finalizes a block in two message delays, as Banyan does
/// (Vonlanthen, Sliwinski, Albarello, Wattenhofer, "Banyan: Fast Rotating
/// Leader BFT"): a replica's first notarization share in a round is also
/// its fast vote, and so is a top proposer's proposal; n - P fast votes
/// for a block of rank 0 finalize it, with P the most with
/// n >= 3F + 2P - 1, and P <= F. A replica leaves its round only on a
/// notarized block that is unlocked, and a proposer extends only such a
/// block: one that it and the blocks below the top hold more than F + P
/// fast votes for, or any block of a round whose blocks, but any one of
/// rank 0, hold more than F + P. A correct replica casts one fast vote in
/// a round, so a block that n - P cast for leaves at most F + P for every
/// other: no other block of its round is unlocked, and every later block
/// extends it. Should the top proposer equivocate, its proposals count
/// for both its blocks, and the n - F correct replicas' votes unlock one
/// of them, or the round.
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
///   holds is in the way. Commands that reach a replica whose round is
///   idle, holding no block, start the turns again from the top (`rouse`):
///   the turns passed with nothing to propose, and the top proposer, which
///   the commands reach too, should propose first, not every rank at once.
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
  /// Each round's proposers by rank: rank 0 first, as many ranks as
  /// replicas at most.
  const Ranks: int -> (int -> str)
  /// The blocks the proposers can sign, which `Signable` derives, and the
  /// sets of replicas whose shares notarize or finalize a block, which
  /// `QuorumsOf` derives: each instance lists them, and checks with
  /// `listed` that it lists them right. Apalache unfolds a quantifier over
  /// a set it is given element by element, but one over a set it has to
  /// derive into a formula far larger: on the inductive invariant, ten
  /// times larger.
  const Ids: Set[BlockId]
  const Quorums: Set[Set[str]]
  /// The fast votes that may be missing from those that finalize a block
  /// on the fast path, which `FastP` derives, and the sets of replicas
  /// whose fast votes do, which `FastQuorumsOf` derives: an instance may
  /// set more, to show that safety needs no more.
  const P: int
  const FastQuorums: Set[Set[str]]
  /// The sets of `F + P + 1` replicas, whose fast votes unlock a block,
  /// which `UnlockersOf` derives.
  const Unlockers: Set[Set[str]]

  pure val Correct: Set[str] = Replicas.exclude(Faulty)
  /// The faults the committee tolerates.
  pure val F: int = (Replicas.size() - 1) / 3
  /// The shares that notarize or finalize a block.
  pure val Quorum: int = Replicas.size() - F
  /// The most fast votes the fast path does without: the most `p` with
  /// `n >= 3F + 2p - 1`, and no more than `F`.
  pure val FastP: int = {
    val most = (Replicas.size() - 3 * F + 1) / 2
    if (most < F) most else F
  }
  /// More fast votes than this, for a block and those below the top,
  /// unlock it.
  pure val Unlocking: int = F + P
  pure val Rounds: Set[int] = 1.to(MaxRound)
  /// The blocks a faulty proposer signs in a round at most: two make it
  /// equivocate, more add nothing.
  pure val Forks: int = 2
  pure val Slots: Set[int] = 0.to(Forks - 1)
  pure val Width: int = Replicas.size()
  pure val RankValues: Set[int] = 0.to(Width - 1)

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// A block's number names its round, its rank and which of its
  /// proposer's blocks there it is (`blockId`): the number says where a
  /// block may be, and the state whether it is.
  type BlockId = int

  type Block = {
    round: int,
    rank: int,
    proposer: str,
    parent: BlockId,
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
    // The blocks it learned are finalized: it decides them and every
    // block before them, which the code keeps too, and the trace replay
    // finds by their parents.
    decided: Set[BlockId],
  }

  pure val Genesis: BlockId = 0

  /// The block of `rank` in `round` that its proposer signed `slot`-th
  /// there: a correct proposer signs one, in slot 0, a faulty one up to
  /// `Forks`.
  pure def blockId(round: int, rank: int, slot: int): BlockId =
    ((round - 1) * Width + rank) * Forks + slot + 1

  /// The round and rank of the block `b`, as `blockId` numbers it.
  pure def roundOf(b: BlockId): int = if (b == Genesis) 0 else (b - 1) / Forks / Width + 1
  pure def rankOf(b: BlockId): int = if (b == Genesis) 0 else ((b - 1) / Forks) % Width

  /// The proposer of `rank` in `round`.
  pure def proposerOf(round: int, rank: int): str = Ranks.get(round).get(rank)

  /// Every block the proposers can sign: a correct one one in its round, a
  /// faulty one up to `Forks`.
  pure val Signable: Set[BlockId] =
    tuples(Rounds, RankValues, Slots)
      .filter(((x, k, slot)) => Ranks.get(x).keys().contains(k) and (slot == 0 or Faulty.contains(proposerOf(x, k))))
      .map(((x, k, slot)) => blockId(x, k, slot))
  pure val AllIds: Set[BlockId] = Ids.union(Set(Genesis))

  /// The sets of replicas whose shares notarize or finalize a block.
  pure val QuorumsOf: Set[Set[str]] = Replicas.powerset().filter(q => q.size() == Quorum)

  /// The sets of replicas whose fast votes finalize a block of rank 0.
  pure val FastQuorumsOf: Set[Set[str]] = Replicas.powerset().filter(q => q.size() == Replicas.size() - P)

  /// The sets of replicas whose fast votes unlock a block.
  pure val UnlockersOf: Set[Set[str]] = Replicas.powerset().filter(q => q.size() == Unlocking + 1)

  /// Whether the instance lists `Ids`, `Quorums`, `FastQuorums` and
  /// `Unlockers` right, and sets `P` as the committee's size does.
  pure val listed: bool = and {
    Ids == Signable,
    Quorums == QuorumsOf,
    FastQuorums == FastQuorumsOf,
    Unlockers == UnlockersOf,
    P == FastP,
  }

  pure val GenesisBlock: Block = {
    round: 0, rank: 0, proposer: "", parent: Genesis, justified: true,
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
  /// No shares for any block.
  pure val NoShares: BlockId -> Set[str] = Ids.mapBy(_ => Set())

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  var replicas: str -> Replica
  var blocks: BlockId -> Block
  /// The replicas that shared notarization for each block.
  var notes: BlockId -> Set[str]
  /// The replicas that shared finalization for each block.
  var finals: BlockId -> Set[str]
  /// The replicas that cast a fast vote for each block: their first
  /// notarization share of its round, marked so. A top proposer's
  /// proposal counts as its fast vote too where blocks are unlocked, but
  /// a share of it finalizes a block, as the code finalizes from shares
  /// alone.
  var fasts: BlockId -> Set[str]

  // ------------------------------------------------------------------
  // Notarization, finalization, validity
  // ------------------------------------------------------------------

  def has(b: BlockId): bool = blocks.keys().contains(b)

  /// Whether a quorum shared notarization for `b`.
  def notarized(b: BlockId): bool =
    b == Genesis or Quorums.exists(q => q.subseteq(notes.get(b)))

  /// Whether a quorum shared finalization for `b`.
  def finalized(b: BlockId): bool =
    b != Genesis and Quorums.exists(q => q.subseteq(finals.get(b)))

  /// Whether `n - P` replicas cast a fast vote for `b`, of rank 0: the
  /// fast path finalizes it and every block before it.
  def fastFinalized(b: BlockId): bool =
    b != Genesis and rankOf(b) == 0 and FastQuorums.exists(q => q.subseteq(fasts.get(b)))

  /// Whether `b` is final: finalized on either path.
  def final(b: BlockId): bool = finalized(b) or fastFinalized(b)

  /// Whether `v` cast a fast vote for a block of `round` for which
  /// `counts` holds. It looks at the ids a block of the round may have,
  /// not at every id: Apalache checks far fewer cases.
  def backsIn(v: str, round: int, counts: BlockId => bool): bool =
    RankValues.exists(rank => Slots.exists(slot => {
      val c = blockId(round, rank, slot)
      and {
        has(c),
        counts(c),
        or {
          fasts.get(c).contains(v),
          rank == 0 and proposerOf(round, 0) == v,
        },
      }
    }))

  /// Whether more than `F + P` replicas cast a fast vote for blocks of
  /// `round` for which `counts` holds: whether some set of `Unlockers`
  /// did, each member for one of them.
  def backed(round: int, counts: BlockId => bool): bool = {
    val backers = Replicas.filter(v => backsIn(v, round, counts))
    Unlockers.exists(u => u.subseteq(backers))
  }

  /// Whether `b` is unlocked: the genesis block is; a block of a round is
  /// if it and the blocks below the top hold more than `F + P` fast
  /// votes, or if the blocks of the round but any one of rank 0 do. Every
  /// share that counts is one some replica can show, so a replica that
  /// sees `b` unlocked sees it with the shares it holds.
  def unlocked(b: BlockId): bool = {
    val round = roundOf(b)
    or {
      b == Genesis,
      backed(round, c => c == b or rankOf(c) > 0),
      Slots.forall(slot => backed(round, c => c != blockId(round, 0, slot))),
    }
  }

  /// Whether a replica may leave a round on `b`, or enter the round after
  /// on it: `b` is notarized and unlocked.
  def leavable(b: BlockId): bool = and {
    has(b),
    b != Genesis,
    notarized(b),
    unlocked(b),
  }
  /// The blocks a replica may leave its round on. Actions test membership
  /// here rather than call `leavable` on the block they pick: Apalache
  /// then checks `unlocked` of each named block, which is far cheaper than
  /// of a symbolic one.
  def leavables: Set[BlockId] = Ids.filter(b => leavable(b))

  /// The blocks a proposal may extend as justified: notarized and
  /// unlocked (the genesis block is both).
  def justifying: Set[BlockId] = Ids.filter(p => notarized(p) and unlocked(p)).union(Set(Genesis))


  /// Whether `r` holds a rank in `round`, and which: its ranks there.
  pure def ranksOf(r: str, round: int): Set[int] =
    if (Ranks.keys().contains(round)) {
      val order = Ranks.get(round)
      order.keys().filter(k => order.get(k) == r)
    } else Set()

  /// The last rank of `round`.
  pure def lastRank(round: int): int =
    if (Ranks.keys().contains(round)) Ranks.get(round).keys().size() - 1 else 0

  /// `Proposal::verify`: the block carries a notarization of a block of
  /// the round right before. Its number names a proposer of its rank.
  def valid(b: BlockId): bool = {
    val block = blocks.get(b)
    and {
      b != Genesis,
      blocks.get(block.parent).round + 1 == block.round,
      block.justified,
    }
  }

  /// The block before `b`, or `b`, of `round` or the last before it: a
  /// walk down the parents, each of an earlier round than its child, so
  /// as many steps as rounds reach any. A chain is its parents: Apalache
  /// reasons over these walks far faster than over sets of ancestors.
  def below(b: BlockId, round: int): BlockId =
    Rounds.fold(b, (c, _) => {
      // The block's round, not `roundOf`: Apalache solves divisions of a
      // number it does not know slowly.
      val block = blocks.get(c)
      if (block.round > round) block.parent else c
    })

  /// Whether `b` is `a` or comes after it.
  def extends(b: BlockId, a: BlockId): bool = below(b, roundOf(a)) == a

  /// Whether `s` holds two blocks of `rank` in its round: their proposer
  /// equivocated.
  pure def disqualified(s: Replica, rank: int): bool =
    tuples(Slots, Slots).exists(((x, y)) => and {
      x != y,
      s.seen.contains(blockId(s.round, rank, x)),
      s.seen.contains(blockId(s.round, rank, y)),
    })

  /// Whether `s` holds a block of its round of a rank below `rank`, of a
  /// proposer it did not see propose twice.
  pure def outranked(s: Replica, rank: int): bool =
    RankValues.exists(k => and {
      k < rank,
      Slots.exists(slot => s.seen.contains(blockId(s.round, k, slot))),
      not(disqualified(s, k)),
    })

  /// `Core::check_notarize`: whether `s` may share notarization for `b`.
  pure def mayNotarize(s: Replica, b: BlockId): bool = {
    val rank = rankOf(b)
    and {
      roundOf(b) == s.round,
      s.seen.contains(b),
      rank <= s.turn,
      not(s.noted.contains(b)),
      // Of the top rank, every block, as in Banyan: should its proposer
      // equivocate, the block most fast votes back must be notarized for
      // the round to be unlocked. Of the ranks after, one block each at
      // most, and none of a rank that proposed twice.
      or {
        rank == 0,
        and {
          Slots.forall(slot => not(s.noted.contains(blockId(s.round, rank, slot)))),
          not(disqualified(s, rank)),
        },
      },
      // None above a lower rank that it saw propose once only.
      not(outranked(s, rank)),
    }
  }

  /// `s` once it shared notarization for every block it may.
  pure def settled(s: Replica): Replica =
    { ...s, noted: s.noted.union(Ids.filter(b => mayNotarize(s, b))) }

  /// The blocks `s` shared notarization for in `round`.
  pure def notedIn(s: Replica, round: int): Set[BlockId] =
    s.noted.filter(c => roundOf(c) == round)

  /// Whether `r` may propose in its round: its turn came, it did not
  /// propose there yet, it knows the notarization it entered on, and it
  /// holds no lower rank's block. At the top rank its proposal is its fast
  /// vote, so it proposes there only before it shares notarization in the
  /// round: its first share is its fast vote too.
  def mayPropose(r: str): bool = {
    val s = replicas.get(r)
    and {
      ranksOf(r, s.round).exists(rank => and {
        rank <= s.turn,
        not(outranked(s, rank)),
        rank > 0 or notedIn(s, s.round) == Set(),
      }),
      not(s.proposed.contains(s.round)),
      s.entered != Forgotten,
    }
  }

  /// `pool` with `r`'s shares for `fresh` too.
  pure def sharing(pool: BlockId -> Set[str], r: str, fresh: Set[BlockId]): BlockId -> Set[str] =
    Ids.mapBy(b => if (fresh.contains(b)) pool.get(b).union(Set(r)) else pool.get(b))

  // ------------------------------------------------------------------
  // Actions of the correct replicas
  // ------------------------------------------------------------------

  /// The block of the lowest rank in `fresh`, which holds blocks of one
  /// round, or the genesis block if it holds none.
  pure def lowest(fresh: Set[BlockId]): BlockId =
    fresh.fold(Genesis, (low, b) => if (low == Genesis or rankOf(b) < rankOf(low)) b else low)

  /// `r` becomes `s` and shares notarization for all it may then, each
  /// after its journal holds it, the lowest rank first: its first share
  /// in its round is its fast vote.
  action settle(r: str, s: Replica): bool = {
    val after = settled(s)
    val fresh = after.noted.exclude(s.noted)
    all {
      replicas' = replicas.set(r, after),
      notes' = sharing(notes, r, fresh),
      fasts' = if (notedIn(s, s.round) == Set() and fresh != Set()) sharing(fasts, r, Set(lowest(fresh))) else fasts,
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
      val id = blockId(s.round, rank, 0)
      all {
        blocks' = blocks.put(id, {
          round: s.round,
          rank: rank,
          proposer: r,
          parent: parent,
          justified: true,
        }),
        settle(r, { ...s, proposed: s.proposed.union(Set(s.round)), seen: s.seen.union(Set(id)) }),
        finals' = finals,
      },
    }
  }

  /// `r` receives `b`, a valid block of its round. A replica that forgot
  /// the notarization it entered on learns it again from the one `b`
  /// carries.
  action receive(r: str, b: BlockId): bool = {
    val s = replicas.get(r)
    all {
      has(b),
      valid(b),
      roundOf(b) == s.round,
      not(s.seen.contains(b)),
      settle(r, {
        ...s,
        seen: s.seen.union(Set(b)),
        entered: if (s.entered == Forgotten) Known(blocks.get(b).parent) else s.entered,
      }),
      blocks' = blocks,
      finals' = finals,
    }
  }

  /// Commands reach `r` while its round is idle, as it holds no block of
  /// it: its turns start again from the top (`Core::take`). A top
  /// proposer proposes at once instead, which `propose` takes.
  action rouse(r: str): bool = {
    val s = replicas.get(r)
    all {
      s.turn > 0,
      s.seen.forall(b => roundOf(b) != s.round),
      not(ranksOf(r, s.round).contains(0)),
      replicas' = replicas.set(r, { ...s, turn: 0 }),
      notes' = notes,
      blocks' = blocks,
      finals' = finals,
      fasts' = fasts,
    }
  }

  /// The next rank's turn comes in `r`'s round.
  action wait(r: str): bool = {
    val s = replicas.get(r)
    all {
      s.turn < lastRank(s.round),
      settle(r, { ...s, turn: s.turn + 1 }),
      blocks' = blocks,
      finals' = finals,
    }
  }

  /// `r` learns of `b`, a notarized block, and sees it unlocked. Of its
  /// round or a later one, it leaves its round for the one after `b`'s,
  /// on `b`: leaving on a block
  /// of its round that it shared notarization for alone, or shared for
  /// none, it shares finalization for it. Of the round before its own, `b`
  /// is what it entered on, if it forgot that.
  action advance(r: str, b: BlockId): bool = {
    val s = replicas.get(r)
    val round = roundOf(b)
    // A round it decided, on either path, needs no finalization share.
    val finishes = and {
      round == s.round,
      notedIn(s, s.round).subseteq(Set(b)),
      s.decided.forall(d => roundOf(d) < round),
    }
    all {
      leavables.contains(b),
      fasts' = fasts,
      if (round >= s.round) all {
        replicas' = replicas.set(r, {
          ...s,
          round: round + 1,
          turn: 0,
          entered: Known(b),
          seen: Set(),
          finished: if (finishes) s.finished.union(Set(s.round)) else s.finished,
        }),
        finals' = if (finishes) sharing(finals, r, Set(b)) else finals,
        blocks' = blocks,
        notes' = notes,
      } else all {
        round + 1 == s.round,
        s.entered == Forgotten,
        replicas' = replicas.set(r, { ...s, entered: Known(b) }),
        finals' = finals,
        blocks' = blocks,
        notes' = notes,
      },
    }
  }

  /// Whether `s` may learn that `b` is final: a finalization proves it at
  /// any time; the fast path's proof is a notarization, which moves a
  /// replica of b's round on as it decides, so it learns the block final
  /// this way only once past the round, knowing what it entered on.
  def learnable(s: Replica, b: BlockId): bool = or {
    finalized(b),
    and {
      fastFinalized(b),
      or {
        roundOf(b) + 1 < s.round,
        roundOf(b) + 1 == s.round and s.entered != Forgotten,
      },
    },
  }

  /// `r` learns that `b` is final, on either path, and so is every block
  /// before it.
  action finalize(r: str, b: BlockId): bool = {
    val s = replicas.get(r)
    all {
      has(b),
      learnable(s, b),
      fasts' = fasts,
      not(s.decided.contains(b)),
      replicas' = replicas.set(r, {
        ...s,
        decided: s.decided.union(Set(b)),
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
      fasts' = fasts,
    }
  }

  // ------------------------------------------------------------------
  // Actions of the faulty replicas
  // ------------------------------------------------------------------

  /// Faulty `f` proposes in `round`, where it holds a rank, its `slot`-th
  /// block there, on any block before it, notarized or not, of the round
  /// right before or not. Its proposal at the top rank backs its block
  /// (`backs`).
  action faultyPropose(f: str, round: int, slot: int, parent: BlockId): bool = {
    val ranks = ranksOf(f, round)
    all {
      ranks != Set(),
      Slots.contains(slot),
      has(parent),
      blocks.get(parent).round < round,
      nondet rank = ranks.oneOf()
      val id = blockId(round, rank, slot)
      all {
        not(has(id)),
        blocks' = blocks.put(id, {
          round: round,
          rank: rank,
          proposer: f,
          parent: parent,
          justified: justifying.contains(parent),
        }),
        replicas' = replicas,
        notes' = notes,
        finals' = finals,
        fasts' = fasts,
      },
    }
  }

  /// Faulty `f` shares notarization for any block.
  action faultyNotarize(f: str, b: BlockId): bool = all {
    has(b),
    b != Genesis,
    notes' = sharing(notes, f, Set(b)),
    replicas' = replicas,
    blocks' = blocks,
    finals' = finals,
    fasts' = fasts,
  }

  /// Faulty `f` shares finalization for any block.
  action faultyFinalize(f: str, b: BlockId): bool = all {
    has(b),
    b != Genesis,
    finals' = sharing(finals, f, Set(b)),
    replicas' = replicas,
    blocks' = blocks,
    notes' = notes,
    fasts' = fasts,
  }

  /// Faulty `f` casts a fast vote for any block, as many as it likes.
  action faultyFast(f: str, b: BlockId): bool = all {
    has(b),
    b != Genesis,
    fasts' = sharing(fasts, f, Set(b)),
    replicas' = replicas,
    blocks' = blocks,
    // A fast vote is a notarization share.
    notes' = sharing(notes, f, Set(b)),
    finals' = finals,
  }

  // ------------------------------------------------------------------
  // Runs
  // ------------------------------------------------------------------

  action init: bool = all {
    replicas' = Correct.mapBy(_ => Fresh),
    blocks' = Map(Genesis -> GenesisBlock),
    notes' = NoShares,
    finals' = NoShares,
    fasts' = NoShares,
  }

  /// Which finalized blocks a replica may learn of.
  type Learns = Any | Earlier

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
    val arrived = Ids.filter(b => has(b) and roundOf(b) == s.round and not(s.seen.contains(b)) and valid(b))
    val ahead = leavables.filter(b =>
      or {
        roundOf(b) >= s.round,
        roundOf(b) + 1 == s.round and s.entered == Forgotten,
      }
    )
    val learned = Ids.filter(b =>
      has(b) and learnable(s, b) and not(s.decided.contains(b)) and (learns == Any or roundOf(b) < s.round)
    )
    all {
      s.round <= MaxRound,
      any {
        propose(r),
        all { arrived != Set(), nondet b = arrived.oneOf() receive(r, b) },
        wait(r),
        rouse(r),
        all { ahead != Set(), nondet b = ahead.oneOf() advance(r, b) },
        all { learned != Set(), nondet b = learned.oneOf() finalize(r, b) },
        all { luck == 0, crash(r) },
      },
    }
  }

  action correctStep: bool = correctStepOf(Any)

  action faultyStep: bool = all {
    Faulty != Set(),
    nondet f = Faulty.oneOf()
    nondet b = blocks.keys().oneOf()
    nondet round = Rounds.oneOf()
    nondet slot = Slots.oneOf()
    any {
      faultyPropose(f, round, slot, b),
      faultyNotarize(f, b),
      faultyFinalize(f, b),
      faultyFast(f, b),
    },
  }

  /// The steps of the runs replayed against the code: a replica that
  /// learns a block of its round or a later one is finalized fetches it,
  /// which the model's replicas do not hold, so the runs leave that out.
  action recordStep: bool = any { correctStepOf(Earlier), faultyStep }

  action step: bool = any { correctStep, faultyStep }

  // ------------------------------------------------------------------
  // Safety
  //
  // Over the constant `Ids`, asking the state which blocks exist: Apalache
  // unfolds a quantifier over constants into one formula per element, but
  // one over a set the state holds into a far larger one.
  // ------------------------------------------------------------------

  /// Whether one of `a` and `b` is the other or comes before it.
  def onOneChain(a: BlockId, b: BlockId): bool =
    if (roundOf(a) <= roundOf(b)) extends(b, a) else extends(a, b)

  /// Whether some correct replica decided `b`.
  def decidedSomewhere(b: BlockId): bool = Correct.exists(r => replicas.get(r).decided.contains(b))

  /// Agreement: every block final on either path, and every block a
  /// correct replica decides, is on one chain.
  val agreement: bool =
    Ids.forall(a => (final(a) or decidedSomewhere(a)) implies Ids.forall(b =>
      (final(b) or decidedSomewhere(b)) implies onOneChain(a, b)
    ))

  /// A round with a finalized block notarizes no other.
  val finalizedAlone: bool =
    Ids.forall(a => finalized(a) implies Ids.forall(b =>
      (notarized(b) and roundOf(a) == roundOf(b)) implies a == b
    ))

  /// A round with a block final on the fast path unlocks no other.
  val fastAlone: bool =
    Ids.forall(a => fastFinalized(a) implies Ids.forall(b =>
      (has(b) and b != a and roundOf(b) == roundOf(a)) implies not(unlocked(b))
    ))

  /// A notarized block extends a notarized, unlocked block of the round
  /// right before.
  val notarizedChains: bool = and {
    Ids.forall(b => (has(b) and notarized(b)) implies {
      val block = blocks.get(b)
      and {
        notarized(block.parent),
        blocks.get(block.parent).round + 1 == block.round,
      }
    }),
    // Of each block by name, not of a block's parent: Apalache takes the
    // rounds of a named block as constants. The parents are gathered once,
    // which the simulator needs.
    {
      val parents = Ids.filter(b => has(b) and notarized(b)).map(b => blocks.get(b).parent)
      Ids.forall(p => parents.contains(p) implies unlocked(p))
    },
  }

  /// A correct proposer proposes once in a round at most, crashes or not:
  /// so it signs with each proposal leaf once at most. Its blocks are in
  /// the first slot of its rank: none but those is its.
  val proposesOnce: bool =
    Ids.forall(b => (has(b) and Correct.contains(blocks.get(b).proposer)) implies
      b == blockId(roundOf(b), rankOf(b), 0)
    )

  /// A correct replica shares notarization for one block of each rank
  /// after the top of a round at most: so it signs with each notarization
  /// leaf once. Its shares for the top rank's blocks past the first, only
  /// when that proposer equivocated, it signs with its identity key.
  val oneSharePerRank: bool =
    Correct.forall(r => Ids.forall(a => (notes.get(a).contains(r) and rankOf(a) > 0) implies Ids.forall(b =>
      (notes.get(b).contains(r) and roundOf(a) == roundOf(b) and rankOf(a) == rankOf(b)) implies a == b
    )))

  /// A correct replica shares finalization once in a round at most, for a
  /// block it shared notarization for no other block of the round beside.
  val finalizesOnce: bool =
    Correct.forall(r => Ids.forall(a => finals.get(a).contains(r) implies Ids.forall(b =>
      (roundOf(b) == roundOf(a) and (finals.get(b).contains(r) or notes.get(b).contains(r))) implies a == b
    )))

  /// A correct replica casts one fast vote in a round at most, for a
  /// block it shared notarization for: so the fast vote is a mark on a
  /// share it signs anyway, or, at the top rank, its proposal.
  val fastOnce: bool =
    Correct.forall(r => Ids.forall(a => fasts.get(a).contains(r) implies and {
      notes.get(a).contains(r),
      Ids.forall(b => (fasts.get(b).contains(r) and roundOf(a) == roundOf(b)) implies a == b),
    }))

  val safety: bool = and {
    agreement,
    finalizedAlone,
    fastAlone,
    notarizedChains,
    proposesOnce,
    oneSharePerRank,
    finalizesOnce,
    fastOnce,
  }

  // ------------------------------------------------------------------
  // States worth reaching
  // ------------------------------------------------------------------

  /// Every share in `pool`, signer by block.
  pure def shares(pool: BlockId -> Set[str]): Set[Share] =
    pool.keys().map(b => pool.get(b).map(r => { signer: r, block: b })).flatten()

  /// A block of a round after the first is finalized.
  val finalizedLater: bool = Ids.exists(b => finalized(b) and roundOf(b) > 1)

  /// A round notarized two blocks.
  val notarizedFork: bool =
    Ids.exists(a => Ids.exists(b => a != b and notarized(a) and notarized(b) and roundOf(a) == roundOf(b)))

  /// Broken by a run that notarizes two blocks of a round and finalizes a
  /// block of a later round: the run `traces/` keeps.
  val noFinalizedFork: bool = not(notarizedFork and finalizedLater)

  /// A block not of rank 0 is finalized.
  val finalizedBelowTheTop: bool = Ids.exists(b => finalized(b) and rankOf(b) > 0)

  /// A block is final on the fast path.
  val finalizedFast: bool = Ids.exists(b => fastFinalized(b))

  /// A block is final on the fast path, and a block of a later round on
  /// the slow one.
  val finalizedFastThenSlow: bool =
    Ids.exists(a => fastFinalized(a) and Ids.exists(b => finalized(b) and roundOf(b) > roundOf(a)))

  /// A notarized block is locked: a replica may not leave its round on
  /// it.
  val notarizedLocked: bool = Ids.exists(b => has(b) and notarized(b) and not(unlocked(b)))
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
  /// Any three of the four replicas.
  pure val Threes: Set[Set[str]] = Set(
    Set("n1", "n2", "n3"), Set("n1", "n2", "n4"), Set("n1", "n3", "n4"), Set("n2", "n3", "n4"),
  )
  /// Any two of the four replicas.
  pure val Twos: Set[Set[str]] = Set(
    Set("n1", "n2"), Set("n1", "n3"), Set("n1", "n4"), Set("n2", "n3"), Set("n2", "n4"), Set("n3", "n4"),
  )
}

module n4f1 {
  import schedule.*
  import rounds(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    MaxRound = 4,
    Ranks = Order,
    Ids = Set(1, 2, 3, 5, 7, 9, 11, 13, 15, 16, 17, 19, 20, 21, 23, 25, 26, 27, 29, 31),
    Quorums = Threes,
    P = 1,
    FastQuorums = Threes,
    Unlockers = Threes,
  ).*

  run listedTest = assert(listed)

  /// n1 heads round 1 and says nothing; n4, second, proposes once its
  /// turn comes, and all three correct replicas notarize and finalize its
  /// block.
  run aSilentTopRankIsPassedOverTest =
    init
      .expect(not(mayPropose("n4")))
      .then(wait("n4"))
      .then(propose("n4"))
      .then(wait("n2"))
      .then(receive("n2", 3))
      .then(wait("n3"))
      .then(receive("n3", 3))
      .expect(notarized(3))
      .then(advance("n4", 3))
      .then(advance("n2", 3))
      .then(advance("n3", 3))
      .expect(finalized(3) and finalizedBelowTheTop and fasts.get(3) == Set("n2", "n3", "n4") and not(fastFinalized(3)))
      .then(finalize("n2", 3))
      .expect(replicas.get("n2").decided == Set(3) and safety)

  /// A replica shares for a block of a rank whose turn has not come once
  /// it comes.
  run aBlockWaitsForItsRanksTurnTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(receive("n2", 3))
      .expect(replicas.get("n2").noted == Set())
      .then(wait("n2"))
      .expect(replicas.get("n2").noted == Set(3))

  /// Two faulty shares and one correct one are not a quorum.
  run twoSharesNotarizeNothingTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(faultyNotarize("n1", 3))
      .expect(not(notarized(3)))

  /// n1 proposes late in round 1, after n4's block: n2 and n3 share for
  /// n4's block, then for n1's, which is below it, and with the faulty
  /// n1's shares both are notarized. n4 alone shares finalization for its
  /// block, so no one finalizes round 1, but round 2 finalizes its block
  /// and n1's block of round 1 that it extends.
  run aNotarizedForkIsFinalizedLaterTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(faultyPropose("n1", 1, 0, Genesis))
      .then(wait("n2"))
      .then(receive("n2", 3))
      .then(wait("n3"))
      .then(receive("n3", 3))
      .then(receive("n2", 1))
      .then(faultyNotarize("n1", 1))
      .then(receive("n3", 1))
      .expect(notarizedFork)
      .then(advance("n4", 3))
      .then(advance("n2", 1))
      .then(advance("n3", 1))
      .expect(shares(finals) == Set({ signer: "n4", block: 3 }))
      .then(propose("n3"))
      .then(receive("n2", 9))
      .then(receive("n4", 9))
      .then(advance("n2", 9))
      .then(advance("n3", 9))
      .then(advance("n4", 9))
      .expect(finalizedLater)
      .then(finalize("n4", 9))
      .expect(replicas.get("n4").decided == Set(9) and blocks.get(9).parent == 1 and safety)

  /// n1 heads round 1 and proposes twice: n2 shares for the first, with
  /// its fast vote, then for the second too, as for any block of the top
  /// rank; n3, seeing both, shares for n4's block above them as well.
  run anEquivocatingRankIsDisqualifiedTest =
    init
      .then(faultyPropose("n1", 1, 0, Genesis))
      .then(faultyPropose("n1", 1, 1, Genesis))
      .then(wait("n4"))
      .then(propose("n4"))
      .then(receive("n2", 1))
      .expect(replicas.get("n2").noted == Set(1))
      .then(receive("n2", 2))
      .expect(replicas.get("n2").noted == Set(1, 2) and fasts.get(2) == Set())
      .then(receive("n3", 1))
      .then(receive("n3", 2))
      .then(wait("n3"))
      .then(receive("n3", 3))
      .expect(replicas.get("n3").noted == Set(1, 2, 3) and safety)

  /// n1, last in round 2, proposes twice there: a replica that holds both
  /// blocks before n1's turn comes shares for neither when it does.
  run aRankThatProposedTwiceBeforeItsTurnGetsNoShareTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(wait("n2"))
      .then(receive("n2", 3))
      .then(wait("n3"))
      .then(receive("n3", 3))
      .then(advance("n2", 3))
      .then(faultyPropose("n1", 2, 0, 3))
      .then(faultyPropose("n1", 2, 1, 3))
      .then(receive("n2", 15))
      .then(receive("n2", 16))
      .then(wait("n2"))
      .then(wait("n2"))
      .then(wait("n2"))
      .expect(replicas.get("n2").turn == 3 and notedIn(replicas.get("n2"), 2) == Set())

  /// A replica that holds a lower rank's block shares for none above it,
  /// but one that shared for a higher rank's block first shares for the
  /// lower one too.
  run notAboveALowerRankTest =
    init
      .then(faultyPropose("n1", 1, 0, Genesis))
      .then(wait("n4"))
      .then(propose("n4"))
      .then(wait("n2"))
      .then(receive("n2", 1))
      .then(receive("n2", 3))
      .expect(not(mayNotarize(replicas.get("n2"), 3)) and replicas.get("n2").noted == Set(1))
      .then(wait("n3"))
      .then(receive("n3", 3))
      .then(receive("n3", 1))
      .expect(replicas.get("n3").noted == Set(1, 3))

  /// A replica that shared for a block of rank 1, then, after a crash, for
  /// one of rank 0, shares finalization for neither.
  run twoSharesFinalizeNothingTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(faultyPropose("n1", 1, 0, Genesis))
      .then(wait("n2"))
      .then(receive("n2", 3))
      .then(crash("n2"))
      .then(receive("n2", 1))
      .expect(replicas.get("n2").noted == Set(1, 3))
      .then(faultyNotarize("n1", 1))
      .then(receive("n3", 1))
      .then(advance("n2", 1))
      .expect(shares(finals) == Set())

  /// A replica that crashed shares for no second block of a rank.
  run aCrashKeepsTheSharesTest =
    init
      .then(faultyPropose("n1", 1, 0, Genesis))
      .then(faultyPropose("n1", 1, 1, Genesis))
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
      .then(receive("n2", 3))
      .then(wait("n3"))
      .then(receive("n3", 3))
      .then(advance("n3", 3))
      .then(faultyPropose("n1", 1, 0, Genesis))
      .expect(not(mayNotarize({ ...replicas.get("n3"), seen: Set(1) }, 1)))

  /// A block whose parent was not notarized when it was made is not
  /// valid, even once it is.
  run noShareOnAnUnnotarizedParentTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(faultyPropose("n1", 2, 0, 3))
      .then(wait("n2"))
      .then(receive("n2", 3))
      .then(wait("n3"))
      .then(receive("n3", 3))
      .expect(notarized(3) and not(valid(15)))

  /// A block whose parent is of an earlier round than the one right
  /// before is not valid.
  run noShareOnASkippedRoundTest =
    init
      .then(faultyPropose("n1", 2, 0, Genesis))
      .expect(not(valid(15)))

  /// A proposer that crashed proposes no second block in its round.
  run aCrashKeepsTheProposalTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(crash("n4"))
      .then(wait("n4"))
      .expect(replicas.get("n4").proposed == Set(1) and not(mayPropose("n4")))

  /// Round 2's top proposer, n3, proposes, and n2 and n4 share for its
  /// block: their first shares of the round are fast votes, and three of
  /// them, n - P, finalize the block in one round trip.
  run theFastPathFinalizesTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(wait("n2"))
      .then(receive("n2", 3))
      .then(wait("n3"))
      .then(receive("n3", 3))
      .then(advance("n2", 3))
      .then(advance("n3", 3))
      .then(advance("n4", 3))
      .then(propose("n3"))
      .then(receive("n2", 9))
      .then(receive("n4", 9))
      .expect(fasts.get(9) == Set("n2", "n3", "n4") and fastFinalized(9) and not(finalized(9)))
      .then(advance("n2", 9))
      .then(finalize("n2", 9))
      .expect(replicas.get("n2").decided == Set(9) and finalizedFast and safety)

  /// A replica whose first share of a round was for another block casts no
  /// fast vote for the next it shares for.
  run oneFastVoteARoundTest =
    init
      .then(faultyPropose("n1", 1, 0, Genesis))
      .then(wait("n4"))
      .then(propose("n4"))
      .then(wait("n2"))
      .then(receive("n2", 3))
      .then(receive("n2", 1))
      .expect(replicas.get("n2").noted == Set(1, 3) and fasts.get(1) == Set() and fasts.get(3) == Set("n4", "n2"))

  /// A top proposer that shared notarization in its round proposes no
  /// more there: its proposal would be a second fast vote.
  run noTopProposalAfterAShareTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(wait("n2"))
      .then(receive("n2", 3))
      .then(wait("n3"))
      .then(receive("n3", 3))
      .then(advance("n2", 3))
      .then(advance("n3", 3))
      .then(advance("n4", 3))
      .expect(mayPropose("n3"))
      .then(wait("n2"))
      .then(propose("n2"))
      .then(wait("n3"))
      .then(receive("n3", 11))
      .expect(replicas.get("n3").noted == Set(3, 11) and not(mayPropose("n3")))

  /// n1, at the top of round 1, proposes twice: n2 and n4 cast their fast
  /// votes for its first block, n3 for its second. With n1's proposal the
  /// first is unlocked, and with n1's fast vote final; all three then
  /// share for n4's
  /// block of rank 1, which is notarized too, but locked: the fast votes
  /// it and the other blocks below the top hold, n3's and n1's, are
  /// F + P, not more. Leaving round 1 on it would fork the chain, and a
  /// block of round 2 on it is not valid.
  run aBlockBesideAFastFinalOneStaysLockedTest =
    init
      .then(faultyPropose("n1", 1, 0, Genesis))
      .then(faultyPropose("n1", 1, 1, Genesis))
      .then(receive("n2", 1))
      .then(receive("n3", 2))
      .then(receive("n4", 1))
      .expect(not(fastFinalized(1)) and unlocked(1) and not(unlocked(2)))
      .then(faultyFast("n1", 1))
      .expect(fastFinalized(1))
      .then(receive("n4", 2))
      .then(wait("n4"))
      .then(propose("n4"))
      .then(receive("n2", 2))
      .then(wait("n2"))
      .then(receive("n2", 3))
      .then(receive("n3", 1))
      .then(wait("n3"))
      .then(receive("n3", 3))
      .expect(notarized(3) and not(unlocked(3)) and not(leavable(3)) and notarizedLocked)
      .then(faultyNotarize("n1", 1))
      .expect(leavable(1) and safety)
      .then(faultyPropose("n1", 2, 0, 3))
      .expect(not(valid(15)))

  /// A replica that crashed in round 2 forgets the notarization it
  /// entered on, and proposes once it learns it again; a block of its
  /// round shows it too.
  run aRestartRelearnsTheNotarizationItEnteredOnTest =
    init
      .then(wait("n4"))
      .then(propose("n4"))
      .then(wait("n2"))
      .then(receive("n2", 3))
      .then(wait("n3"))
      .then(receive("n3", 3))
      .then(advance("n2", 3))
      .then(advance("n3", 3))
      .then(advance("n4", 3))
      .then(crash("n2"))
      .then(wait("n2"))
      .expect(not(mayPropose("n2")))
      .then(advance("n2", 3))
      .expect(mayPropose("n2"))
      .then(crash("n4"))
      .then(propose("n3"))
      .then(receive("n4", 9))
      .expect(replicas.get("n4").entered == Known(3))
}

/// n4f1 without faults: every run is of correct replicas.
module n4f0 {
  import schedule.*
  import rounds(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set(),
    MaxRound = 4,
    Ranks = Order,
    Ids = Set(1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31),
    Quorums = Threes,
    P = 1,
    FastQuorums = Threes,
    Unlockers = Threes,
  ).*

  run listedTest = assert(listed)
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
    Ids = Set(1, 2, 3, 4, 5, 7, 9, 11, 13, 14, 15, 16, 17, 19, 20, 21, 22, 23, 25, 26, 27, 29, 30, 31),
    Quorums = Threes,
    P = 1,
    FastQuorums = Threes,
    Unlockers = Threes,
  ).*

  run listedTest = assert(listed)

  run twoFaultsBreakSafetyTest =
    init
      .then(wait("n2"))
      .then(wait("n2"))
      .then(propose("n2"))
      .then(faultyPropose("n1", 1, 0, Genesis))
      .then(receive("n3", 1))
      .then(faultyNotarize("n1", 5))
      .then(faultyNotarize("n4", 5))
      .then(faultyNotarize("n1", 1))
      .then(faultyNotarize("n4", 1))
      .then(advance("n3", 1))
      .then(faultyFinalize("n1", 1))
      .then(faultyFinalize("n4", 1))
      .expect(finalized(1) and notarized(5) and not(safety))
}

/// n4f1 with a fast path that does without two fast votes, more than
/// four replicas allow (`FastP` is 1): two blocks of a round are final on
/// it, which shows `safety` needs the bound on `P`.
module n4f1p2 {
  import schedule.*
  import rounds(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    MaxRound = 4,
    Ranks = Order,
    Ids = Set(1, 2, 3, 5, 7, 9, 11, 13, 15, 16, 17, 19, 20, 21, 23, 25, 26, 27, 29, 31),
    Quorums = Threes,
    P = 2,
    FastQuorums = Twos,
    Unlockers = Set(Set("n1", "n2", "n3", "n4")),
  ).*

  run tooLargeAPBreaksSafetyTest =
    init
      .then(faultyPropose("n1", 1, 0, Genesis))
      .then(faultyPropose("n1", 1, 1, Genesis))
      .then(receive("n2", 1))
      .then(receive("n3", 2))
      .then(faultyFast("n1", 1))
      .then(faultyFast("n1", 2))
      .expect(fastFinalized(1) and fastFinalized(2) and not(safety))
}

/// n4f1 in rounds 1 and 2, so that every run stays in them. `inductive` is
/// an inductive invariant of it: it holds in every reachable state, at any
/// depth, and with it `safety`. `quint verify` shows it in three parts
/// (`check.sh inductive`):
///
/// 1. `init` implies `inductive`;
/// 2. each kind of step (`proposeStep` to `faultyFinalizeStep`) from any
///    state in `inductive`, which `assumed` picks, keeps it;
/// 3. `inductive` implies `safety`.
///
/// The lemmas hold for any committee and order of proposers: none names
/// a replica or a round, but the proof is of two rounds only: with
/// three, Apalache took over a quarter of an hour to make the state
/// `assumed` alone.
module n4f1r2 {
  import schedule.*
  import rounds(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    MaxRound = 2,
    Ranks = Order,
    Ids = Set(1, 2, 3, 5, 7, 9, 11, 13, 15, 16),
    Quorums = Threes,
    P = 1,
    FastQuorums = Threes,
    Unlockers = Threes,
  ).*

  run listedTest = assert(listed)

  // ------------------------------------------------------------------
  // The values the state can hold
  // ------------------------------------------------------------------

  pure val Entries: Set[Entered] = AllIds.map(b => Known(b)).union(Set(Forgotten))
  /// The rounds a correct replica can be in: one past the last, once it
  /// leaves the last.
  pure val ReplicaRounds: Set[int] = 1.to(MaxRound + 1)

  /// Every variable holds one of the values above.
  val typed: bool = and {
    replicas.keys() == Correct,
    Correct.forall(r => {
      val s = replicas.get(r)
      and {
        ReplicaRounds.contains(s.round),
        RankValues.contains(s.turn),
        Entries.contains(s.entered),
        s.noted.subseteq(Ids),
        s.finished.subseteq(Rounds),
        s.proposed.subseteq(Rounds),
        s.seen.subseteq(Ids),
        s.decided.subseteq(Ids),
      }
    }),
    blocks.keys().subseteq(AllIds),
    has(Genesis),
    blocks.get(Genesis) == GenesisBlock,
    Ids.forall(b => has(b) implies {
      val block = blocks.get(b)
      and {
        block.round == roundOf(b),
        block.rank == rankOf(b),
        block.proposer == proposerOf(roundOf(b), rankOf(b)),
        AllIds.contains(block.parent),
      }
    }),
    notes.keys() == Ids,
    finals.keys() == Ids,
    fasts.keys() == Ids,
    Ids.forall(b => and {
      notes.get(b).subseteq(Replicas),
      finals.get(b).subseteq(Replicas),
      fasts.get(b).subseteq(Replicas),
    }),
  }

  /// Any state that `inductive` holds in, for the second check: each
  /// variable takes any value `typed` allows, and `inductive` keeps those
  /// it holds in.
  action assumed: bool = all {
    nondet round = Correct.setOfMaps(ReplicaRounds).oneOf()
    nondet turn = Correct.setOfMaps(RankValues).oneOf()
    nondet entered = Correct.setOfMaps(Entries).oneOf()
    nondet noted = Correct.setOfMaps(Ids.powerset()).oneOf()
    nondet finished = Correct.setOfMaps(Rounds.powerset()).oneOf()
    nondet proposed = Correct.setOfMaps(Rounds.powerset()).oneOf()
    nondet seen = Correct.setOfMaps(Ids.powerset()).oneOf()
    nondet decided = Correct.setOfMaps(Ids.powerset()).oneOf()
    nondet made = Ids.powerset().oneOf()
    nondet parent = Ids.setOfMaps(AllIds).oneOf()
    nondet justified = Ids.setOfMaps(Set(false, true)).oneOf()
    nondet notes0 = Ids.setOfMaps(Replicas.powerset()).oneOf()
    nondet finals0 = Ids.setOfMaps(Replicas.powerset()).oneOf()
    nondet fasts0 = Ids.setOfMaps(Replicas.powerset()).oneOf()
    all {
      replicas' = Correct.mapBy(r => {
        round: round.get(r),
        turn: turn.get(r),
        entered: entered.get(r),
        noted: noted.get(r),
        finished: finished.get(r),
        proposed: proposed.get(r),
        seen: seen.get(r),
        decided: decided.get(r),
      }),
      blocks' = made.union(Set(Genesis)).mapBy(b =>
        if (b == Genesis) GenesisBlock
        else {
          round: roundOf(b),
          rank: rankOf(b),
          proposer: proposerOf(roundOf(b), rankOf(b)),
          parent: parent.get(b),
          justified: justified.get(b),
        }
      ),
      notes' = notes0,
      finals' = finals0,
      fasts' = fasts0,
      stepped' = false,
    },
    // Apalache reads the state variables here as the ones just assigned.
    // They are `typed` by construction, which is slow for it to translate.
    lemmas,
  }

  // ------------------------------------------------------------------
  // The inductive invariant, over the constant `Ids`
  // ------------------------------------------------------------------

  /// Every block extends a block of an earlier round. A block that carries
  /// a notarization carries a genuine one, of an unlocked block, and a
  /// correct proposer's does.
  val blocksChain: bool = and {
    Ids.forall(b => has(b) implies {
      val block = blocks.get(b)
      val parent = blocks.get(block.parent)
      and {
        has(block.parent),
        parent.round < block.round,
        block.justified implies notarized(block.parent),
        Correct.contains(block.proposer) implies block.justified,
      }
    }),
    // Of each block by name, as in `notarizedChains`.
    {
      val parents = Ids.filter(b => has(b) and blocks.get(b).justified).map(b => blocks.get(b).parent)
      Ids.forall(p => parents.contains(p) implies unlocked(p))
    },
  }

  /// Every share and fast vote names a block that exists.
  val sharesKnown: bool =
    Ids.forall(b => (notes.get(b) != Set() or finals.get(b) != Set() or fasts.get(b) != Set()) implies has(b))

  /// A correct replica entered its round on a notarization of the round
  /// before, of an unlocked block.
  val replicasEnter: bool = Correct.forall(r => match replicas.get(r).entered {
    | Known(b) => has(b) and notarized(b) and unlocked(b) and roundOf(b) + 1 == replicas.get(r).round
    | Forgotten => true
  })

  /// A correct replica holds valid blocks of its round.
  val replicasHold: bool = Correct.forall(r => {
    val s = replicas.get(r)
    Ids.forall(b => s.seen.contains(b) implies (has(b) and valid(b) and roundOf(b) == s.round))
  })

  /// A correct replica's shares are the ones it keeps, for valid blocks of
  /// its round or earlier ones, and those of its round it holds.
  val replicasNote: bool = Correct.forall(r => {
    val s = replicas.get(r)
    Ids.forall(b => and {
      notes.get(b).contains(r) iff s.noted.contains(b),
      s.noted.contains(b) implies and {
        has(b),
        valid(b),
        roundOf(b) <= s.round,
        roundOf(b) == s.round implies s.seen.contains(b),
      },
    })
  })

  /// A correct replica proposed in the rounds it says it did, none after
  /// its own.
  val replicasPropose: bool = Correct.forall(r => {
    val s = replicas.get(r)
    and {
      Ids.forall(b => (has(b) and blocks.get(b).proposer == r) implies s.proposed.contains(roundOf(b))),
      Rounds.forall(x => s.proposed.contains(x) implies x <= s.round),
    }
  })

  /// A correct replica shared finalization for a notarized, unlocked
  /// block of a round it left, and in that round for no other block.
  val replicasFinalize: bool = Correct.forall(r => {
    val s = replicas.get(r)
    Ids.forall(b => finals.get(b).contains(r) implies and {
      notarized(b),
      roundOf(b) < s.round,
      Ids.forall(c => (s.noted.contains(c) and roundOf(c) == roundOf(b)) implies c == b),
    })
  })

  /// A correct replica shared finalization for unlocked blocks only.
  val finalsUnlocked: bool =
    Ids.forall(b => Correct.exists(r => finals.get(b).contains(r)) implies unlocked(b))

  /// A correct top proposer's fast vote in its round is its own block,
  /// which carries it: it proposes before it shares, and its first share
  /// is for the block it proposed.
  val topFast: bool = Correct.forall(r => Ids.forall(b =>
    (has(b) and rankOf(b) == 0 and blocks.get(b).proposer == r) implies and {
      fasts.get(b).contains(r),
      Ids.forall(c => (fasts.get(c).contains(r) and roundOf(c) == roundOf(b)) implies c == b),
    }
  ))

  /// A correct replica learned of final blocks only.
  val replicasDecide: bool =
    Correct.forall(r => Ids.forall(d => replicas.get(r).decided.contains(d) implies (has(d) and final(d))))

  /// A finalized block is notarized, and every notarized block of its
  /// round or a later one extends it.
  val finalizedPrefix: bool = Ids.forall(b => finalized(b) implies and {
    notarized(b),
    Ids.forall(c => (has(c) and notarized(c) and roundOf(c) >= roundOf(b)) implies extends(c, b)),
  })

  /// Every notarized block of a round after one with a block final on the
  /// fast path extends that block. That the block leaves no other of its
  /// round unlocked, `fastAlone`, follows from `fastOnce` and `topFast`.
  val fastPrefix: bool = Ids.forall(b => fastFinalized(b) implies
    Ids.forall(c => (has(c) and notarized(c) and roundOf(c) > roundOf(b)) implies extends(c, b))
  )

  /// `inductive` but `typed`. Of `safety` it holds the parts that no
  /// other part implies: `check.sh` checks that it implies the rest, which
  /// as part of it would make each check some ten times larger.
  val lemmas: bool = and {
    blocksChain,
    sharesKnown,
    replicasEnter,
    replicasHold,
    replicasNote,
    replicasPropose,
    replicasFinalize,
    finalsUnlocked,
    replicasDecide,
    notarizedChains,
    finalizedPrefix,
    fastPrefix,
    proposesOnce,
    oneSharePerRank,
    finalizesOnce,
    fastOnce,
    topFast,
  }

  /// What makes `safety` hold after every step.
  val inductive: bool = typed and lemmas

  /// Whether a step came after `init` or `assumed`. The checks of the
  /// steps check `kept`, not `inductive`: Apalache checks an invariant in
  /// every state of a run, the first too, and in the state `assumed` makes
  /// it can take far longer to show that `inductive` holds than in the
  /// state after the step, though `assumed` makes it hold there.
  var stepped: bool

  /// `inductive`, after a step: a part at a time, which Apalache checks
  /// one by one.
  val kept: bool = and {
    stepped implies typed,
    stepped implies blocksChain,
    stepped implies sharesKnown,
    stepped implies replicasEnter,
    stepped implies replicasHold,
    stepped implies replicasNote,
    stepped implies replicasPropose,
    stepped implies replicasFinalize,
    stepped implies finalsUnlocked,
    stepped implies replicasDecide,
    stepped implies notarizedChains,
    stepped implies finalizedPrefix,
    stepped implies fastPrefix,
    stepped implies proposesOnce,
    stepped implies oneSharePerRank,
    stepped implies finalizesOnce,
    stepped implies fastOnce,
    stepped implies topFast,
  }

  /// `init`, with no step yet.
  action started: bool = all { init, stepped' = false }

  /// Any step: the checks of `init` and of `safety` take none, but name
  /// one, which assigns `stepped` too.
  action stepping: bool = all { step, stepped' = true }

  // ------------------------------------------------------------------
  // The kinds of step, as `correctStep` and `faultyStep` take them, one
  // action each, so that each is checked on its own. `check.sh` checks
  // that they call every action those two do. Blocks are picked from the
  // constant `Ids`, which Apalache solves faster than a pick from the
  // state.
  // ------------------------------------------------------------------

  action proposeStep: bool = {
    nondet r = Correct.oneOf()
    all { stepped' = true, replicas.get(r).round <= MaxRound, propose(r) }
  }
  action receiveStep: bool = {
    nondet r = Correct.oneOf()
    nondet b = Ids.oneOf()
    all { stepped' = true, replicas.get(r).round <= MaxRound, receive(r, b) }
  }
  action waitStep: bool = {
    nondet r = Correct.oneOf()
    all { stepped' = true, replicas.get(r).round <= MaxRound, wait(r) }
  }
  action rouseStep: bool = {
    nondet r = Correct.oneOf()
    all { stepped' = true, replicas.get(r).round <= MaxRound, rouse(r) }
  }
  action advanceStep: bool = {
    nondet r = Correct.oneOf()
    nondet b = Ids.oneOf()
    all { stepped' = true, replicas.get(r).round <= MaxRound, advance(r, b) }
  }
  action finalizeStep: bool = {
    nondet r = Correct.oneOf()
    nondet b = Ids.oneOf()
    all { stepped' = true, replicas.get(r).round <= MaxRound, finalize(r, b) }
  }
  action crashStep: bool = {
    nondet r = Correct.oneOf()
    all { stepped' = true, replicas.get(r).round <= MaxRound, crash(r) }
  }
  action faultyProposeStep: bool = {
    nondet f = Faulty.oneOf()
    nondet round = Rounds.oneOf()
    nondet slot = Slots.oneOf()
    nondet parent = AllIds.oneOf()
    all { stepped' = true, faultyPropose(f, round, slot, parent) }
  }
  action faultyNotarizeStep: bool = {
    nondet f = Faulty.oneOf()
    nondet b = Ids.oneOf()
    all { stepped' = true, faultyNotarize(f, b) }
  }
  action faultyFinalizeStep: bool = {
    nondet f = Faulty.oneOf()
    nondet b = Ids.oneOf()
    all { stepped' = true, faultyFinalize(f, b) }
  }
  action faultyFastStep: bool = {
    nondet f = Faulty.oneOf()
    nondet b = Ids.oneOf()
    all { stepped' = true, faultyFast(f, b) }
  }
}
