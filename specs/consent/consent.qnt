// -*- mode: Bluespec; -*-

/// That a change of the committee of a BFT shard completes, whatever its
/// faulty members do and however late the blocks of a correct one come
/// (`crates/replication/bft`: `dag::member::posts`, `dag::core::posts` and
/// `replica::annals`).
///
/// The members change the committee through the shard's own blocks. Each
/// posts the key it votes with next; once a quorum's are on record, each
/// endorses the change that names them; and once a quorum's endorsements of
/// one change are, each offers the change with their signatures, which ends
/// the epoch. With as many faulty members as may be, each quorum is all of
/// the correct ones. So a change needs an order of every correct member to
/// commit, though the leaders may never refer to a block of one that is far
/// away.
///
/// `dag.qnt` has the consensus, and `pace.qnt` that it goes on to commit.
/// Here a round is one step, and of the consensus there is what a leader
/// block that commits takes in: the blocks of a quorum of the round before,
/// with all their authors made before them, down to the floor. Which
/// members' those are the adversary picks, and which make a block of a round
/// at all. A member that made none of the round before starts again, and its
/// block carries nothing.
///
/// - A member offers what is not on record in a block of its own, and again
///   every `Every` rounds (`offers`), whatever else its blocks carry: of the
///   `Window` blocks above the floor that may carry anything, other commands
///   leave it `Reserve`.
/// - What no height held for `Hand` rounds, a member hands on, and every
///   correct one offers it (`posts`).
/// - The record keeps the last `Kept` changes that each member endorsed. Of
///   the correct ones' there is an old endorsement about, which a faulty
///   member may have commit again at any time.
module consent {
  const Members: Set[str]
  const Liars: Set[str]
  const Faults: int
  /// The rounds from a leader block down to its floor.
  const Depth: int
  /// The rounds between two offers.
  const Every: int
  /// The blocks with commands a member may have above the floor, and how
  /// many of those it leaves for its offers.
  const Window: int
  const Reserve: int
  /// The rounds until what a member posted has reached the others.
  const Hand: int
  /// The rounds from a leader block that commits to the next, at most.
  const Gap: int
  /// How many changes of a member's endorsing are on record.
  const Kept: int

  pure val Correct: Set[str] = Members.exclude(Liars)
  pure val Quorum: int = Members.size() - Faults
  /// How many correct members' blocks are among a quorum's.
  pure val Honest: int = Quorum - Liars.size()

  /// A change that was endorsed before, and the one to make.
  type Which = Old | New

  /// The key this member votes with next; this member's endorsement of a
  /// change; and a change, with a quorum's endorsements.
  type Order = Key(str) | Endorse((str, Which)) | Change(Which)

  /// What a correct member's block carries.
  type Load = { round: int, orders: Set[Order] }

  /// A correct member: its blocks that carry anything and no leader block
  /// took in, above the floor; the round it offered something in last; and
  /// whether it made a block of the last round.
  type Member = { laden: Set[Load], offered: int, made: bool }

  /// What the heights of the epoch record: whose keys, and what each member
  /// endorsed, the latest last.
  type Annals = { keys: Set[str], endorsed: str -> List[Which] }

  var round: int
  var members: str -> Member
  var annals: Annals
  /// What each correct member posted, with the round it did.
  var posted: Set[{ order: Order, by: str, since: int }]
  /// The round of the last leader block that committed.
  var led: int
  /// Which change ended the epoch, if any did.
  var ended: Set[Which]

  // ------------------------------------------------------------------
  // The record
  // ------------------------------------------------------------------

  pure def endorses(record: Annals, member: str, which: Which): bool =
    record.endorsed.get(member).select(w => w == which) != List()

  pure def made(record: Annals, which: Which): bool =
    Members.filter(m => endorses(record, m, which)).size() >= Quorum

  pure def last(list: List[Which], most: int): List[Which] =
    if (list.length() <= most) list else list.slice(list.length() - most, list.length())

  pure def note(record: Annals, order: Order): Annals =
    match order {
      | Key(m) => { ...record, keys: record.keys.union(Set(m)) }
      | Endorse(by) =>
        if (endorses(record, by._1, by._2)) record
        else { ...record, endorsed: record.endorsed.set(by._1, last(record.endorsed.get(by._1).append(by._2), Kept)) }
      | Change(w) => record
    }

  /// Whether nothing more is to come of `order`.
  pure def holds(record: Annals, order: Order): bool =
    match order {
      | Key(m) => record.keys.contains(m)
      | Endorse(by) => endorses(record, by._1, by._2)
      | Change(w) => false
    }

  // ------------------------------------------------------------------
  // The members
  // ------------------------------------------------------------------

  /// What correct member `m` posts of itself by `record`.
  pure def due(record: Annals, m: str): Set[Order] = Set(
    Set(Key(m)),
    if (record.keys.size() >= Quorum) Set(Endorse((m, New))) else Set(),
    if (made(record, New)) Set(Change(New)) else Set(),
  ).flatten()

  /// What correct member `m` offers: its own, and what the others have
  /// handed on by now.
  def posts(m: str): Set[Order] =
    posted
      .filter(p => p.by == m or p.since + Hand <= round)
      .map(p => p.order)
      .filter(o => not(holds(annals, o)))

  def above(base: int, load: Load): bool = load.round > base - Depth

  /// Correct member `m` once it made its block of the round, with other
  /// commands to carry if it is `busy`, or made none.
  def makes(m: str, present: bool, busy: bool): Member = {
    val own = members.get(m)
    val laden = own.laden.filter(b => above(round, b))
    val offers = posts(m) != Set() and round >= own.offered + Every
    val room = laden.size() < Window
    val spare = laden.size() < (if (posts(m) != Set()) Window - Reserve else Window)
    if (not(present)) { ...own, laden: laden, made: false }
    else if (not(own.made)) { ...own, laden: laden, made: true }
    else if (offers and room)
      { laden: laden.union(Set({ round: round, orders: posts(m) })), offered: round, made: true }
    else if (busy and spare)
      { ...own, laden: laden.union(Set({ round: round, orders: Set() })), made: true }
    else { ...own, laden: laden, made: true }
  }

  /// What a leader block of the round after takes in of `m`'s blocks.
  def swept(m: Member): Set[Order] =
    m.laden.filter(b => above(round + 1, b)).map(b => b.orders).flatten()

  // ------------------------------------------------------------------
  // The rounds
  // ------------------------------------------------------------------

  action init = all {
    round' = 1,
    members' = Correct.mapBy(m => { laden: Set(), offered: 0, made: true }),
    annals' = { keys: Set(), endorsed: Members.mapBy(m => List()) },
    posted' = Correct.map(m => { order: Key(m), by: m, since: 0 }),
    led' = 0,
    ended' = Set(),
  }

  /// The correct members `present` make their blocks of the round, those of
  /// them that are `busy` with commands to carry. If the `leader` commits,
  /// it takes in those of the members in `takes`, and then `lies`, what
  /// faulty members' carry.
  action turn(present: Set[str], busy: Set[str], leader: bool, takes: Set[str], lies: List[Order]): bool = {
    val after = Correct.mapBy(m => makes(m, present.contains(m), busy.contains(m)))
    val orders = if (leader) takes.map(m => swept(after.get(m))).flatten() else Set()
    val honest = orders.fold(annals, (record, o) => note(record, o))
    val record = if (leader) lies.foldl(honest, (record, o) => note(record, o)) else annals
    val fresh = Correct.map(m => due(record, m).map(o => { order: o, by: m, since: round })).flatten()
    if (ended != Set()) done else all {
      present.size() >= Honest,
      leader or round < led + Gap,
      not(leader) or and { takes.subseteq(present), takes.size() >= Honest },
      round' = round + 1,
      members' = if (leader)
        Correct.mapBy(m => if (takes.contains(m)) { ...after.get(m), laden: Set() } else after.get(m))
      else after,
      annals' = record,
      posted' = posted.union(fresh.filter(p => not(posted.exists(q => q.order == p.order and q.by == p.by)))),
      led' = if (leader) round else led,
      ended' = Set(Old, New).filter(w => orders.contains(Change(w))),
    }
  }

  /// Nothing more happens in the epoch.
  action done = all {
    round' = round + 1,
    members' = members,
    annals' = annals,
    posted' = posted,
    led' = led,
    ended' = ended,
  }

  /// What a faulty member may have commit: what it signs itself, and what
  /// correct ones signed before.
  pure val Lies: Set[Order] = Members.map(m => Endorse((m, Old))).union(Liars.map(m => Endorse((m, New))))

  pure def every(lies: Set[Order]): List[Order] = lies.fold(List(), (list, o) => list.append(o))

  action step = {
    nondet present = Correct.powerset().filter(s => s.size() >= Honest).oneOf()
    nondet busy = Correct.powerset().oneOf()
    nondet leader = Set(true, false).oneOf()
    nondet takes = present.powerset().filter(s => s.size() >= Honest).oneOf()
    nondet lies = Set(List(), every(Lies)).oneOf()
    turn(present, busy, leader or round >= led + Gap, takes, lies)
  }

  // ------------------------------------------------------------------
  // What holds
  // ------------------------------------------------------------------

  /// How long a stage takes at most, from when a correct member posts what
  /// it needs: until all have it, until each has room for it, until each
  /// offered it, and until a leader block commits.
  pure val Stage: int = Hand + Depth + Every + 2 * Gap

  /// The epoch ends in time: after the keys, the endorsements and the
  /// change.
  val soon: bool = round > 3 * Stage + 1 implies ended == Set(New)

  /// No change but the one the correct members mean is made.
  val meant: bool = not(ended.contains(Old))

  val safety: bool = soon and meant

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  /// The leaders take in no block of `far`, who makes one every round, and a
  /// faulty member has the old endorsements commit again each time.
  action without(far: str): bool = {
    val near = Correct.exclude(Set(far))
    val leader = round >= led + Gap
    turn(Correct, Set(), leader, near, every(Members.map(m => Endorse((m, Old)))))
  }

  /// Every correct member has more commands than it may carry, and the
  /// leader blocks that commit are just as far apart as a floor is deep: the
  /// first at the round `phase`.
  action crowded(phase: int): bool = turn(Correct, Correct, round % Depth == phase, Correct, List())
}

/// Four members, one of them faulty: a quorum is the three others. The
/// leaders commit often.
module n4f1 {
  import consent(
    Members = Set("n1", "n2", "n3", "n4"), Liars = Set("n1"), Faults = 1,
    Depth = 8, Every = 2, Window = 6, Reserve = 4, Hand = 3, Gap = 3, Kept = 2,
  ).*

  run aMemberTooFarAwayForEveryLeaderHasItsSayTest =
    init.then((3 * Stage + 1).reps(_ => without("n4"))).expect(ended == Set(New))
}

/// The same with leader blocks that commit further apart than a floor is
/// deep.
module seldom {
  import consent(
    Members = Set("n1", "n2", "n3", "n4"), Liars = Set("n1"), Faults = 1,
    Depth = 8, Every = 4, Window = 4, Reserve = 2, Hand = 3, Gap = 9, Kept = 2,
  ).*

  run whatIsOfferedLastDoesNotSinkUnseenTest =
    init.then((3 * Stage + 1).reps(_ => crowded(7))).expect(ended == Set(New))

  run whatIsOfferedAgainFindsRoomTest =
    init.then((3 * Stage + 1).reps(_ => crowded(0))).expect(ended == Set(New))
}

/// Seven members, two of them faulty: a quorum is the five others, and a
/// leader block refers to blocks of three of those.
module n7f2 {
  import consent(
    Members = Set("n1", "n2", "n3", "n4", "n5", "n6", "n7"), Liars = Set("n1", "n2"), Faults = 2,
    Depth = 8, Every = 2, Window = 6, Reserve = 4, Hand = 3, Gap = 3, Kept = 2,
  ).*
}
