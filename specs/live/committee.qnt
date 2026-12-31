// -*- mode: Bluespec; -*-

/// Answers that follow the data of a Byzantine fault tolerant shard: whose
/// word a node takes that nothing changed.
///
/// `live` takes the word of a shard's leader. Here one of the members may
/// lie, so no word of one member is enough for the node to take an answer to
/// stand.
///
/// - A node reads as of a moment from as many members as hold one honest one
///   at least, `F + 1`, and takes what they all say alike. Each of them
///   watches what it read there from then on.
/// - A member that applies a write to what it watches says so, once. Any one
///   that says so has the node read again: a lie costs a read. Nothing else it
///   says of the change counts, so that a liar cannot put the read off.
/// - Now and then a member says up to when it applied all there is, its closed
///   clock. An answer stands up to a moment once `F + 1` of those that watch
///   it say that nothing changed until then.
/// - Watches are in the memory of a member. One that starts again has none,
///   and says that it is another reign.
module committee {
  pure val Members: Set[int] = 1.to(4)
  /// One that lies.
  pure val Liar: int = 4
  pure val Honest: Set[int] = Members.exclude(Set(Liar))
  /// How many may lie.
  pure val F: int = 1
  /// How many are read from.
  pure val Asked: Set[Set[int]] = Members.powerset().filter(ms => ms.size() == F + 1)

  pure val Latest: int = 5
  pure val Moments: Set[int] = 1.to(Latest)
  pure val Blocks: int = 5
  pure val Turns: int = 4
  pure val Reigns: int = 1
  pure val Never: int = 0
  pure val Nothing: int = 0

  /// What the committee decided: when, and whether it writes what is read.
  type Block = { at: int, hits: bool }

  type Watch = { turn: int, reign: int }

  /// What a member says.
  type Word =
    | Changed({ turn: int })
    | Quiet({ reign: int, at: int })

  type Member = {
    // How much of what was decided it applied.
    applied: int,
    reign: int,
    watches: Set[int],
    // What it said that the node did not hear yet.
    told: List[Word],
  }

  /// What the node has of the answer.
  type Held = {
    turn: int,
    at: int,
    value: int,
    // The reign in which each of the members that watch does.
    watched: int -> int,
    // Up to when each says that nothing changed.
    until: int -> int,
    // Whether to read it again.
    stale: bool,
  }

  var decided: List[Block]
  var members: int -> Member
  var held: Held

  pure def later(a: int, b: int): int = if (a > b) a else b

  /// What a read as of `at` finds where `blocks` are applied: the last write.
  pure def valueOf(blocks: List[Block], at: int): int =
    blocks.indices().fold(Nothing, (last, i) =>
      if (blocks[i].hits and blocks[i].at <= at and i + 1 > last) i + 1 else last)
  def truth(at: int): int = valueOf(decided, at)

  def appliedBy(m: int): List[Block] = decided.slice(0, members.get(m).applied)

  /// The last moment nothing can still commit at, as `m` knows: another block
  /// may be of the same moment as the last.
  def closed(m: int): int = {
    val blocks = appliedBy(m)
    if (blocks.length() == 0) Never else blocks[blocks.length() - 1].at - 1
  }

  action init = all {
    decided' = List(),
    members' = Members.mapBy(_ => { applied: 0, reign: 0, watches: Set(), told: List() }),
    held' = { turn: 0, at: Never, value: Nothing, watched: Map(), until: Map(), stale: true },
  }

  action keepNode = held' = held

  action decide(at: int, hits: bool): bool = all {
    decided.length() < Blocks,
    decided.length() == 0 or at >= decided[decided.length() - 1].at,
    decided' = decided.append({ at: at, hits: hits }),
    members' = members,
    keepNode,
  }

  /// `m` applies the next block, and tells of what it watched that changed.
  action apply(m: int): bool = {
    val member = members.get(m)
    all {
      member.applied < decided.length(),
      val block = decided[member.applied]
      val hit = if (block.hits) member.watches else Set()
      members' = members.set(m, {
        ...member,
        applied: member.applied + 1,
        watches: member.watches.exclude(hit),
        told: hit.fold(member.told, (l, turn) => l.append(Changed({ turn: turn }))),
      }),
      decided' = decided,
      keepNode,
    }
  }

  /// `m` starts again: it watches nothing, and what it said is lost.
  action restart(m: int): bool = all {
    members.get(m).reign < Reigns,
    members' = members.setBy(m, member =>
      { ...member, reign: member.reign + 1, watches: Set(), told: List() }),
    decided' = decided,
    keepNode,
  }

  action quiet(m: int): bool = all {
    members.get(m).told.length() < 3,
    members' = members.setBy(m, member =>
      { ...member, told: member.told.append(Quiet({ reign: member.reign, at: closed(m) })) }),
    decided' = decided,
    keepNode,
  }

  /// The liar says whatever it likes.
  action lie(word: Word): bool = all {
    members.get(Liar).told.length() < 3,
    members' = members.setBy(Liar, member => { ...member, told: member.told.append(word) }),
    decided' = decided,
    keepNode,
  }

  /// Whether `m` may say that a read as of `at` finds `value`.
  def says(m: int, at: int, value: int): bool = or {
    m == Liar,
    closed(m) >= at and valueOf(appliedBy(m), at) == value,
  }

  /// Whether `m` applied a write past `at`.
  def changedPast(m: int, at: int): bool =
    appliedBy(m).indices().exists(i => appliedBy(m)[i].hits and appliedBy(m)[i].at > at)

  /// The node reads as of `at` from `asked`, which all say `value`, and which
  /// watch what they read unless it changed since. It may at any time, as when
  /// it hears nothing for long.
  action read(asked: Set[int], at: int, value: int): bool = {
    val turn = held.turn + 1
    val watch = asked.filter(m => m == Liar or not(changedPast(m, at)))
    all {
      held.turn < Turns,
      at >= held.at,
      asked.forall(m => says(m, at, value)),
      members' = members.keys().mapBy(m =>
        if (watch.contains(m) and m != Liar)
          { ...members.get(m), watches: members.get(m).watches.union(Set(turn)) }
        else members.get(m)),
      held' = {
        turn: turn, at: at, value: value,
        watched: watch.mapBy(m => members.get(m).reign),
        until: watch.mapBy(_ => at),
        stale: watch != asked,
      },
      decided' = decided,
    }
  }

  /// `h` once the node heard `word` from `m`.
  pure def heard(h: Held, m: int, word: Word): Held =
    if (not(h.watched.keys().contains(m))) h
    else match word {
      | Changed(c) =>
          if (c.turn != h.turn) h
          else {
            ...h,
            watched: h.watched.keys().exclude(Set(m)).mapBy(o => h.watched.get(o)),
            stale: true,
          }
      | Quiet(q) =>
          if (q.reign == h.watched.get(m)) { ...h, until: h.until.setBy(m, u => later(u, q.at)) }
          // It watches nothing any more.
          else {
            ...h,
            watched: h.watched.keys().exclude(Set(m)).mapBy(o => h.watched.get(o)),
            stale: true,
          }
    }

  action hear(m: int): bool = all {
    members.get(m).told.length() > 0,
    held' = heard(held, m, members.get(m).told.head()),
    members' = members.setBy(m, member => { ...member, told: member.told.tail() }),
    decided' = decided,
  }

  /// Up to when the answer is known to stand: `F + 1` of those that watch it,
  /// and so an honest one, say that nothing changed until then.
  def standsUntil: int = {
    val watch = held.watched.keys()
    Moments.fold(held.at, (last, at) =>
      if (watch.filter(m => held.until.get(m) >= at).size() >= F + 1) later(last, at) else last)
  }

  action step = {
    nondet m = oneOf(Honest)
    nondet at = oneOf(Moments)
    nondet hits = oneOf(Set(true, false))
    nondet asked = oneOf(Asked)
    nondet value = oneOf(0.to(Blocks))
    nondet from = oneOf(Members)
    nondet turn = oneOf(1.to(Turns))
    any {
      decide(at, hits),
      apply(m),
      apply(m),
      restart(m),
      quiet(m),
      lie(Quiet({ reign: 0, at: at })),
      lie(Changed({ turn: turn })),
      read(asked, at, truth(at)),
      read(asked, at, value),
      hear(from),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/live.md#on-bft-spaces
  //# **a member that lies cannot keep a change from you**, nor show you a
  //# value that nobody wrote
  /// An answer is the one of every moment the node takes it to stand at.
  val heldStands: bool = held.at != Never implies
    held.at.to(standsUntil).forall(at => truth(at) == held.value)

  /// No change is missed: where the node heard all that the honest ones that
  /// watch said, its answer is the one of whatever they applied.
  val noneMissed: bool = and {
    held.at != Never,
    not(held.stale),
  } implies held.watched.keys().intersect(Honest).forall(m =>
    members.get(m).reign == held.watched.get(m) and members.get(m).told.length() == 0
      implies valueOf(appliedBy(m), Latest) == held.value)

  /// An honest one watches, or the node is to read again.
  val noneForgotten: bool = and {
    held.at != Never,
    not(held.stale),
  } implies held.watched.keys().intersect(Honest) != Set()

  val safety: bool = and { heldStands, noneMissed, noneForgotten }

  // Witnesses: a simulation finds a state where each is false.

  /// No answer is taken to stand past the moment it was read at.
  val stoodOn: bool = not(held.at != Never and standsUntil > held.at)
  /// None is, where the liar is one of those that watch.
  val stoodOnALie: bool = not(held.at != Never and standsUntil > held.at
    and held.watched.keys().contains(Liar))
  /// Nothing is read a second time.
  val readAgain: bool = not(held.turn > 1 and held.value != Nothing)

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  /// Two blocks that write nothing which is read, applied by 1 and 2.
  run begun = init.then(decide(1, false)).then(decide(2, false))
    .then(apply(1)).then(apply(1)).then(apply(2)).then(apply(2))

  /// The liar alone does not make an answer stand past a write.
  run aLieAloneSaysNothingTest =
    begun.then(read(Set(1, 4), 1, Nothing))
      .then(decide(3, true))
      .then(lie(Quiet({ reign: 0, at: 4 }))).then(hear(4))
      .expect(standsUntil == 1 and safety)

  /// Nor with an honest one that is behind.
  run oneThatIsBehindHoldsItBackTest =
    begun.then(read(Set(1, 4), 1, Nothing))
      .then(decide(3, true)).then(decide(4, false))
      .then(lie(Quiet({ reign: 0, at: 4 }))).then(hear(4))
      .then(quiet(1)).then(hear(1))
      .expect(standsUntil == 1 and safety)

  /// Two honest ones do.
  run twoSayThatItStandsTest =
    begun.then(read(Set(1, 2), 1, Nothing))
      .then(decide(4, false)).then(apply(1)).then(apply(2))
      .then(quiet(1)).then(hear(1))
      .then(all { assert(standsUntil == 1), quiet(2) }).then(hear(2))
      .expect(standsUntil == 3 and safety)

  /// One that says so has the node read again, from others if it likes.
  run oneSaysThatItChangedTest =
    begun.then(read(Set(1, 4), 1, Nothing))
      .then(decide(3, true)).then(decide(4, false))
      .then(apply(1)).then(hear(1))
      .then(all { assert(held.stale), apply(1) }).then(apply(2)).then(apply(2))
      .then(read(Set(1, 2), 3, 3))
      .expect(not(held.stale) and safety)

  /// One that starts again watches nothing, and its word counts no more.
  run oneThatStartsAgainTest =
    begun.then(read(Set(1, 2), 1, Nothing)).then(restart(1))
      .then(decide(3, true)).then(decide(4, false)).then(apply(1)).then(apply(1))
      .then(quiet(1)).then(hear(1))
      .expect(held.stale and standsUntil == 1 and safety)
}
