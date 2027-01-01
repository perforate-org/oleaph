// -*- mode: Bluespec; -*-

/// How a `cft` shard moves from one release of Oleaph to the next, node by node
/// and without a stop, and back again.
///
/// A level says how the commands of a shard are read and what they do. It is
/// part of the shard's state, and entries of its log change it, so replicas of
/// two releases do each command alike. A release knows two levels: its own and
/// the one before. Data that a level writes, the release before its own reads
/// too. Only once a level is settled may the shard write kinds of data that the
/// release before does not know. Until then the level can be lowered, and every
/// node go back.
///
/// The registry (`s0`) decides for all shards: it holds a course, which is a
/// level, whether that is settled, and how many courses came before. It raises
/// the level once every node told it a release that knows the next, and from
/// then on no node changes to one that does not. A shard takes the course by an
/// entry of its log that says it in full.
///
/// What the model leaves to others:
///
/// - That the log is one, and who leads: `specs/raft`. Here any replica that
///   applied all of it may append.
/// - A node that joins is as one that changes its release, for the registry.
module levels {
  const Nodes: Set[int]
  /// The newest release: release `r` knows the levels `r - 1` and `r`.
  const Newest: int
  /// The most entries of the log: a bound for the checker.
  const Last: int
  /// Whether nodes change their release as the registry allows, or at will.
  const IsOrderly: bool

  /// `Write` is a command that writes what the level has for it. `Novel` writes
  /// a kind of data that the level brought.
  /// `Take` has the shard take a course.
  type Entry =
    | Write
    | Novel
    | Take(Course)

  /// The `turn`th course: the level `settled` and, while it `isTrying`, the one
  /// after it.
  type Course = { turn: int, settled: int, isTrying: bool }

  /// The state of the shard.
  type State = {
    // The last it took.
    course: Course,
    // The latest level whose form of data it holds.
    written: int,
    // The latest level whose kinds of data it holds.
    novel: int,
    // Ghost: the level each write was done by.
    did: List[int],
  }

  /// A node: what its disk holds, up to `base`, and its memory, up to `at`. Its
  /// disk holds the log from `base` on.
  type Node = { release: int, isUp: bool, base: int, saved: State, at: int, state: State }

  var log: List[Entry]
  var nodes: int -> Node
  /// What the registry knows of: the release each node told, 0 while it changes.
  var told: int -> int
  /// The release that each node may change to, 0 if none.
  var allowed: int -> int
  /// The course that the registry decided on last.
  var decided: Course
  /// Ghost: that a node went back to an earlier release, and what its disk held.
  var returned: Set[{ node: int, state: State }]

  pure val Start: Course = { turn: 0, settled: 1, isTrying: false }

  pure val First: State = { course: Start, written: 1, novel: 1, did: [] }

  /// The level that commands are done by.
  pure def level(c: Course): int = if (c.isTrying) c.settled + 1 else c.settled

  pure def knows(release: int, level: int): bool = level == release or level == release - 1

  /// Whether `release` goes along with `c`. One that does not know the level
  /// that the shard may go back to waits until the one after it is settled.
  pure def follows(release: int, c: Course): bool =
    knows(release, level(c)) and knows(release, c.settled)

  /// Whether `release` opens files that hold `s`.
  pure def opens(release: int, s: State): bool = and {
    follows(release, s.course),
    s.written <= release + 1,
    s.novel <= release,
  }

  /// Whether a shard with the course `from` takes `c`: the registry decided on it
  /// later, and at most one level is between them. Else the entry does nothing.
  pure def takes(from: Course, c: Course): bool = and {
    c.turn > from.turn,
    c.settled >= from.settled,
    level(c) <= from.settled + 1,
  }

  /// Whether `release` can do `e` in `s`, rather than stop before it.
  pure def reads(release: int, s: State, e: Entry): bool = and {
    follows(release, s.course),
    match e {
      | Take(c) => takes(s.course, c) implies follows(release, c)
      | _ => true
    },
  }

  /// What a replica of `release` makes of `s` by `e`.
  pure def done(release: int, s: State, e: Entry): State =
    val acts = level(s.course)
    match e {
      | Write => { ...s, written: max(s.written, acts), did: s.did.append(acts) }
      | Novel => { ...s, written: max(s.written, acts), novel: acts, did: s.did.append(acts) }
      | Take(c) => if (takes(s.course, c)) { ...s, course: c } else s
    }

  pure def max(a: int, b: int): int = if (a > b) a else b

  /// Ghost: the state after the first `n` entries, which every replica is to
  /// have there, done by a release that is the level.
  def after(n: int): State =
    log.slice(0, n).foldl(First, (s, e) => done(level(s.course), s, e))

  /// Whether a node of `release` that starts from `s` at `base` gets through the
  /// rest of the log.
  def passes(release: int, base: int, s: State): bool = and {
    opens(release, s),
    log.slice(base, log.length()).foldl((true, s), (acc, e) =>
      (acc._1 and reads(release, acc._2, e), done(level(acc._2.course), acc._2, e))
    )._1,
  }

  action init: bool = all {
    log' = [],
    nodes' = Nodes.mapBy(_ =>
      { release: 1, isUp: true, base: 0, saved: First, at: 0, state: First }
    ),
    told' = Nodes.mapBy(_ => 1),
    allowed' = Nodes.mapBy(_ => 0),
    decided' = Start,
    returned' = Set(),
  }

  /// Every node is of release 2 and told so, and the shard is of level 2, which
  /// is not settled: runs from `init` seldom get this far and further still.
  action raisedInit: bool =
    val trying = { turn: 1, settled: 1, isTrying: true }
    val s = done(2, First, Take(trying))
    all {
      log' = [Take(trying)],
      nodes' = Nodes.mapBy(_ =>
        { release: 2, isUp: true, base: 0, saved: First, at: 1, state: s }
      ),
      told' = Nodes.mapBy(_ => 2),
      allowed' = Nodes.mapBy(_ => 0),
      decided' = trying,
      returned' = Set(),
    }

  /// `node`, which applied the whole log, appends `e`.
  action propose(node: int, e: Entry): bool =
    val me = nodes.get(node)
    val s = me.state
    all {
      me.isUp,
      me.at == log.length(),
      log.length() < Last,
      follows(me.release, s.course),
      match e {
        | Write => true
        | Novel => not(s.course.isTrying)
        // The registry decided on it, be it long ago.
        | Take(c) => c.turn <= decided.turn
      },
      log' = log.append(e),
      nodes' = nodes, told' = told, allowed' = allowed, decided' = decided, returned' = returned,
    }

  /// `node` applies the next entry, if its release can: it stops there if not,
  /// and leaves nothing out.
  action apply(node: int): bool =
    val me = nodes.get(node)
    all {
      me.isUp,
      me.at < log.length(),
      reads(me.release, me.state, log[me.at]),
      nodes' = nodes.set(node, {
        ...me, at: me.at + 1, state: done(me.release, me.state, log[me.at])
      }),
      log' = log, told' = told, allowed' = allowed, decided' = decided, returned' = returned,
    }

  /// `node` puts its state on disk, and drops the log before.
  action save(node: int): bool =
    val me = nodes.get(node)
    all {
      me.isUp,
      me.base < me.at,
      nodes' = nodes.set(node, { ...me, base: me.at, saved: me.state }),
      log' = log, told' = told, allowed' = allowed, decided' = decided, returned' = returned,
    }

  /// `node` takes the state of `from`, which is ahead, if it opens it.
  action restore(node: int, from: int): bool =
    val me = nodes.get(node)
    val other = nodes.get(from)
    all {
      me.isUp,
      other.isUp,
      me.at < other.at,
      opens(me.release, other.state),
      nodes' = nodes.set(node, {
        ...me, base: other.at, saved: other.state, at: other.at, state: other.state
      }),
      log' = log, told' = told, allowed' = allowed, decided' = decided, returned' = returned,
    }

  action stop(node: int): bool =
    val me = nodes.get(node)
    all {
      me.isUp,
      nodes' = nodes.set(node, { ...me, isUp: false, at: me.base, state: me.saved }),
      log' = log, told' = told, allowed' = allowed, decided' = decided, returned' = returned,
    }

  /// `node` starts with `release`, if that opens what its disk holds.
  action start(node: int, release: int): bool =
    val me = nodes.get(node)
    all {
      not(me.isUp),
      not(IsOrderly) or release == me.release or release == allowed.get(node),
      opens(release, me.saved),
      nodes' = nodes.set(node, { ...me, release: release, isUp: true }),
      returned' =
        if (release < me.release) returned.union(Set({ node: node, state: me.saved })) else returned,
      log' = log, told' = told, allowed' = allowed, decided' = decided,
    }

  /// The registry lets `node` change to `release`, which is to open what the
  /// node's disk holds. The disk is to hold that course: the
  /// log after one that it took before may have a level that the release does not
  /// know.
  action allow(node: int, release: int): bool =
    val me = nodes.get(node)
    all {
      told.get(node) != 0,
      release != me.release,
      opens(release, me.saved),
      me.saved.course == decided,
      allowed' = allowed.set(node, release),
      told' = told.set(node, 0),
      log' = log, nodes' = nodes, decided' = decided, returned' = returned,
    }

  /// `node` tells the registry its release, which ends its change.
  action tell(node: int): bool =
    val me = nodes.get(node)
    all {
      me.isUp,
      told.get(node) == 0,
      told' = told.set(node, me.release),
      allowed' = allowed.set(node, 0),
      log' = log, nodes' = nodes, decided' = decided, returned' = returned,
    }

  /// The registry decides on the next course.
  action decide(c: Course): bool = all {
    c.turn == decided.turn + 1,
    decided' = c,
    log' = log, nodes' = nodes, told' = told, allowed' = allowed, returned' = returned,
  }

  /// It raises the level, once every node knows the next one.
  action raise: bool = all {
    not(decided.isTrying),
    Nodes.forall(n => knows(told.get(n), decided.settled + 1)),
    decide({ ...decided, turn: decided.turn + 1, isTrying: true }),
  }

  /// It goes back to the level before.
  action lower: bool = all {
    decided.isTrying,
    decide({ ...decided, turn: decided.turn + 1, isTrying: false }),
  }

  /// It settles the level: none before it comes again.
  action settle: bool = all {
    decided.isTrying,
    decide({ turn: decided.turn + 1, settled: decided.settled + 1, isTrying: false }),
  }

  /// Steps of one kind that make little of a log that is this short: writes one
  /// after the other.
  val hasWritten: bool = log != [] and match log[log.length() - 1] {
    | Write => true
    | Novel => true
    | _ => false
  }

  action step: bool = {
    nondet node = oneOf(Nodes)
    nondet from = oneOf(Nodes)
    nondet release = oneOf(1.to(Newest))
    any {
      all { not(hasWritten), propose(node, Write) },
      all { not(hasWritten), propose(node, Novel) },
      propose(node, Take(decided)),
      // A raise that the registry took back since.
      all {
        not(decided.isTrying),
        decided.turn > 0,
        propose(node, Take({ ...decided, turn: decided.turn - 1, isTrying: true })),
      },
      apply(node),
      apply(from),
      save(node),
      restore(node, from),
      stop(node),
      start(node, nodes.get(node).release),
      start(node, allowed.get(node)),
      start(node, release),
      // Most are for the next level, or few runs raise it.
      allow(node, decided.settled + 1),
      allow(node, release),
      tell(node),
      raise,
      lower,
      settle,
    }
  }

  //= docs/cluster.md#levels
  //# It never does a command otherwise than the others.
  /// Replicas that applied as much of the log hold the same, whatever releases
  /// they are of.
  val alike: bool = Nodes.forall(n =>
    val me = nodes.get(n)
    me.state == after(me.at) and me.saved == after(me.base)
  )

  /// If nodes change as the registry allows, each gets through the log, with the
  /// release it has and with the one it may change to.
  val goesOn: bool = IsOrderly implies Nodes.forall(n =>
    val me = nodes.get(n)
    and {
      passes(me.release, me.base, me.saved) or allowed.get(n) != 0,
      allowed.get(n) != 0 implies passes(allowed.get(n), me.base, me.saved),
      me.isUp and told.get(n) != 0 implies passes(me.release, me.at, me.state),
    }
  )

  /// No node goes back to a release before a settled level.
  val settledStays: bool = Nodes.forall(n =>
    nodes.get(n).release >= nodes.get(n).saved.course.settled
  )

  /// The shard can take the course that the registry decided on.
  val catchesUp: bool = IsOrderly implies {
    val course = after(log.length()).course
    course == decided or takes(course, decided)
  }

  val safety: bool = and { alike, goesOn, settledStays, catchesUp }

  /// Not so in some runs: the simulations are to reach these.
  val neverReturns: bool = returned.forall(r => r.state.written < 2)
  val neverRaisesAgain: bool = log.select(e => match e {
    | Take(c) => c.isTrying
    | _ => false
  }).length() < 2
}

/// Three nodes, whose releases change as the registry allows.
module orderly {
  import levels(Nodes = Set(1, 2, 3), Newest = 3, Last = 7, IsOrderly = true).*

  run moved(node: int, release: int): bool =
    allow(node, release).then(stop(node)).then(start(node, release)).then(tell(node))

  run applied: bool = apply(1).then(apply(2)).then(apply(3))

  /// `node` appends `e`, and all apply it.
  run does(node: int, e: Entry): bool = propose(node, e).then(applied)

  run saved: bool = save(1).then(save(2)).then(save(3))

  run allMoved(release: int): bool =
    moved(1, release).then(moved(2, release)).then(moved(3, release))

  /// The shard takes the course that the registry decided on.
  run taken = propose(1, Take(decided)).then(applied)

  /// Every node is of release 2, and the shard tries level 2.
  run raised =
    init
      .then(does(1, Write))
      .then(saved)
      .then(allMoved(2))
      .then(raise)
      .then(taken)
      .then(does(1, Write))

  /// The shard went back to level 1.
  run lowered = raised.then(lower).then(taken)

  run settled = raised.then(settle).then(taken)

  /// `raisedInit` is where such a run ends.
  run raisedInitIsReachableTest =
    init
      .then(allMoved(2))
      .then(raise)
      .then(taken)
      .expect(and {
        log == [Take(decided)],
        nodes == Nodes.mapBy(_ => {
          release: 2, isUp: true, base: 0, saved: First, at: 1,
          state: { ...First, course: decided },
        }),
        told == Nodes.mapBy(_ => 2),
        allowed == Nodes.mapBy(_ => 0),
        decided == { turn: 1, settled: 1, isTrying: true },
      })

  /// Nodes of two releases do alike what is written between.
  run mixedTest =
    init
      .then(moved(1, 2))
      .then(does(1, Write))
      .then(does(2, Write))
      .expect(safety and nodes.get(1).state == nodes.get(2).state)

  run aRaiseWaitsForEveryNodeTest = init.then(moved(1, 2)).then(moved(2, 2)).then(raise.fail())

  /// Nor while a node changes its release, though it told a later one.
  run aRaiseWaitsForAChangeTest = init.then(allMoved(2)).then(allow(3, 1)).then(raise.fail())

  /// From then on no node changes to a release that does not know the level.
  run noneReturnsAfterTheRaiseTest =
    init.then(allMoved(2)).then(raise).then(allow(1, 1).fail())

  /// The shard goes back, and a node with it, which keeps what was written
  /// since.
  run returnTest =
    lowered
      .then(save(2))
      .then(moved(2, 1))
      .then(does(2, Write))
      .expect(and {
        safety,
        nodes.get(2).release == 1,
        nodes.get(2).state.did == [1, 2, 1],
        Nodes.forall(n => nodes.get(n).state == nodes.get(2).state),
      })

  run noneReturnsBeforeTheShardDoesTest = raised.then(save(1)).then(allow(1, 1).fail())

  /// A node that saved its state before the raise does not go back, though that
  /// state is of the level that the shard went back to: it would meet the raise.
  run noneReturnsWithADiskFromBeforeTest = lowered.then(allow(2, 1).fail())

  /// Nor while only the registry went back.
  run noneReturnsWithTheRegistryAloneTest =
    raised.then(lower).then(save(1)).then(allow(1, 1).fail())

  /// Once it is settled, the shard writes what the level brought, and no level
  /// comes before it.
  run novelTest = settled.then(does(1, Novel)).expect(nodes.get(2).state.novel == 2 and safety)
  run nothingNovelBeforeTest = raised.then(propose(1, Novel).fail())
  run settledTest = settled.then(lower.fail())

  /// The release after waits until the level is settled.
  run nextWaitsTest = raised.then(save(1)).then(allow(1, 3).fail())
  run nextTest =
    settled
      .then(save(1))
      .then(moved(1, 3))
      .then(does(1, Write))
      .expect(safety and nodes.get(1).state == nodes.get(2).state)

  /// The first raise, once more.
  run late = does(1, Take({ turn: 1, settled: 1, isTrying: true }))

  /// A late raise does nothing to a shard that went back since, and a node that
  /// went back with it goes on past it.
  run lateTest =
    lowered
      .then(save(2))
      .then(moved(2, 1))
      .then(late)
      .expect(safety and nodes.get(2).state.course == decided)
  run againTest =
    lowered
      .then(raise)
      .then(taken)
      .expect(safety and level(nodes.get(1).state.course) == 2)

  /// A shard that did not hear of a raise before the registry went back takes
  /// that, and the raise does nothing to it any more.
  run missedTest =
    init
      .then(allMoved(2))
      .then(raise)
      .then(lower)
      .then(taken)
      .then(late)
      .expect(safety and nodes.get(1).state.course == decided and level(decided) == 1)
}

/// Nodes start with any release at any time.
module wild {
  import levels(Nodes = Set(1, 2, 3), Newest = 3, Last = 7, IsOrderly = false).*

  /// The registry took every node to be of release 2, and node 3 went back
  /// without a word.
  run behind =
    init
      .then(allow(1, 2)).then(allow(2, 2)).then(allow(3, 2))
      .then(stop(1)).then(start(1, 2)).then(tell(1))
      .then(stop(2)).then(start(2, 2)).then(tell(2))
      .then(stop(3)).then(start(3, 2)).then(tell(3))
      .then(raise)
      .then(stop(3)).then(start(3, 1))
      .then(propose(1, Take(decided)))
      .then(apply(1))
      .then(propose(1, Write))
      .then(apply(1))

  /// It stops before the raise, and leaves nothing out.
  run stopsTest = behind.then(apply(3).fail())

  /// Nor does it take a state that it could not go on from.
  run takesNoneTest = behind.then(restore(3, 1).fail())

  /// It goes on once it is newer.
  run goesOnTest =
    behind
      .then(stop(3)).then(start(3, 2))
      .then(apply(3)).then(apply(3))
      .expect(safety and nodes.get(3).state == nodes.get(1).state)
}
