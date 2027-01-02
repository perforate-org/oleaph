// -*- mode: Bluespec; -*-

/// How a `bft` shard moves from one release of Oleaph to the next and back,
/// where no registry decides and some members lie.
///
/// A level says what the commands of a shard do, as in `levels.qnt`. It is part
/// of the shard's state, and only the change that ends an epoch moves it, so a
/// quorum of the members consents to it, and it holds from the first command of
/// the next epoch on. Each member says once in an epoch, along with its next
/// key, which release it runs. Once all of them said one that knows the next
/// level, the members that go by the rules consent to raise it. They consent to
/// any other turn only as their operators say.
///
/// After the level went back it is held: no member says that it knows another
/// until the operators say so, so that its node can go back to the release
/// before.
///
/// What the model leaves to others:
///
/// - That the log is one, and that a quorum signed each change: `specs/dag`.
///   Here any member that applied all of it may append.
/// - That the members change: the next committee is the same here. One that
///   joins said nothing, and a raise waits for its word.
module epochs {
  const Nodes: Set[int]
  /// Those that lie: they say any release, and consent to anything.
  const Liars: Set[int]
  /// How many members end an epoch.
  const Quorum: int
  /// The newest release: release `r` knows the levels `r - 1` and `r`.
  const Newest: int
  /// The most entries of the log: a bound for the checker.
  const Last: int
  /// Whether operators go by the rules of the docs, or change the release of
  /// their nodes at will.
  const IsOrderly: bool

  /// How the level goes on.
  type Turn = Keep | Raise | Lower | Settle | Hold | Resume

  /// `Say` is what `node` says in `epoch` of the release it runs. `End` ends
  /// `epoch`.
  type Entry =
    | Write
    | Say({ node: int, epoch: int, release: int })
    | End({ epoch: int, turn: Turn })

  /// The level `settled` and, while the shard `isTrying`, the one after it. Where
  /// it `isHeld`, it does not go up by itself.
  type Heading = { settled: int, isTrying: bool, isHeld: bool }

  /// The state of the shard.
  type State = {
    heading: Heading,
    epoch: int,
    // The release that each member said in this epoch, 0 if it said none.
    said: int -> int,
    // Ghost: the level each write was done by.
    did: List[int],
  }

  /// A member: what its disk holds, up to `base`, and its memory, up to `at`.
  /// Its `words` are the releases that it said, each in its epoch.
  type Node = {
    release: int,
    isUp: bool,
    base: int,
    saved: State,
    at: int,
    state: State,
    words: Set[{ epoch: int, release: int }],
  }

  var log: List[Entry]
  var nodes: int -> Node
  /// Ghost: that an honest member went back to an earlier release.
  var hasReturned: bool

  val Honest: Set[int] = Nodes.exclude(Liars)

  pure def level(h: Heading): int = if (h.isTrying) h.settled + 1 else h.settled

  pure def knows(release: int, level: int): bool = level == release or level == release - 1

  pure def follows(release: int, h: Heading): bool =
    knows(release, level(h)) and knows(release, h.settled)

  /// Whether `h` may take `turn`.
  pure def takes(h: Heading, turn: Turn): bool = match turn {
    | Keep => true
    | Raise => not(h.isTrying)
    | Lower => h.isTrying
    | Settle => h.isTrying
    | Hold => not(h.isHeld)
    | Resume => h.isHeld
  }

  /// What `h` is after `turn`: the same, if it may not take that.
  pure def turned(h: Heading, turn: Turn): Heading =
    if (not(takes(h, turn))) h else match turn {
      | Keep => h
      | Raise => { ...h, isTrying: true, isHeld: false }
      | Lower => { ...h, isTrying: false, isHeld: true }
      | Settle => { settled: h.settled + 1, isTrying: false, isHeld: false }
      | Hold => { ...h, isHeld: true }
      | Resume => { ...h, isHeld: false }
    }

  val First: State = {
    heading: { settled: 1, isTrying: false, isHeld: false },
    epoch: 0,
    said: Nodes.mapBy(_ => 0),
    did: [],
  }

  /// Whether a member of `release` can do `e` in `s`, rather than stop.
  pure def reads(release: int, s: State, e: Entry): bool = and {
    follows(release, s.heading),
    match e {
      | End(c) => c.epoch == s.epoch implies follows(release, turned(s.heading, c.turn))
      | _ => true
    },
  }

  /// What a member makes of `s` by `e`, where commands are done by `acts`.
  pure def done(acts: int, s: State, e: Entry): State = match e {
    | Write => { ...s, did: s.did.append(acts) }
    | Say(c) =>
      // The first counts.
      if (c.epoch == s.epoch and s.said.get(c.node) == 0) {
        { ...s, said: s.said.set(c.node, c.release) }
      } else s
    | End(c) =>
      if (c.epoch == s.epoch) {
        ...s,
        heading: turned(s.heading, c.turn),
        epoch: s.epoch + 1,
        said: s.said.keys().mapBy(_ => 0),
      } else s
  }

  /// Ghost: the state after the first `n` entries.
  def after(n: int): State =
    log.slice(0, n).foldl(First, (s, e) => done(level(s.heading), s, e))

  val tip: State = after(log.length())

  /// Whether a member of `release` that starts from `s` at `base` gets through
  /// the rest of the log.
  def passes(release: int, base: int, s: State): bool = and {
    follows(release, s.heading),
    log.slice(base, log.length()).foldl((true, s), (acc, e) =>
      (acc._1 and reads(release, acc._2, e), done(level(acc._2.heading), acc._2, e))
    )._1,
  }

  action init: bool = all {
    log' = [],
    nodes' = Nodes.mapBy(_ => {
      release: 1, isUp: true, base: 0, saved: First, at: 0, state: First,
      words: Set(),
    }),
    hasReturned' = false,
  }

  /// Every node is of release 2 and the shard tries level 2, in its second
  /// epoch: runs from `init` seldom get this far and further still.
  action raisedInit: bool =
    val s = { ...First, heading: { settled: 1, isTrying: true, isHeld: false }, epoch: 1 }
    val said = Nodes.fold([], (acc, n) =>
      acc.append(Say({ node: n, epoch: 0, release: 2 }))
    )
    val whole = said.append(End({ epoch: 0, turn: Raise }))
    all {
      log' = whole,
      nodes' = Nodes.mapBy(_ => {
        release: 2, isUp: true, base: 0, saved: First, at: whole.length(), state: s,
        words: Set({ epoch: 0, release: 2 }),
      }),
      hasReturned' = false,
    }

  /// `node` is up, and applied the whole log.
  def isAbreast(node: int): bool =
    val me = nodes.get(node)
    me.isUp and me.at == log.length() and follows(me.release, me.state.heading)

  action logs(e: Entry): bool = all {
    log.length() < Last,
    log' = log.append(e),
  }

  action write(node: int): bool = all {
    Honest.contains(node),
    isAbreast(node),
    logs(Write),
    nodes' = nodes,
    hasReturned' = hasReturned,
  }

  /// The release that `node` says: while the level is held none that knows
  /// another, and the one before its own while its operator may still go back.
  def told(node: int, isSure: bool): int =
    val me = nodes.get(node)
    val now = level(me.state.heading)
    if (me.state.heading.isHeld or not(isSure)) now else me.release

  /// `node` says which release it runs, once in its epoch.
  action say(node: int, isSure: bool): bool =
    val me = nodes.get(node)
    val s = me.state
    all {
      Honest.contains(node),
      isAbreast(node),
      not(me.words.exists(w => w.epoch == s.epoch)),
      logs(Say({ node: node, epoch: s.epoch, release: told(node, isSure) })),
      nodes' = nodes.set(node, {
        ...me, words: me.words.union(Set({ epoch: s.epoch, release: told(node, isSure) }))
      }),
      hasReturned' = hasReturned,
    }

  /// A liar says anything.
  action lie(node: int, release: int): bool = all {
    Liars.contains(node),
    logs(Say({ node: node, epoch: tip.epoch, release: release })),
    nodes' = nodes,
    hasReturned' = hasReturned,
  }

  /// The members in `signers` end the epoch, and the level takes `turn`. An
  /// honest one consents only where the level can, and its release knows where
  /// that leads. It consents to raise it where every member said that it knows
  /// the next level, unless its operator has it do so: then it keeps to the
  /// release that it has as if it had said so.
  action end(signers: Set[int], turn: Turn, isByHand: bool): bool =
    val s = tip
    val goal = turned(s.heading, turn)
    val isRaise = turn == Raise
    all {
      signers.size() >= Quorum,
      takes(s.heading, turn),
      signers.intersect(Honest).forall(n => isAbreast(n) and follows(nodes.get(n).release, goal)),
      isRaise and not(isByHand) implies and {
        not(s.heading.isHeld),
        Nodes.forall(n => knows(s.said.get(n), level(goal))),
      },
      // The docs have all operators agree first.
      isRaise and isByHand and IsOrderly implies Honest.subseteq(signers),
      logs(End({ epoch: s.epoch, turn: turn })),
      nodes' = Nodes.mapBy(n =>
        val me = nodes.get(n)
        if (isRaise and signers.contains(n)) {
          ...me, words: me.words.union(Set({ epoch: s.epoch, release: me.release }))
        } else me
      ),
      hasReturned' = hasReturned,
    }

  /// `node` applies the next entry, if its release can: it stops there if not,
  /// and leaves nothing out.
  action apply(node: int): bool =
    val me = nodes.get(node)
    all {
      Honest.contains(node),
      me.isUp,
      me.at < log.length(),
      reads(me.release, me.state, log[me.at]),
      val acts = level(me.state.heading)
      nodes' = nodes.set(node, { ...me, at: me.at + 1, state: done(acts, me.state, log[me.at]) }),
      log' = log,
      hasReturned' = hasReturned,
    }

  action save(node: int): bool =
    val me = nodes.get(node)
    all {
      me.isUp,
      me.base < me.at,
      nodes' = nodes.set(node, { ...me, base: me.at, saved: me.state }),
      log' = log,
      hasReturned' = hasReturned,
    }

  /// `node` takes the state of `from`, which is ahead, if its release knows the
  /// level of that.
  action restore(node: int, from: int): bool =
    val me = nodes.get(node)
    val other = nodes.get(from)
    all {
      Honest.contains(node) and Honest.contains(from),
      me.isUp and other.isUp,
      me.at < other.at,
      follows(me.release, other.state.heading),
      nodes' = nodes.set(node, {
        ...me, base: other.at, saved: other.state, at: other.at, state: other.state
      }),
      log' = log,
      hasReturned' = hasReturned,
    }

  /// Whether the operator of `node` may have it go on with `release`: with a
  /// later one where that knows the level, and with an earlier one where the node
  /// did not say a later since the epoch that its disk is in.
  def mayRun(node: int, release: int): bool =
    val me = nodes.get(node)
    me.words.forall(w => w.epoch >= me.saved.epoch implies w.release <= release)

  /// `node` stops, and starts again with `release` from what its disk holds.
  action restart(node: int, release: int): bool =
    val me = nodes.get(node)
    all {
      Honest.contains(node),
      follows(release, me.saved.heading),
      IsOrderly implies mayRun(node, release),
      nodes' = nodes.set(node, { ...me, release: release, at: me.base, state: me.saved }),
      hasReturned' = (hasReturned or (release < me.release and me.saved.did.length() > 0
        and me.saved.did.select(l => l > release).length() > 0)),
      log' = log,
    }

  val hasWritten: bool = log != [] and log[log.length() - 1] == Write

  action step: bool = {
    nondet node = oneOf(Nodes)
    nondet from = oneOf(Nodes)
    nondet release = oneOf(1.to(Newest))
    nondet isSure = oneOf(Set(true, false))
    nondet signers = oneOf(Nodes.powerset().filter(s => s.size() >= Quorum))
    nondet turn = oneOf(Set(Keep, Raise, Lower, Settle, Hold, Resume))
    any {
      all { not(hasWritten), write(node) },
      say(node, isSure),
      say(from, true),
      lie(node, release),
      end(signers, turn, false),
      end(Nodes, Raise, isSure),
      end(signers, turn, true),
      apply(node),
      apply(from),
      save(node),
      restore(node, from),
      restart(node, release),
      restart(from, tip.heading.settled + 1),
    }
  }

  //= docs/bft.md#levels
  //# It never does a command otherwise than the others.
  /// Honest members that applied as much of the log hold the same, whatever
  /// releases they are of.
  val alike: bool = Honest.forall(n =>
    val me = nodes.get(n)
    me.state == after(me.at) and me.saved == after(me.base)
  )

  /// If operators go by the rules, each honest member gets through the log: no
  /// liar has the others leave one behind.
  val goesOn: bool = IsOrderly implies Honest.forall(n =>
    val me = nodes.get(n)
    passes(me.release, me.base, me.saved) and passes(me.release, me.at, me.state)
  )

  /// Whoever goes by a level knows it, and no level comes before a settled one.
  val settledStays: bool = Honest.forall(n =>
    val me = nodes.get(n)
    follows(me.release, me.saved.heading) and me.saved.heading.settled <= tip.heading.settled
  )

  val safety: bool = and { alike, goesOn, settledStays }

  /// Not so in some runs: the simulations are to reach these.
  val neverReturns: bool = not(hasReturned)
  val neverRaisesAgain: bool = log.select(e => match e {
    | End(c) => c.turn == Raise
    | _ => false
  }).length() < 2
}

/// Four members, one of which lies, where operators go by the rules.
module ruled {
  import epochs(
    Nodes = Set(1, 2, 3, 4), Liars = Set(4), Quorum = 3, Newest = 3, Last = 16, IsOrderly = true
  ).*

  run applied: bool = apply(1).then(apply(2)).then(apply(3))

  run does(node: int): bool = write(node).then(applied)

  run says(node: int): bool = say(node, true).then(applied)

  run lies(release: int): bool = lie(4, release).then(applied)

  run ends(turn: Turn, isByHand: bool): bool = end(Set(1, 2, 3), turn, isByHand).then(applied)

  run allRun(release: int): bool =
    restart(1, release).then(restart(2, release)).then(restart(3, release))

  run saved: bool = save(1).then(save(2)).then(save(3))

  run raised =
    init
      .then(allRun(2))
      .then(says(1)).then(says(2)).then(says(3)).then(lies(2))
      .then(ends(Raise, false))

  /// The shard went back, and each member wrote that down.
  run lowered = raised.then(does(1)).then(ends(Lower, true)).then(saved)

  run raisedInitIsReachableTest =
    init
      .then(allRun(2))
      .then(says(1)).then(says(2)).then(says(3)).then(lies(2))
      .then(ends(Raise, false))
      .expect(and {
        log.length() == 5,
        nodes.get(1).state.epoch == 1,
        nodes.get(1).state.heading == { settled: 1, isTrying: true, isHeld: false },
      })

  /// The level holds from the epoch after on, for all at once.
  run raiseTest = raised.then(does(1)).expect(safety and nodes.get(2).state.did == [2])

  /// The level does not go up before each said that it knows the next.
  run aRaiseWaitsForEveryWordTest =
    init.then(allRun(2)).then(says(1)).then(says(2)).then(lies(2))
      .then(end(Set(1, 2, 3), Raise, false).fail())

  /// Nor does a liar hasten it.
  run aLiarRaisesNothingTest =
    init.then(allRun(2)).then(lies(2)).then(end(Set(1, 2, 4), Raise, false).fail())

  /// A member whose operator may still go back does not say that it knows more.
  run noneIsLeftBehindTest =
    init.then(allRun(2))
      .then(says(1)).then(says(2)).then(say(3, false)).then(applied).then(lies(2))
      .then(end(Set(1, 2, 4), Raise, false).fail())

  /// Nor does one of the release before, which another quorum could leave behind.
  run theReleaseBeforeSaysSoTest =
    init.then(restart(1, 2)).then(restart(2, 2))
      .then(says(1)).then(says(2)).then(says(3)).then(lies(2))
      .then(end(Set(1, 2, 4), Raise, false).fail())

  /// The shard goes back, and a member with it, which keeps what was written.
  run returnTest =
    lowered.then(restart(3, 1)).then(does(3)).then(does(1))
      .expect(safety and nodes.get(3).state.did == [2, 1, 1] and hasReturned)

  /// It stays, whatever the members said.
  run heldTest =
    lowered.then(says(1)).then(says(2)).then(says(3)).then(lies(3))
      .then(end(Set(1, 2, 3), Raise, false).fail())
  run resumedTest =
    lowered
      .then(ends(Resume, true))
      .then(says(1)).then(says(2)).then(says(3)).then(lies(3))
      .then(ends(Raise, false))
      .expect(safety and level(nodes.get(1).state.heading) == 2)

  /// What they said in an earlier epoch counts no more.
  run wordsHoldForAnEpochTest =
    lowered.then(ends(Resume, true)).then(end(Set(1, 2, 3), Raise, false).fail())
  /// While the level is held, a member may say which release it runs and still
  /// go back to the one before.
  run heldMembersMayReturnTest =
    lowered.then(says(1)).then(restart(1, 1)).then(apply(1)).then(does(1))
      .expect(safety and hasReturned)

  run noneReturnsWhileItIsTriedTest = raised.then(saved).then(restart(1, 1).fail())
  /// A disk from before the raise is no way back.
  run noneReturnsWithADiskFromBeforeTest =
    raised.then(ends(Lower, true)).then(restart(1, 1).fail())
  run settledTest =
    raised.then(ends(Settle, true)).then(saved).then(end(Set(1, 2, 3), Lower, true).fail())
  run nextTest =
    raised.then(ends(Settle, true)).then(saved).then(restart(1, 3)).then(does(1))
      .expect(safety and nodes.get(1).state == nodes.get(2).state)
  run nextWaitsTest = raised.then(saved).then(restart(1, 3).fail())
}

/// Operators start their nodes with any release at any time.
module unruled {
  import epochs(
    Nodes = Set(1, 2, 3, 4), Liars = Set(4), Quorum = 3, Newest = 3, Last = 16, IsOrderly = false
  ).*

  /// A quorum raised the level though member 3 is of the release before.
  run behind =
    init
      .then(restart(1, 2)).then(restart(2, 2))
      .then(end(Set(1, 2, 4), Raise, true))
      .then(apply(1))
      .then(write(1))
      .then(apply(1))

  /// It stops before the next epoch, and leaves nothing out.
  run stopsTest = behind.then(apply(3).fail())
  run takesNoneTest = behind.then(restore(3, 1).fail())
  run goesOnTest =
    behind.then(restart(3, 2)).then(apply(3)).then(apply(3))
      .expect(safety and nodes.get(3).state == nodes.get(1).state)
  /// Nor does it consent to what it does not know.
  run consentsToNoneTest =
    init.then(restart(1, 2)).then(restart(2, 2)).then(end(Set(1, 2, 3), Raise, true).fail())
}
