// -*- mode: Bluespec; -*-

/// How the keepers of Oleaph Storage keep a chunk in pieces, any `k` of
/// which make it again, while the layout that says who keeps which piece,
/// and of which code, changes.
///
/// `specs/mend` is of whole copies that follow the replicas of a shard.
/// Here a chunk lies with keepers instead: nodes that a layout, one record
/// of the registry, gives a seat each. The keeper at seat `i` of a layout
/// whose code is `k` of `n` keeps piece `i` of that code. A code of 1 of
/// `n` is replication, as each of its pieces is the chunk itself.
///
/// The catalog names the chunk alone, never its pieces: which pieces there
/// are follows from the chunk and the code. So a layout may change its code
/// without a write to a catalog, and pieces of several codes, and whole
/// copies, lie about at once until the last of them settled.
///
/// The model is of one chunk:
///
/// - Layouts follow one another, each any of `Layouts`. Each node, and each
///   writer, knows one of them, maybe an old one.
/// - A put hands each keeper of the layout it knows its piece, and names the
///   chunk once `k + Spare` of them hold theirs. When too few answer, it has
///   the replicas of the chunk's shard hold it whole instead, `1 + Spare` of
///   them.
/// - A keeper that lacks the piece of its seat makes it out of any pieces
///   that suffice, wherever they lie, and whatever their code.
/// - A node that holds what no seat it knows of asks of it, a piece of
///   another seat or code or a whole copy, asks every keeper of the layout
///   it knows to say that it has the piece of its seat. It removes its own
///   once all said so, unless what it holds was held since it began.
/// - A keeper that says that it has a piece read it whole, and holds it as
///   one held now, so that it does not let go of it itself on what it heard
///   before. That, and that a node asks for the pieces of all seats of one
///   code, not for some of each, is what keeps enough of one code.
/// - A sweep removes what nothing names and what was last held more than
///   the grace ago.
///
/// In a committee that tolerates Byzantine faults, the seats are its members,
/// and some of them lie: they say that they hold what they do not. A put has
/// the members hold the chunk whole, a quorum of them, as only one that has
/// the whole can tell that a piece of it is no other's; each then cuts its
/// own piece, and lets go of the whole as above. What liars say counts, but
/// a code there has as many pieces to spare as there may be liars, and
/// `Spare` more.
///
/// A disk that rots a piece is one that loses it: a piece is only ever used,
/// or said to be there, once it was read and hashed (`specs/mend` has the
/// two apart).
module pieces {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// A code, by how many pieces make a chunk, and who sits where.
  type Layout = { k: int, seats: List[int] }

  /// The nodes.
  const Nodes: Set[int]
  /// The nodes that hold the replicas of the chunk's shard.
  const Replicas: Set[int]
  /// The layouts there may be.
  const Layouts: Set[Layout]
  /// The nodes that lie: they hold nothing, and say that they do.
  const Liars: Set[int]
  /// How many nodes are taken to lie at most. No more are among the seats of
  /// any layout, or the replicas.
  const Faults: int
  /// How many pieces a put leaves to spare: how many disks may fail right
  /// after it.
  const Spare: int
  /// How many times the layout changes.
  const MaxMoves: int
  /// How many pieces the disks lose.
  const MaxLost: int

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// What a node may hold of the chunk: piece `i` of the code whose `k`
  /// pieces make it. Every piece of a code of 1 is the chunk: its `i` is 0.
  type Piece = { k: int, i: int }

  /// A piece on a node.
  type Kept = { node: int, piece: Piece }

  /// What a node is about to do: nothing, sweep a piece as it read that
  /// nothing names the chunk, or let go of one once the seats left to ask of
  /// the layout it goes by have theirs.
  type Round =
    | Idle
    | Sweeping(Piece)
    | Leaving({ piece: Piece, layout: int, left: Set[int] })

  /// A put: what is to be held, how much of it is enough, and what is held.
  type Putting = { asked: Set[Kept], needed: int, held: Set[Kept] }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The layouts there were, the last the one there is.
  var layouts: List[Layout]
  /// The layout each node knows: its index in `layouts`.
  var known: int -> int
  /// What lies where.
  var kept: Set[Kept]
  /// What of it was last held more than the grace ago.
  var old: Set[Kept]
  /// What each node is about to do.
  var rounds: int -> Round
  /// What was held since the round of its node began.
  var renewed: Set[Kept]
  /// Whether an object names the chunk.
  var named: bool
  /// The put under way, asking no one when there is none.
  var putting: Putting
  /// How many pieces the disks lost.
  var lost: int

  // ------------------------------------------------------------------
  // Pieces
  // ------------------------------------------------------------------

  pure val Whole: Piece = { k: 1, i: 0 }

  /// The piece of seat `i` of `layout`.
  pure def pieceOf(layout: Layout, i: int): Piece =
    { k: layout.k, i: if (layout.k == 1) 0 else i }

  pure def seated(layout: Layout, i: int): Kept =
    { node: layout.seats[i], piece: pieceOf(layout, i) }

  /// Everything `layout` asks to be kept.
  pure def asks(layout: Layout): Set[Kept] =
    layout.seats.indices().map(i => seated(layout, i))

  /// How many different pieces of the code of `k` are among `some`: copies
  /// of the whole count each, as they lie on different nodes.
  pure def pieces(some: Set[Kept], k: int): int = {
    val ofCode = some.filter(one => one.piece.k == k)
    if (k == 1) ofCode.size() else ofCode.map(one => one.piece.i).size()
  }

  pure val Codes: Set[int] = Layouts.map(layout => layout.k).union(Set(1))

  /// Whether `some` make the chunk.
  pure def makes(some: Set[Kept]): bool = Codes.exists(k => pieces(some, k) >= k)

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  pure val NoPut: Putting = { asked: Set(), needed: 0, held: Set() }

  def isPutting: bool = putting.asked != Set()

  /// The layout `n` knows.
  def layoutOf(n: int): Layout = layouts[known.get(n)]

  /// `one` is held, as of now, unless its node lies.
  action holds(one: Kept): bool = {
    val new = if (Liars.contains(one.node)) Set() else Set(one)
    all {
      kept' = kept.union(new),
      old' = old.exclude(new),
      renewed' = renewed.union(new),
    }
  }

  action sameKept: bool = all { kept' = kept, old' = old, renewed' = renewed }

  action sameLayouts: bool = all { layouts' = layouts, known' = known }

  action sameNames: bool = all { named' = named, putting' = putting }

  /// The registry records `layout`.
  action move(layout: Layout): bool = all {
    layouts.length() <= MaxMoves,
    layout != layouts[layouts.length() - 1],
    layouts' = layouts.append(layout),
    known' = known,
    sameKept,
    sameNames,
    rounds' = rounds,
    lost' = lost,
  }

  /// `n` learns the layout at `index`.
  action learn(n: int, index: int): bool = all {
    known.get(n) < index,
    index < layouts.length(),
    known' = known.put(n, index),
    layouts' = layouts,
    sameKept,
    sameNames,
    rounds' = rounds,
    lost' = lost,
  }

  action begins(what: Putting): bool = all {
    not(isPutting),
    putting' = what,
    named' = named,
    sameLayouts,
    sameKept,
    rounds' = rounds,
    lost' = lost,
  }

  /// A writer that knows the layout at `index` begins to put pieces.
  action begin(index: int): bool = all {
    index < layouts.length(),
    begins({
      asked: asks(layouts[index]),
      needed: layouts[index].k + Spare + Faults,
      held: Set(),
    }),
  }

  /// A writer whose keepers did not answer has the shard's replicas hold
  /// the chunk whole.
  action beginWhole: bool =
    begins({
      asked: Replicas.map(n => { node: n, piece: Whole }),
      needed: 1 + Spare + Faults,
      held: Set(),
    })

  /// `one` is held for the put.
  action hold(one: Kept): bool = all {
    putting.asked.contains(one),
    holds(one),
    putting' = { ...putting, held: putting.held.union(Set(one)) },
    named' = named,
    sameLayouts,
    rounds' = rounds,
    lost' = lost,
  }

  /// The put names the chunk, of which enough is held.
  action name: bool = all {
    isPutting,
    putting.held.size() >= putting.needed,
    named' = true,
    putting' = NoPut,
    sameLayouts,
    sameKept,
    rounds' = rounds,
    lost' = lost,
  }

  /// The put is given up.
  action giveUp: bool = all {
    isPutting,
    putting' = NoPut,
    named' = named,
    sameLayouts,
    sameKept,
    rounds' = rounds,
    lost' = lost,
  }

  /// The last object that names the chunk is deleted.
  action unname: bool = all {
    named,
    named' = false,
    putting' = putting,
    sameLayouts,
    sameKept,
    rounds' = rounds,
    lost' = lost,
  }

  /// The grace passes: no put goes on for as long.
  action age: bool = all {
    not(isPutting),
    old' = kept,
    kept' = kept,
    renewed' = renewed,
    sameLayouts,
    sameNames,
    rounds' = rounds,
    lost' = lost,
  }

  /// A disk loses `one`.
  action lose(one: Kept): bool = all {
    lost < MaxLost,
    kept.contains(one),
    kept' = kept.exclude(Set(one)),
    lost' = lost + 1,
    old' = old,
    renewed' = renewed,
    sameLayouts,
    sameNames,
    rounds' = rounds,
  }

  /// The keeper of seat `i` of the layout `n` knows is `n`, lacks its piece,
  /// and makes it out of what lies about.
  action pull(n: int, i: int): bool = all {
    named,
    layoutOf(n).seats.indices().contains(i),
    layoutOf(n).seats[i] == n,
    not(Liars.contains(n)),
    not(kept.contains(seated(layoutOf(n), i))),
    makes(kept),
    holds(seated(layoutOf(n), i)),
    sameLayouts,
    sameNames,
    rounds' = rounds,
    lost' = lost,
  }

  /// Begins a round of `n` about `piece`, which it holds.
  action beginRound(n: int, piece: Piece, round: Round): bool = all {
    rounds.get(n) == Idle,
    kept.contains({ node: n, piece: piece }),
    rounds' = rounds.put(n, round),
    renewed' = renewed.filter(one => one.node != n),
    kept' = kept,
    old' = old,
    sameLayouts,
    sameNames,
    lost' = lost,
  }

  /// Ends the round of `n` about `piece`: it is gone, unless it was held
  /// since the round began.
  action endRound(n: int, piece: Piece): bool = {
    val one = { node: n, piece: piece }
    all {
      kept' = if (not(renewed.contains(one))) kept.exclude(Set(one)) else kept,
      rounds' = rounds.put(n, Idle),
      old' = old,
      renewed' = renewed,
      sameLayouts,
      sameNames,
      lost' = lost,
    }
  }

  /// `n` begins to sweep `piece`, old and named by nothing.
  action beginSweep(n: int, piece: Piece): bool = all {
    old.contains({ node: n, piece: piece }),
    not(named),
    beginRound(n, piece, Sweeping(piece)),
  }

  /// `n` sweeps what it began to.
  action sweep(n: int): bool = match rounds.get(n) {
    | Sweeping(piece) => endRound(n, piece)
    | _ => all { false, endRound(n, Whole) }
  }

  /// `n` begins to let go of `piece`, which no seat it knows of asks of it.
  action beginLeaving(n: int, piece: Piece): bool = all {
    named,
    not(asks(layoutOf(n)).contains({ node: n, piece: piece })),
    beginRound(n, piece, Leaving({
      piece: piece,
      layout: known.get(n),
      left: layoutOf(n).seats.indices(),
    })),
  }

  /// The keeper of seat `i`, asked by `n`, says that it has its piece, once
  /// it read it whole: the piece is new again.
  action confirm(n: int, i: int): bool = match rounds.get(n) {
    | Leaving(round) => {
      val one = seated(layouts[round.layout], i)
      all {
        round.left.contains(i),
        kept.contains(one) or Liars.contains(one.node),
        holds(one),
        rounds' = rounds.put(n, Leaving({ ...round, left: round.left.exclude(Set(i)) })),
        sameLayouts,
        sameNames,
        lost' = lost,
      }
    }
    | _ => all {
      false,
      sameKept,
      rounds' = rounds,
      sameLayouts,
      sameNames,
      lost' = lost,
    }
  }

  /// `n` removes its piece once every keeper it asked has its own, unless
  /// it was held since it began.
  action letGo(n: int): bool = match rounds.get(n) {
    | Leaving(round) => all { round.left == Set(), endRound(n, round.piece) }
    | _ => all { false, endRound(n, Whole) }
  }

  /// `n`'s round is cut short: a keeper did not answer, or `n` stopped.
  action stop(n: int): bool = all {
    rounds.get(n) != Idle,
    rounds' = rounds.put(n, Idle),
    sameLayouts,
    sameKept,
    sameNames,
    lost' = lost,
  }

  /// The layout is `at`, and nothing was put yet.
  action initAt(at: Layout): bool = all {
    layouts' = [at],
    known' = Nodes.mapBy(_ => 0),
    kept' = Set(),
    old' = Set(),
    rounds' = Nodes.mapBy(_ => Idle),
    renewed' = Set(),
    named' = false,
    putting' = NoPut,
    lost' = 0,
  }

  action init: bool = {
    nondet at = Layouts.oneOf()
    initAt(at)
  }

  pure val Pieces: Set[Piece] =
    Layouts.map(layout => asks(layout).map(one => one.piece)).flatten().union(Set(Whole))

  pure val Seats: Set[int] = Layouts.map(layout => layout.seats.indices()).flatten()

  action step: bool = {
    nondet n = Nodes.oneOf()
    nondet i = Seats.oneOf()
    nondet piece = Pieces.oneOf()
    nondet layout = Layouts.oneOf()
    nondet index = 0.to(MaxMoves).oneOf()
    any {
      move(layout),
      learn(n, index),
      begin(index),
      beginWhole,
      hold({ node: n, piece: piece }),
      name,
      giveUp,
      unname,
      age,
      lose({ node: n, piece: piece }),
      pull(n, i),
      beginSweep(n, piece),
      sweep(n),
      beginLeaving(n, piece),
      confirm(n, i),
      letGo(n),
      stop(n),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/storage.md#where-chunks-are-stored-in-a-cft-space
  //# A write returns once enough pieces are on disk to make the chunk again
  //# after a minority of the shard's replicas is lost.
  /// A named chunk has, of some code, as many pieces to spare as a put
  /// leaves, less those the disks lost.
  val outlasts: bool =
    named implies Codes.exists(k => pieces(kept, k) >= k + Spare - lost)

  val safety: bool = outlasts

  /// What lies about is what the layout asks for, and nothing else.
  val settled: bool = kept == asks(layouts[layouts.length() - 1])
}

/// From three whole copies to 2 of 4, and on to other keepers, on five nodes,
/// with one piece lost.
module n5 {
  pure val Copies = { k: 1, seats: [1, 2, 3] }
  pure val Coded = { k: 2, seats: [1, 2, 3, 4] }
  pure val Moved = { k: 2, seats: [5, 2, 3, 4] }
  pure val Turned = { k: 2, seats: [2, 1, 3, 4] }

  import pieces(
    Nodes = 1.to(5),
    Replicas = Set(1, 2, 3),
    Layouts = Set(Copies, Coded, Moved, Turned),
    Liars = Set(),
    Faults = 0,
    Spare = 1,
    MaxMoves = 3,
    MaxLost = 1
  ).*

  pure def at(n: int, k: int, i: int): Kept = { node: n, piece: { k: k, i: i } }

  /// A put that the first three keepers of `Coded` hold.
  action putCoded: bool =
    begin(layouts.length() - 1)
      .then(hold(at(1, 2, 0)))
      .then(hold(at(2, 2, 1)))
      .then(hold(at(3, 2, 2)))
      .then(name)

  /// Two copies, held by the first two replicas.
  action putWhole: bool =
    beginWhole.then(hold({ node: 1, piece: Whole })).then(hold({ node: 2, piece: Whole })).then(name)

  /// All keepers of the layout said that they have their pieces.
  action allConfirm(n: int): bool =
    confirm(n, 0).then(confirm(n, 1)).then(confirm(n, 2)).then(confirm(n, 3))

  /// The keeper that missed the put makes its piece.
  run aKeeperThatMissedAPutMakesItsPieceTest =
    initAt(Coded)
      .then(putCoded)
      .then(pull(4, 3))
      .then(all { assert(settled), assert(safety), age })

  /// A put is not over with as many pieces as make the chunk: a disk that
  /// fails then would lose it.
  run aPutHasPiecesToSpareTest =
    initAt(Coded)
      .then(begin(0))
      .then(hold(at(1, 2, 0)))
      .then(hold(at(2, 2, 1)))
      .then(name)
      .fail()

  /// Copies turn into pieces once there are keepers enough, and go once
  /// every keeper has its piece.
  run copiesTurnIntoPiecesTest =
    initAt(Copies)
      .then(putWhole)
      .then(move(Coded))
      .then(learn(1, 1))
      .then(learn(2, 1))
      .then(learn(3, 1))
      .then(learn(4, 1))
      .then(pull(1, 0))
      .then(pull(2, 1))
      .then(pull(3, 2))
      .then(pull(4, 3))
      .then(beginLeaving(1, Whole))
      .then(allConfirm(1))
      .then(letGo(1))
      .then(beginLeaving(2, Whole))
      .then(allConfirm(2))
      .then(letGo(2))
      .then(all { assert(settled), assert(safety), age })

  /// A copy does not go while a keeper has not said that it has its piece.
  run aCopyWaitsForEveryKeeperTest =
    initAt(Copies)
      .then(putWhole)
      .then(move(Coded))
      .then(learn(1, 1))
      .then(learn(2, 1))
      .then(learn(3, 1))
      .then(pull(1, 0))
      .then(pull(2, 1))
      .then(pull(3, 2))
      .then(beginLeaving(1, Whole))
      .then(confirm(1, 0))
      .then(confirm(1, 1))
      .then(confirm(1, 2))
      .then(letGo(1))
      .fail()

  /// Pieces turn back into copies.
  run piecesTurnIntoCopiesTest =
    initAt(Coded)
      .then(putCoded)
      .then(move(Copies))
      .then(learn(1, 1))
      .then(learn(2, 1))
      .then(learn(3, 1))
      .then(pull(1, 0))
      .then(pull(2, 1))
      .then(pull(3, 2))
      .then(beginLeaving(1, { k: 2, i: 0 }))
      .then(confirm(1, 0))
      .then(confirm(1, 1))
      .then(confirm(1, 2))
      .then(letGo(1))
      .then(all { assert(safety), assert(not(kept.contains(at(1, 2, 0)))), age })

  /// Two keepers that trade seats each make the other's piece before they
  /// let go of their own.
  run keepersTradeSeatsTest =
    initAt(Coded)
      .then(putCoded)
      .then(pull(4, 3))
      .then(move(Turned))
      .then(learn(1, 1))
      .then(learn(2, 1))
      .then(pull(1, 1))
      .then(pull(2, 0))
      .then(beginLeaving(1, { k: 2, i: 0 }))
      .then(allConfirm(1))
      .then(letGo(1))
      .then(beginLeaving(2, { k: 2, i: 1 }))
      .then(allConfirm(2))
      .then(letGo(2))
      .then(all { assert(settled), assert(safety), age })

  /// The layout goes from copies to pieces and back. Node 2, which heard,
  /// lets go of its piece on the word of the copies, while node 1, which has
  /// not, lets go of its copy on the word of the pieces: the word it gave
  /// made its copy new, so it does not.
  run nodesOfTwoLayoutsDoNotBothLetGoTest =
    initAt(Copies)
      .then(putWhole)
      .then(pull(3, 2))
      .then(move(Coded))
      .then(learn(1, 1))
      .then(learn(2, 1))
      .then(learn(3, 1))
      .then(learn(4, 1))
      .then(pull(1, 0))
      .then(pull(2, 1))
      .then(pull(3, 2))
      .then(pull(4, 3))
      .then(beginLeaving(1, Whole))
      .then(allConfirm(1))
      .then(move(Copies))
      .then(learn(2, 2))
      .then(beginLeaving(2, { k: 2, i: 1 }))
      .then(confirm(2, 0))
      .then(confirm(2, 1))
      .then(confirm(2, 2))
      .then(letGo(2))
      .then(letGo(1))
      .then(all {
        assert(kept.contains({ node: 1, piece: Whole })),
        assert(not(kept.contains(at(2, 2, 1)))),
        assert(safety),
        age,
      })

  /// A piece that a put holds again is not swept, though the sweep read that
  /// nothing names the chunk.
  run aSweepSparesWhatIsHeldAgainTest =
    initAt(Coded)
      .then(putCoded)
      .then(unname)
      .then(age)
      .then(beginSweep(1, { k: 2, i: 0 }))
      .then(putCoded)
      .then(sweep(1))
      .then(all { assert(kept.contains(at(1, 2, 0))), assert(safety), age })

  /// Nor is one that a put holds and has not named yet.
  run aSweepSparesWhatAPutHoldsTest =
    initAt(Coded)
      .then(begin(0))
      .then(hold(at(1, 2, 0)))
      .then(all { assert(safety), beginSweep(1, { k: 2, i: 0 }).fail() })

  /// Nor one of a chunk that is named, however old.
  run aNamedChunkIsNotSweptTest =
    initAt(Coded)
      .then(putCoded)
      .then(age)
      .then(beginSweep(1, { k: 2, i: 0 }))
      .fail()

  /// Pieces of two codes do not add up: one of each make nothing.
  run piecesOfTwoCodesDoNotAddUpTest =
    initAt(Coded)
      .then(putCoded)
      .then(all {
        assert(not(makes(Set(at(1, 2, 0), at(2, 3, 1), at(3, 3, 2))))),
        assert(not(makes(Set(at(1, 2, 0), at(2, 2, 0))))),
        assert(makes(Set(at(1, 2, 0), at(2, 2, 3)))),
        assert(makes(Set(at(1, 1, 0)))),
        age,
      })
}

/// Whole copies alone, two of them, whose seats move about four nodes.
module n4 {
  import pieces(
    Nodes = 1.to(4),
    Replicas = Set(1, 2),
    Layouts = Set({ k: 1, seats: [1, 2] }, { k: 1, seats: [3, 4] }, { k: 1, seats: [2, 3] }),
    Liars = Set(),
    Faults = 0,
    Spare = 1,
    MaxMoves = 3,
    MaxLost = 0
  ).*

  /// Copies go where the layout goes.
  run copiesFollowTheLayoutTest =
    initAt({ k: 1, seats: [1, 2] })
      .then(begin(0))
      .then(hold({ node: 1, piece: Whole }))
      .then(hold({ node: 2, piece: Whole }))
      .then(name)
      .then(move({ k: 1, seats: [3, 4] }))
      .then(learn(3, 1))
      .then(learn(4, 1))
      .then(learn(1, 1))
      .then(learn(2, 1))
      .then(pull(3, 0))
      .then(pull(4, 1))
      .then(beginLeaving(1, Whole))
      .then(confirm(1, 0))
      .then(confirm(1, 1))
      .then(letGo(1))
      .then(beginLeaving(2, Whole))
      .then(confirm(2, 0))
      .then(confirm(2, 1))
      .then(letGo(2))
      .then(all { assert(settled), assert(safety), age })
}

/// A committee of four, one of which lies, that turns the copies a put left
/// into pieces, 2 of 4, and trades a member that does not for a new one.
module n4f1 {
  pure val First = { k: 2, seats: [1, 2, 3, 4] }
  pure val Second = { k: 2, seats: [2, 3, 4, 5] }

  import pieces(
    Nodes = 1.to(5),
    Replicas = 1.to(4),
    Layouts = Set(First, Second),
    Liars = Set(4),
    Faults = 1,
    Spare = 1,
    MaxMoves = 2,
    MaxLost = 1
  ).*

  pure def at(n: int, i: int): Kept = { node: n, piece: { k: 2, i: i } }
  pure def whole(n: int): Kept = { node: n, piece: Whole }

  /// Three say that they have the whole, one of which lies.
  action putWhole: bool =
    beginWhole.then(hold(whole(1))).then(hold(whole(2))).then(hold(whole(4))).then(name)

  action allConfirm(n: int): bool =
    confirm(n, 0).then(confirm(n, 1)).then(confirm(n, 2)).then(confirm(n, 3))

  /// A put is not over with the word of as few as leave one copy.
  run aPutOutlastsALiarTest =
    initAt(First)
      .then(beginWhole)
      .then(hold(whole(1)))
      .then(hold(whole(4)))
      .then(name)
      .fail()

  /// The whole goes once each member has its piece, but for the liar.
  run membersKeepTheirPiecesAloneTest =
    initAt(First)
      .then(putWhole)
      .then(pull(1, 0))
      .then(pull(2, 1))
      .then(pull(3, 2))
      .then(beginLeaving(1, Whole))
      .then(allConfirm(1))
      .then(letGo(1))
      .then(beginLeaving(2, Whole))
      .then(allConfirm(2))
      .then(letGo(2))
      .then(all {
        assert(kept == Set(at(1, 0), at(2, 1), at(3, 2))),
        assert(safety),
        age,
      })

  /// A new member takes the last seat, which moves the others up one.
  run aMemberIsReplacedTest =
    initAt(First)
      .then(putWhole)
      .then(pull(1, 0))
      .then(pull(2, 1))
      .then(pull(3, 2))
      .then(move(Second))
      .then(learn(1, 1))
      .then(learn(2, 1))
      .then(learn(3, 1))
      .then(learn(5, 1))
      .then(pull(2, 0))
      .then(pull(3, 1))
      .then(pull(5, 3))
      .then(beginLeaving(1, { k: 2, i: 0 }))
      .then(allConfirm(1))
      .then(letGo(1))
      .then(all { assert(not(kept.contains(at(1, 0)))), assert(safety), age })
}
