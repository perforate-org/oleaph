// -*- mode: Bluespec; -*-

/// Deleting the bodies of old versions of apps from the meta shard, while a
/// replica may still run its log from the start.
///
/// The code is in `crates/meta/src/apps/bodies/disuse.rs` (`discard`). The stamps are
/// each a `Revision`, the entry `Runs` is a `Lineup`, in
/// `crates/storage/src/command/install/lineup.rs`, and `Report` is an
/// `ImageReport`, in `crates/meta/src/nodes/image.rs`. A crash fault
/// tolerant shard logs only the digest of a version. Whoever applies a call
/// runs the body, which it fetches from the meta shard (`FromMeta` in
/// `crates/node/src/lib.rs`), and waits for ever if it is not there. A
/// replica that starts again applies its log from its last image on, with
/// the versions of that time.
///
/// The rules:
///
/// - Each change of the versions a space keeps has a stamp, one more than
///   the last. A shard takes the versions and their stamp in one log entry,
///   and skips an entry whose stamp is not newer than what it has.
/// - An app that has yet to be set up (`specs/setup`) comes by an entry of its
///   own, an `Install::Setup`, with the stamp of the records that it was read
///   from. A shard skips one that is older than what it has, and keeps its own
///   stamp, as it may still run other apps of that time.
/// - Each replica reports what its image on disk says: the stamp and the
///   span of keys, with the last membership in its log.
/// - A body that no record names since stamp `s` is deleted once the shards
///   that are past `s` cover every key. A shard is past `s` when every
///   member of one membership reported that same membership and an image of
///   stamp `s` or later.
/// - A body that another kept body is packed over stays.
/// - A node taken into a shard starts from the image of a member, even if it
///   still has an older log of that shard. No other change of members starts
///   before.
///
/// A new version may go to some people first (`specs/rollout`). Then the app
/// runs two versions at once, and a call may run either.
///
/// The model is of one space with one app, whose shard may split once. That
/// the replicas agree on the log is `specs/raft`, so there is one log for
/// each shard here, of which each replica has a prefix. Reports may be late,
/// lost, repeated and out of order.
module disuse {
  const Nodes: Set[str]
  /// The members at first.
  const Founders: Set[str]
  const Bodies: Set[str]
  /// How many times the records change, and members come or go, at most.
  const CHANGES: int
  const SEATINGS: int

  /// The halves of the keys of the space, one of which a split gives away.
  pure val Keys: Set[str] = Set("low", "high")

  /// How long a log is at most, and the numbers of its entries: the model
  /// checker takes only ranges of which it knows both ends.
  pure val LONGEST: int = 12
  pure val Counts: Set[int] = 0.to(LONGEST)

  /// What a shard's state says that matters here.
  type State = { stamp: int, runs: Set[str], span: Set[str] }

  type Entry =
    // The versions the app runs, by the records of a stamp.
    | Runs({ stamp: int, runs: Set[str] })
    // The same for an app that is set up as the entry is applied.
    | SetsUp({ stamp: int, runs: Set[str] })
    // The upper half of the keys goes to the second shard.
    | Splits
    // The members from here on.
    | Seats(Set[str])

  /// A shard: the state and the members its log starts from, and its log.
  type Shard = { base: State, founders: Set[str], log: List[Entry] }

  /// A replica: how many entries its image holds, and its log.
  type Replica = { start: int, end: int }

  /// `seats` is the length of the log up to the entry of the membership, 0
  /// for the founders.
  type Report = { shard: str, node: str, seats: int, stamp: int, span: Set[str] }

  /// The meta shard's records: the version the app runs, or the two while
  /// some people get a new one first, the stamp of the last change, and the
  /// stamp at which each body was last left.
  var stamp: int
  var runs: Set[str]
  var left: str -> int
  /// The bodies recorded, each with those it is packed over.
  var bodies: str -> Set[str]
  /// The last report of each replica that the meta shard took.
  var told: (str, str) -> Report

  /// The shards there are.
  var shards: str -> Shard
  /// What each node keeps of each shard.
  var replicas: (str, str) -> Replica
  /// The members that started from an image since they were taken in.
  var started: str -> Set[str]
  /// Entries leaders read from the records and have yet to log.
  var proposals: Set[{ stamp: int, runs: Set[str] }]
  /// Reports on their way, for ever.
  var mail: Set[Report]
  /// How many bodies were deleted (for the witnesses).
  var deleted: int

  // ------------------------------------------------------------------
  // What a log says
  // ------------------------------------------------------------------

  pure def apply(state: State, entry: Entry): State = match entry {
    | Runs(version) =>
        if (version.stamp > state.stamp) { ...state, stamp: version.stamp, runs: version.runs }
        else state
    | SetsUp(version) =>
        if (version.stamp >= state.stamp) { ...state, runs: version.runs }
        else state
    | Splits => { ...state, span: Set("low") }
    | Seats(_) => state
  }

  /// The state of `shard` after the first `count` entries of its log.
  pure def stateAt(shard: Shard, count: int): State =
    shard.log.slice(0, count).foldl(shard.base, (state, entry) => apply(state, entry))

  /// Where the last membership among the first `count` entries is.
  pure def seatsAt(shard: Shard, count: int): int =
    Counts.fold(0, (last, i) =>
      if (i > last and i <= count and isSeats(shard.log[i - 1])) i else last)

  pure def isSeats(entry: Entry): bool = match entry {
    | Seats(_) => true
    | _ => false
  }

  pure def membersOf(shard: Shard, seats: int): Set[str] =
    if (seats == 0) shard.founders
    else match shard.log[seats - 1] {
      | Seats(members) => members
      | _ => Set()
    }

  pure def lastSeats(shard: Shard): int = seatsAt(shard, shard.log.length())
  pure def members(shard: Shard): Set[str] = membersOf(shard, lastSeats(shard))

  /// The bodies that whoever applies the log from its entry `start` on may
  /// run.
  pure def needs(shard: Shard, start: int): Set[str] =
    Counts.filter(i => start <= i and i <= shard.log.length())
      .map(i => stateAt(shard, i).runs).flatten()

  // ------------------------------------------------------------------
  // When a body may go
  // ------------------------------------------------------------------

  /// The keys of the shards that are past `since`, by the reports.
  def covered(since: int): Set[str] =
    shards.keys().filter(s => told.keys().exists(r => r._1 == s)).map(s =>
      val reports = told.keys().filter(r => r._1 == s).map(r => told.get(r))
      reports.map(r => r.seats).map(seats => {
        val alike = reports.filter(r => r.seats == seats and r.stamp >= since)
        if (membersOf(shards.get(s), seats).subseteq(alike.map(r => r.node)))
          Keys.filter(key => alike.forall(r => r.span.contains(key)))
        else Set()
      }).flatten()
    ).flatten()

  /// Whether nothing needs `body` any more.
  def disused(body: str): bool = and {
    not(runs.contains(body)),
    Keys.subseteq(covered(left.get(body))),
    bodies.keys().forall(other => not(bodies.get(other).contains(body))),
  }

  /// Whether `body` can be had whole.
  def recorded(body: str): bool = and {
    bodies.keys().contains(body),
    bodies.get(body).subseteq(bodies.keys()),
  }

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action metaSame = all {
    stamp' = stamp, runs' = runs, left' = left, bodies' = bodies, deleted' = deleted,
  }
  action shardsSame = all {
    shards' = shards, replicas' = replicas, started' = started,
  }

  /// The app runs `body` from the start.
  action begin(body: str): bool = {
    val state = { stamp: 0, runs: Set(body), span: Keys }
    all {
      stamp' = 0,
      runs' = Set(body),
      left' = Bodies.mapBy(_ => 0),
      bodies' = Map(body -> Set()),
      told' = Map(),
      shards' = Map("first" -> { base: state, founders: Founders, log: List() }),
      replicas' = Founders.map(n => ("first", n)).mapBy(_ => { start: 0, end: 0 }),
      started' = Map("first" -> Founders),
      proposals' = Set(),
      mail' = Set(),
      deleted' = 0,
    }
  }

  action init = {
    nondet body = Bodies.oneOf()
    begin(body)
  }

  /// The records say that the app runs `now`.
  action names(now: Set[str]): bool = all {
    stamp < CHANGES,
    now != runs,
    stamp' = stamp + 1,
    runs' = now,
    left' = runs.exclude(now).fold(left, (known, body) => known.set(body, stamp + 1)),
    deleted' = deleted, told' = told,
    shardsSame, proposals' = proposals, mail' = mail,
  }

  /// The body of `body` is there, packed over the body the app ran if
  /// `packed`: whoever sends it sends what is not recorded.
  action sent(body: str, packed: bool): bool = {
    // One is packed over a whole body only, and while the app runs two, the
    // next one is sent whole.
    val over =
      if (packed and runs.size() == 1 and runs.forall(old => bodies.get(old) == Set())) runs
      else Set()
    // One that is recorded whole is not sent again.
    bodies' = if (recorded(body)) bodies else bodies.put(body, over)
  }

  /// Everybody gets `body` from now on: at once, or as the last of those
  /// who had the other.
  action install(body: str, packed: bool): bool = all {
    names(Set(body)),
    sent(body, packed),
  }

  /// Some people get `body` first. One that some got before it goes.
  action widen(live: str, body: str, packed: bool): bool = all {
    runs.contains(live),
    not(runs.contains(body)),
    names(Set(live, body)),
    sent(body, packed),
  }

  /// A leader reads the records, and is slow to log what they say.
  action propose: bool = all {
    proposals' = proposals.union(Set({ stamp: stamp, runs: runs })),
    metaSame, told' = told, shardsSame, mail' = mail,
  }

  action logged(s: str, entry: Entry): bool = all {
    shards.keys().contains(s),
    shards.get(s).log.length() < LONGEST,
    shards' = shards.setBy(s, shard => { ...shard, log: shard.log.append(entry) }),
    metaSame, told' = told, proposals' = proposals, mail' = mail,
  }

  /// A leader logs what it read.
  action log(s: str, read: { stamp: int, runs: Set[str] }): bool = all {
    proposals.contains(read),
    logged(s, Runs(read)),
    replicas' = replicas, started' = started,
  }

  /// A leader logs what it read of an app that has yet to be set up.
  action logSetup(s: str, read: { stamp: int, runs: Set[str] }): bool = all {
    proposals.contains(read),
    logged(s, SetsUp(read)),
    replicas' = replicas, started' = started,
  }

  /// The first shard splits: each of its members has a replica of the second
  /// once it applies that, which starts from the state of that moment.
  action split: bool = all {
    not(shards.keys().contains("second")),
    shards.get("first").log.length() < LONGEST,
    // A change of members under way ends first.
    members(shards.get("first")) == started.get("first"),
    val first = shards.get("first")
    val state = { ...stateAt(first, first.log.length()), span: Set("high") }
    all {
      shards' = shards
        .setBy("first", shard => { ...shard, log: shard.log.append(Splits) })
        .put("second", { base: state, founders: members(first), log: List() }),
      replicas' = members(first).fold(replicas, (kept, n) =>
        kept.put(("second", n), { start: 0, end: 0 })),
      started' = started.put("second", members(first)),
    },
    metaSame, told' = told, proposals' = proposals, mail' = mail,
  }

  /// The members of `s` change by `n`. One that started stays: the voters
  /// that commit the change have the log up to it.
  action seat(s: str, n: str): bool = all {
    shards.keys().contains(s),
    val shard = shards.get(s)
    val now = members(shard)
    val after = if (now.contains(n)) now.exclude(Set(n)) else now.union(Set(n))
    all {
      shard.log.select(isSeats).length() < SEATINGS,
      after != Set(),
      started.get(s).intersect(after) != Set(),
      logged(s, Seats(after)),
      replicas' = replicas,
      started' = started.setBy(s, those => those.intersect(after)),
    },
  }

  /// `n` gets the log up to its entry `end`.
  action extend(s: str, n: str, end: int): bool = all {
    replicas.keys().contains((s, n)),
    replicas.get((s, n)).end < end,
    end <= shards.get(s).log.length(),
    // Whoever is no member gets nothing. One that is taken in again gets no
    // more, for the log it still has, than what came before that: its image
    // would be that of a member then, and an older one could follow.
    members(shards.get(s)).contains(n),
    started.get(s).contains(n) or end < lastSeats(shards.get(s)),
    replicas' = replicas.setBy((s, n), kept => { ...kept, end: end }),
    shards' = shards, started' = started,
    metaSame, told' = told, proposals' = proposals, mail' = mail,
  }

  /// `n` writes an image of the first `start` entries to its disk, and drops
  /// those from its log.
  action image(s: str, n: str, start: int): bool = all {
    replicas.keys().contains((s, n)),
    replicas.get((s, n)).start < start,
    start <= replicas.get((s, n)).end,
    replicas' = replicas.setBy((s, n), kept => { ...kept, start: start }),
    shards' = shards, started' = started,
    metaSame, told' = told, proposals' = proposals, mail' = mail,
  }

  /// `n` starts from the image of the member `from`, with its log: `n` is
  /// new, or fell behind.
  action take(s: str, n: str, from: str): bool = all {
    shards.keys().contains(s),
    n != from,
    members(shards.get(s)).contains(n),
    started.get(s).contains(from),
    replicas.keys().contains((s, from)),
    // Only who knows that it is a member sends it anything.
    replicas.get((s, from)).end >= lastSeats(shards.get(s)),
    or {
      not(started.get(s).contains(n)),
      replicas.get((s, n)).end < replicas.get((s, from)).start,
    },
    replicas' = replicas.put((s, n), replicas.get((s, from))),
    started' = started.setBy(s, those => those.union(Set(n))),
    shards' = shards,
    metaSame, told' = told, proposals' = proposals, mail' = mail,
  }

  /// `n`, which its shard left out, drops what it has of it.
  action drop(s: str, n: str): bool = all {
    replicas.keys().contains((s, n)),
    not(members(shards.get(s)).contains(n)),
    replicas' = replicas.keys().exclude(Set((s, n))).mapBy(r => replicas.get(r)),
    shards' = shards, started' = started,
    metaSame, told' = told, proposals' = proposals, mail' = mail,
  }

  /// What `n` says of the image on its disk, and of the members it knows.
  def said(s: str, n: str): Report = {
    val kept = replicas.get((s, n))
    val state = stateAt(shards.get(s), kept.start)
    {
      shard: s, node: n, seats: seatsAt(shards.get(s), kept.end),
      stamp: state.stamp, span: state.span,
    }
  }

  /// `n` reports it.
  action report(s: str, n: str): bool = all {
    replicas.keys().contains((s, n)),
    mail' = mail.union(Set(said(s, n))),
    metaSame, told' = told, shardsSame, proposals' = proposals,
  }

  /// The meta shard takes `heard`, which may be an old report.
  action hear(heard: Report): bool = all {
    told' = told.put((heard.shard, heard.node), heard),
    metaSame, shardsSame, proposals' = proposals, mail' = mail,
  }

  /// The meta shard deletes `body`.
  action delete(body: str): bool = all {
    bodies.keys().contains(body),
    disused(body),
    bodies' = bodies.keys().exclude(Set(body)).mapBy(other => bodies.get(other)),
    deleted' = deleted + 1,
    stamp' = stamp, runs' = runs, left' = left,
    told' = told, shardsSame, proposals' = proposals, mail' = mail,
  }

  action step = {
    nondet s = shards.keys().oneOf()
    nondet n = Nodes.oneOf()
    nondet from = Nodes.oneOf()
    nondet body = Bodies.oneOf()
    nondet packed = Set(true, false).oneOf()
    nondet count = Counts.oneOf()
    any {
      install(body, packed),
      { nondet live = runs.oneOf() widen(live, body, packed) },
      propose,
      { nondet read = proposals.oneOf() log(s, read) },
      { nondet read = proposals.oneOf() logSetup(s, read) },
      split,
      seat(s, n),
      extend(s, n, count),
      image(s, n, count),
      take(s, n, from),
      drop(s, n),
      report(s, n),
      { nondet heard = mail.oneOf() hear(heard) },
      delete(body),
    }
  }

  /// A run of `step`s in which few dawdle, so that a random one often comes
  /// to where a body is deleted: a replica gets all of the log, and its image
  /// is of all it has.
  action hurry = {
    nondet s = shards.keys().oneOf()
    nondet n = Nodes.oneOf()
    nondet from = Nodes.oneOf()
    nondet body = Bodies.oneOf()
    nondet packed = Set(true, false).oneOf()
    val shard = shards.get(s)
    val here = replicas.keys().contains((s, n))
    any {
      install(body, packed),
      { nondet live = runs.oneOf() widen(live, body, packed) },
      all { not(proposals.exists(read => read.stamp == stamp)), propose },
      all { stateAt(shard, shard.log.length()).stamp < stamp, log(s, { stamp: stamp, runs: runs }) },
      split,
      seat(s, n),
      extend(s, n, shard.log.length()),
      all { here, image(s, n, replicas.get((s, n)).end) },
      take(s, n, from),
      drop(s, n),
      all { here, not(mail.contains(said(s, n))), report(s, n) },
      {
        nondet heard = mail.filter(r => not(told.keys().contains((r.shard, r.node))) or told.get((r.shard, r.node)) != r).oneOf()
        hear(heard)
      },
      delete(body),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Every member that started can get every body that it may run, also
  /// after it starts again from its image.
  val runnable: bool = shards.keys().forall(s =>
    started.get(s).forall(n =>
      needs(shards.get(s), replicas.get((s, n)).start).forall(recorded)))

  /// What the records name can be had.
  val installable: bool = runs.forall(recorded)

  /// There is always a member for a new one to start from.
  val joinable: bool = shards.keys().forall(s => started.get(s) != Set())

  val safety: bool = and { runnable, installable, joinable }

  // Witnesses: a simulation finds a state where each is false, or, where
  // chance seldom does, a scenario.

  /// No body is deleted.
  val neverDeleted: bool = deleted == 0
  /// None is deleted once the shard split.
  val neverDeletedApart: bool = not(and {
    deleted > 0,
    shards.keys().contains("second"),
    shards.get("second").log.length() > 0,
  })
  /// No body comes back after it was deleted.
  val neverBack: bool = not(deleted > 0 and bodies.keys() == Bodies)
  /// None is deleted while the app runs two versions.
  val neverDeletedBeside: bool = not(deleted > 0 and runs.size() == 2)
  /// No replica that was left out needs a body that is gone.
  val neverStranded: bool = replicas.keys().forall(r => or {
    started.get(r._1).contains(r._2),
    needs(shards.get(r._1), replicas.get(r).start).forall(recorded),
  })
}

module two {
  import disuse(Nodes = Set("A", "B", "C"), Founders = Set("A", "B"),
    Bodies = Set("x", "y", "z"), CHANGES = 4, SEATINGS = 3).*

  /// The app runs `body`, and `s` logs it.
  run runsNow(s: str, body: str): bool =
    install(body, false).then(propose).then(log(s, { stamp: stamp, runs: runs }))

  /// `n` gets all of the log.
  action follow(s: str, n: str): bool = extend(s, n, shards.get(s).log.length())
  /// `n`, which has all of the log, writes its image of that.
  action settle(s: str, n: str): bool = image(s, n, shards.get(s).log.length())
  /// `n` tells the meta shard what its image holds.
  run tell(s: str, n: str): bool = report(s, n).then(hear(said(s, n)))
  /// All of it.
  run pass(s: str, n: str): bool = follow(s, n).then(settle(s, n)).then(tell(s, n))

  /// The body of a version that the app left goes once every member's image
  /// is of later, and can come back.
  run anOldBodyGoesTest =
    begin("x")
      .then(runsNow("first", "y"))
      .then(pass("first", "A"))
      .then(pass("first", "B"))
      .then(delete("x"))
      .then(all { assert(bodies.keys() == Set("y") and safety), runsNow("first", "x") })
      .expect(bodies.keys() == Set("x", "y") and safety)

  /// The version the app runs stays, though every image names it.
  run theLiveBodyStaysTest =
    begin("x")
      .then(tell("first", "A"))
      .then(tell("first", "B"))
      .then(delete("x"))
      .fail()

  /// A member that ran the change, but would run its log from before that if
  /// it started again, holds the body back.
  run anImageFromBeforeHoldsItTest =
    begin("x")
      .then(runsNow("first", "y"))
      .then(pass("first", "A"))
      .then(follow("first", "B"))
      .then(tell("first", "B"))
      .then(delete("x"))
      .fail()

  /// So does one that said nothing, such as one that is down.
  run aSilentMemberHoldsItTest =
    begin("x")
      .then(runsNow("first", "y"))
      .then(pass("first", "A"))
      .then(delete("x"))
      .fail()

  /// What a leader read before the last change, and logs after it, changes
  /// nothing: its body may be gone.
  run aLateProposalIsSkippedTest =
    begin("x")
      .then(install("y", false))
      .then(propose)
      .then(runsNow("first", "z"))
      .then(pass("first", "A"))
      .then(pass("first", "B"))
      .then(delete("y"))
      .then(log("first", { stamp: 1, runs: Set("y") }))
      .then(follow("first", "A"))
      .expect(safety and stateAt(shards.get("first"), 2).runs == Set("z"))

  /// Nor does an app set up late, by what a leader read before the last
  /// change.
  run aLateSetupIsSkippedTest =
    begin("x")
      .then(install("y", false))
      .then(propose)
      .then(runsNow("first", "z"))
      .then(pass("first", "A"))
      .then(pass("first", "B"))
      .then(delete("y"))
      .then(logSetup("first", { stamp: 1, runs: Set("y") }))
      .then(follow("first", "A"))
      .expect(safety and stateAt(shards.get("first"), 2).runs == Set("z"))

  /// An app that was set up holds back the body of the version before until
  /// the shard took all of the records it was read from.
  run aSetupPassesNothingTest =
    begin("x")
      .then(install("y", false))
      .then(propose)
      .then(logSetup("first", { stamp: 1, runs: Set("y") }))
      .then(pass("first", "A"))
      .then(pass("first", "B"))
      .then(all {
        assert(stateAt(shards.get("first"), 1).runs == Set("y") and safety),
        delete("x"),
      })
      .fail()

  /// A shard that split off, of which the meta shard has yet to hear, holds
  /// the body back.
  run aShardUnheardOfHoldsItTest =
    begin("x")
      .then(split)
      .then(runsNow("first", "y"))
      .then(pass("first", "A"))
      .then(pass("first", "B"))
      .then(delete("x"))
      .fail()

  /// One whose shard splits after its image does not: the new shard starts
  /// from a state past the change.
  run aLaterSplitHoldsNothingTest =
    begin("x")
      .then(runsNow("first", "y"))
      .then(pass("first", "A"))
      .then(pass("first", "B"))
      .then(split)
      .then(delete("x"))
      .expect(safety)

  /// A member that started from an old image of another, and of which only
  /// that one told, holds the body back.
  run aNewMemberHoldsItTest =
    begin("x")
      .then(runsNow("first", "y"))
      .then(pass("first", "B"))
      .then(seat("first", "C"))
      .then(follow("first", "A"))
      .then(take("first", "C", "A"))
      .then(settle("first", "A"))
      .then(tell("first", "A"))
      .then(delete("x"))
      .fail()

  /// Whoever does not know of a new member sends it nothing: its own next
  /// report would say nothing of the member either.
  run anUnawareMemberFeedsNobodyTest =
    begin("x")
      .then(seat("first", "C"))
      .then(take("first", "C", "B"))
      .fail()

  /// A node that comes back with the log from before it was left out may need
  /// a body that is gone. It starts from the image of a member.
  run aNodeThatComesBackStartsAnewTest =
    begin("x")
      .then(seat("first", "B"))
      .then(runsNow("first", "y"))
      .then(pass("first", "A"))
      .then(delete("x"))
      .then(seat("first", "B"))
      .then(all { assert(safety and not(neverStranded)), follow("first", "A") })
      .then(take("first", "B", "A"))
      .expect(safety and neverStranded)

  /// It does not go on with that log until then: what it told of its image
  /// would count, though it may yet start from an older one.
  run aNodeThatComesBackGoesOnWithNoOldLogTest =
    begin("x")
      .then(seat("first", "B"))
      .then(runsNow("first", "y"))
      .then(seat("first", "B"))
      .then(all { assert(shards.get("first").log.length() == 3), extend("first", "B", 2) })
      .then(follow("first", "B"))
      .fail()

  /// A new member need not start before another goes, as long as one stays
  /// that it can start from. The body goes once it started too.
  run aMemberThatStartedStaysTest =
    begin("x")
      .then(seat("first", "C"))
      .then(seat("first", "A"))
      .then(runsNow("first", "y"))
      .then(pass("first", "B"))
      .then(delete("x"))
      .fail()

  /// The last member that started does not go.
  run theLastThatStartedStaysTest =
    begin("x").then(seat("first", "C")).then(seat("first", "A")).then(seat("first", "B")).fail()

  /// A body that came back and left again goes by when it last left.
  run aBodyLeftTwiceStaysForTheSecondTest =
    begin("x")
      .then(runsNow("first", "y"))
      .then(pass("first", "A"))
      .then(pass("first", "B"))
      .then(runsNow("first", "x"))
      .then(install("y", false))
      .then(delete("x"))
      .fail()

  /// A body that another is packed over stays as long as that does.
  run aBodyPackedOverStaysTest =
    begin("x")
      .then(install("y", true))
      .then(propose)
      .then(log("first", { stamp: 1, runs: Set("y") }))
      .then(pass("first", "A"))
      .then(pass("first", "B"))
      .then(delete("x"))
      .fail()

  /// `s` logs the versions the app runs now, and both members' images are of
  /// after that.
  run settled(s: str): bool =
    propose.then(log(s, { stamp: stamp, runs: runs })).then(pass(s, "A")).then(pass(s, "B"))

  /// While some people get a new version first, both bodies stay.
  run bothBodiesStayTest =
    begin("x")
      .then(widen("x", "y", false))
      .then(settled("first"))
      .then(all { assert(safety and not(disused("x"))), delete("y") })
      .fail()

  /// Once everybody gets it, the one before goes like any other.
  run theOneBeforeGoesOnceItIsOutTest =
    begin("x")
      .then(widen("x", "y", false))
      .then(settled("first"))
      .then(install("y", false))
      .then(settled("first"))
      .then(delete("x"))
      .expect(safety and bodies.keys() == Set("y"))

  /// One that was stopped stays for whoever may still run a call that some
  /// person made of it.
  run aStoppedOneStaysForTheLogTest =
    begin("x")
      .then(widen("x", "y", false))
      .then(settled("first"))
      .then(runsNow("first", "x"))
      .then(pass("first", "A"))
      .then(follow("first", "B"))
      .then(delete("y"))
      .fail()
  run aStoppedOneGoesTest =
    begin("x")
      .then(widen("x", "y", false))
      .then(settled("first"))
      .then(install("x", false))
      .then(settled("first"))
      .then(delete("y"))
      .expect(safety and bodies.keys() == Set("x"))

  /// So does one that made room for another.
  run oneThatMadeRoomStaysForTheLogTest =
    begin("x")
      .then(widen("x", "y", false))
      .then(settled("first"))
      .then(widen("x", "z", false))
      .then(propose)
      .then(log("first", { stamp: stamp, runs: runs }))
      .then(pass("first", "A"))
      .then(delete("y"))
      .fail()

  /// The body of a version that is neither goes while some people get a new
  /// one first, and can come back.
  run anOlderBodyGoesMeanwhileTest =
    begin("x")
      .then(install("y", false))
      .then(widen("y", "z", false))
      .then(settled("first"))
      .then(delete("x"))
      .then(all { assert(safety and not(neverDeletedBeside)), install("x", false) })
      .expect(safety and not(neverBack))
}
