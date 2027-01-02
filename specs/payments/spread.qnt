// -*- mode: Bluespec; -*-

/// What the leaders of several shards hold for an app's call that awaits the
/// answer to a request which cannot be taken back: `payments.qnt` has the
/// rules of one leader, and why.
///
/// A call whose keys lie on several shards runs at the node that it came to,
/// its coordinator, which reads the shards and writes them in two phases. No
/// leader knows of the others' holds. So:
///
/// - Before a payment, the coordinator asks the leader of each shard that the
///   call touched to hold its keys there. A leader says that they stand when it
///   holds them, no transaction prepared there is to change them, and they are
///   as the call read them. The payment is sent once all said so of one run.
/// - One whose holds are new and that finds another's in the way lets go of all
///   its own before it waits: nothing was paid. From then on it asks the shards
///   one by one, in their order, so that two do not turn each other away for
///   ever.
/// - One that paid does not let go. If the one in the way comes before it, by
///   an order of all calls, it yields: others that paid may pass its holds.
///   In a ring of calls that wait for each other, one waits for one that comes
///   before it. So one yields, and not all do.
/// - A shard prepares a part of a call only if nobody else holds what it
///   touches there, or the call paid. One that is refused waits with nothing
///   prepared.
module spread {
  const Keys: Set[str]
  /// The shard of each key.
  const Home: str -> int
  /// The calls, by their place in the order.
  const Calls: Set[int]

  /// What a call touches up to a payment, or up to its end.
  type Step = { reads: Set[str], writes: Set[str] }
  /// The steps of each call. Each but the last ends in a payment.
  const Steps: int -> List[Step]
  /// Whether leaders change.
  const Faults: bool

  /// - `Ready`: it is to run.
  /// - `Asking`: it ran and wants to pay; on these shards its keys stand.
  /// - `Waiting`: these held what it wants.
  /// - `Paying`: it awaits the answer to its payment.
  /// - `Preparing`: it ran to its end; these shards prepared its parts.
  type Stage =
    | Ready
    | Asking(Set[int])
    | Waiting(Set[int])
    | Paying
    | Preparing(Set[int])
    | Done

  var store: str -> int
  var stage: int -> Stage
  /// How many of its payments were answered.
  var paid: int -> int
  /// What each call saw in the keys it read as it last ran.
  var saw: int -> (str -> int)
  /// The same, of the run that it last paid for.
  var sawPaid: int -> (str -> int)
  /// The keys held for each call, on all shards.
  var held: int -> Step
  /// The calls whose holds on a shard others may pass.
  var yielding: Set[(int, int)]
  /// The calls that ask the shards one by one.
  var inTurn: Set[int]
  /// Which call prepared to change a key; none below zero.
  var locks: str -> int
  var wasted: Set[int]
  /// The calls that went on though another held a key of theirs.
  var bold: Set[int]
  /// Whether a hold was lost.
  var lost: bool

  // ------------------------------------------------------------------
  // Rules
  // ------------------------------------------------------------------

  pure val Places: Set[int] = 0.to(2)
  pure val Nothing: Step = { reads: Set(), writes: Set() }
  pure val Shards: Set[int] = Keys.map(key => Home.get(key))

  pure def through(call: int, n: int): Step = {
    pure val upTo = Places.filter(i => i <= n and i < Steps.get(call).length())
    {
      reads: upTo.map(i => Steps.get(call)[i].reads).flatten(),
      writes: upTo.map(i => Steps.get(call)[i].writes).flatten(),
    }
  }

  pure def last(call: int): int = Steps.get(call).length() - 1

  pure def holdsBack(has: Step, wants: Step): bool = or {
    wants.writes.intersect(has.reads.union(has.writes)) != Set(),
    wants.reads.intersect(has.writes) != Set(),
  }

  /// What of `whole` lies on `shard`.
  pure def share(whole: Step, shard: int): Step = {
    reads: whole.reads.filter(key => Home.get(key) == shard),
    writes: whole.writes.filter(key => Home.get(key) == shard),
  }

  pure def both(one: Step, other: Step): Step =
    { reads: one.reads.union(other.reads), writes: one.writes.union(other.writes) }

  pure def keysOf(whole: Step): Set[str] = whole.reads.union(whole.writes)
  pure def shardsOf(whole: Step): Set[int] = keysOf(whole).map(key => Home.get(key))

  def touches(call: int): Step = through(call, paid.get(call))
  def pays(call: int): bool = paid.get(call) < last(call)
  def hasPaid(call: int): bool = paid.get(call) > 0

  /// The calls whose holds on `shard` bar `call`.
  def inTheWay(call: int, shard: int): Set[int] =
    Calls.exclude(Set(call)).filter(other => and {
      holdsBack(share(held.get(other), shard), share(touches(call), shard)),
      not(hasPaid(call) and yielding.contains((other, shard))),
    })

  /// The calls whose holds on `shard` are in the way of `call`, though it may
  /// pass them.
  def passed(call: int, shard: int): bool =
    Calls.exclude(Set(call)).exists(other =>
      holdsBack(share(held.get(other), shard), share(touches(call), shard)))

  /// Whether what `call` touches on `shard` is as it read it, and stays so for
  /// all that any transaction prepared.
  def stands(call: int, shard: int): bool =
    keysOf(share(touches(call), shard)).forall(key => and {
      Set(-1, call).contains(locks.get(key)),
      saw.get(call).keys().contains(key) implies saw.get(call).get(key) == store.get(key),
    })

  def waits(call: int): bool = match stage.get(call) {
    | Waiting(_) => true
    | _ => false
  }

  def wakes(call: int): bool =
    shardsOf(touches(call)).forall(shard => inTheWay(call, shard) == Set())

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  /// The coordinator runs a call, on what the keys hold.
  action start(call: int): bool = all {
    or { stage.get(call) == Ready, waits(call) and (wakes(call) or hasPaid(call)) },
    saw' = saw.set(call, touches(call).reads.mapBy(key => store.get(key))),
    stage' = stage.set(call,
      if (pays(call)) Asking(Set())
      else if (touches(call).writes == Set()) Done
      else Preparing(Set())),
    held' = if (not(pays(call)) and touches(call).writes == Set()) held.set(call, Nothing) else held,
    store' = store, paid' = paid, sawPaid' = sawPaid, yielding' = yielding, inTurn' = inTurn,
    locks' = locks, wasted' = wasted, bold' = bold, lost' = lost,
  }

  /// The leader of `shard` is asked to hold what `call` touches there.
  action ask(call: int, shard: int): bool = all {
    val stood = match stage.get(call) { | Asking(those) => those | _ => Set() }
    val left = shardsOf(touches(call)).exclude(stood)
    val others = inTheWay(call, shard)
    val mine = Shards.map(every => (call, every))
    all {
      match stage.get(call) { | Asking(_) => true | _ => false },
      left.contains(shard),
      inTurn.contains(call) implies left.forall(other => shard <= other),
      if (others != Set()) all {
        stage' = stage.set(call, Waiting(others)),
        held' = if (hasPaid(call)) held else held.set(call, Nothing),
        inTurn' = if (hasPaid(call)) inTurn else inTurn.union(Set(call)),
        yielding' = if (hasPaid(call) and others.exists(other => other < call)) yielding.union(mine)
          else yielding,
        bold' = bold,
      } else all {
        stage' = stage.set(call,
          if (stands(call, shard)) Asking(stood.union(Set(shard))) else Ready),
        held' = held.setBy(call, before => both(before, share(touches(call), shard))),
        yielding' = yielding.exclude(Set((call, shard))),
        bold' = if (passed(call, shard)) bold.union(Set(call)) else bold,
        inTurn' = inTurn,
      },
    },
    store' = store, paid' = paid, saw' = saw, sawPaid' = sawPaid, locks' = locks,
    wasted' = wasted, lost' = lost,
  }

  /// Its keys stand on every shard: the payment of `call` is sent.
  action pay(call: int): bool = all {
    stage.get(call) == Asking(shardsOf(touches(call))),
    stage' = stage.set(call, Paying),
    sawPaid' = sawPaid.set(call, saw.get(call)),
    store' = store, paid' = paid, saw' = saw, held' = held, yielding' = yielding,
    inTurn' = inTurn, locks' = locks, wasted' = wasted, bold' = bold, lost' = lost,
  }

  /// Whether a key of `call` changed since it paid.
  def changed(call: int): bool = and {
    hasPaid(call) or stage.get(call) == Paying,
    sawPaid.get(call).keys().exists(key => sawPaid.get(call).get(key) != store.get(key)),
  }

  action answered(call: int): bool = all {
    stage.get(call) == Paying,
    stage' = stage.set(call, Ready),
    paid' = paid.setBy(call, n => n + 1),
    wasted' = if (changed(call)) wasted.union(Set(call)) else wasted,
    store' = store, saw' = saw, sawPaid' = sawPaid, held' = held, yielding' = yielding,
    inTurn' = inTurn, locks' = locks, bold' = bold, lost' = lost,
  }

  /// `shard` prepares its part of `call`, or refuses: then no shard keeps any.
  action prepare(call: int, shard: int): bool = all {
    val those = match stage.get(call) { | Preparing(before) => before | _ => Set() }
    val others = if (hasPaid(call)) Set() else inTheWay(call, shard)
    val unlocked = locks.keys().mapBy(key => if (locks.get(key) == call) -1 else locks.get(key))
    all {
      match stage.get(call) { | Preparing(_) => true | _ => false },
      shardsOf(touches(call)).exclude(those).contains(shard),
      if (others == Set() and stands(call, shard)) all {
        stage' = stage.set(call, Preparing(those.union(Set(shard)))),
        val writes = share(touches(call), shard).writes
        locks' = locks.keys().mapBy(key => if (writes.contains(key)) call else locks.get(key)),
        bold' = if (passed(call, shard)) bold.union(Set(call)) else bold,
      } else all {
        stage' = stage.set(call, if (others == Set()) Ready else Waiting(others)),
        locks' = unlocked,
        bold' = bold,
      },
    },
    store' = store, paid' = paid, saw' = saw, sawPaid' = sawPaid, held' = held,
    yielding' = yielding, inTurn' = inTurn, wasted' = wasted, lost' = lost,
  }

  /// All prepared: `call` commits.
  action commit(call: int): bool = all {
    stage.get(call) == Preparing(shardsOf(touches(call))),
    stage' = stage.set(call, Done),
    wasted' = if (changed(call)) wasted.union(Set(call)) else wasted,
    val writes = touches(call).writes
    store' = Keys.mapBy(key => store.get(key) + (if (writes.contains(key)) 1 else 0)),
    locks' = Keys.mapBy(key => if (locks.get(key) == call) -1 else locks.get(key)),
    held' = held.set(call, Nothing),
    saw' = saw, sawPaid' = sawPaid, paid' = paid, yielding' = yielding, inTurn' = inTurn,
    bold' = bold, lost' = lost,
  }

  /// Another leads `shard` from here on.
  action lead(shard: int): bool = all {
    Faults,
    held' = held.keys().mapBy(call => {
      reads: held.get(call).reads.filter(key => Home.get(key) != shard),
      writes: held.get(call).writes.filter(key => Home.get(key) != shard),
    }),
    lost' = true,
    store' = store, stage' = stage, paid' = paid, saw' = saw, sawPaid' = sawPaid,
    yielding' = yielding, inTurn' = inTurn, locks' = locks, wasted' = wasted, bold' = bold,
  }

  action init: bool = all {
    store' = Keys.mapBy(_ => 0),
    stage' = Calls.mapBy(_ => Ready),
    paid' = Calls.mapBy(_ => 0),
    saw' = Calls.mapBy(_ => Map()),
    sawPaid' = Calls.mapBy(_ => Map()),
    held' = Calls.mapBy(_ => Nothing),
    yielding' = Set(),
    inTurn' = Set(),
    locks' = Keys.mapBy(_ => -1),
    wasted' = Set(),
    bold' = Set(),
    lost' = false,
  }

  action step: bool = {
    nondet call = Calls.oneOf()
    nondet shard = Shards.oneOf()
    any {
      start(call), ask(call, shard), pay(call), answered(call), prepare(call, shard),
      commit(call), lead(shard),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Whether `call` writes at last what it had only read as it paid.
  pure def unclaimed(call: int): bool = and {
    last(call) > 0,
    val before = through(call, last(call) - 1)
    through(call, last(call)).writes.intersect(before.reads.exclude(before.writes)) != Set(),
  }

  /// A payment is for nothing only once a hold was lost, a call went on for
  /// one that yielded, or an app paid before it wrote.
  val noneForNothing: bool = or {
    wasted == Set(),
    lost,
    bold != Set(),
    Calls.exists(call => unclaimed(call)),
  }

  /// Of those that wait, one waits for one that does not, or need not wait.
  val noneStuck: bool = {
    val waiting = Calls.filter(call => waits(call))
    or {
      waiting == Set(),
      waiting.exists(call => or {
        wakes(call),
        shardsOf(touches(call)).exists(shard =>
          inTheWay(call, shard).exists(other => not(waits(other)))),
      }),
    }
  }

  /// One that paid nothing holds nothing while it waits.
  val waitsWithNothing: bool = Calls.forall(call =>
    waits(call) and not(hasPaid(call)) implies held.get(call) == Nothing)

  /// Nobody waits while a shard prepared a part of its call.
  val waitsUnprepared: bool = Calls.forall(call =>
    waits(call) implies Keys.forall(key => locks.get(key) != call))

  val safety: bool = and { noneForNothing, noneStuck, waitsWithNothing, waitsUnprepared }

  // Witnesses: a simulation finds a state where each is false.
  val onePaysForNothing: bool = wasted == Set()
  val oneGoesOn: bool = bold == Set()
  val allDone: bool = Calls.exists(call => stage.get(call) != Done)
}

/// Two that book a seat and a room, on a shard each, and one that changes a
/// price that they read.
module trips {
  pure val Trip = [
    { reads: Set("price", "seat", "room"), writes: Set("seat", "room") },
    { reads: Set(), writes: Set("seat", "room") },
  ]
  import spread(
    Keys = Set("seat", "room", "price"),
    Home = Map("seat" -> 0, "room" -> 1, "price" -> 1),
    Calls = Set(1, 2, 3),
    Steps = Map(1 -> Trip, 2 -> Trip, 3 -> [{ reads: Set(), writes: Set("price") }]),
    Faults = false
  ).*

  /// Each gets one of two shards. Both let go, and ask in order then.
  run nobodyKeepsHalfTest =
    init
      .then(start(1)).then(start(2))
      .then(ask(1, 0)).then(ask(2, 1))
      .then(ask(1, 1)).then(ask(2, 0))
      .then(all { assert(held.get(1) == Nothing), assert(stage.get(2) == Asking(Set(1, 0))), pay(2) })
      .then(start(1).fail())

  /// The price changes between the run and the hold: the call runs again.
  run whatChangedIsReadAgainTest =
    init
      .then(start(1)).then(start(3))
      .then(prepare(3, 1))
      .then(ask(1, 0)).then(ask(1, 1))
      .then(all { assert(stage.get(1) == Ready), commit(3) })
      .then(start(1)).then(ask(1, 1)).then(ask(1, 0)).then(pay(1))
      .then(answered(1))
      .then(all { assert(wasted == Set()), assert(safety), start(1) })

  /// One shard alone does not let a payment go.
  run allKeysStandBeforeItPaysTest =
    init.then(start(1)).then(ask(1, 0)).then(pay(1).fail())

  /// So it does when the change is there already.
  run whatChangedBeforeIsReadAgainTest =
    init
      .then(start(1)).then(start(3)).then(prepare(3, 1)).then(commit(3))
      .then(ask(1, 1))
      .then(all { assert(stage.get(1) == Ready), start(1) })

  /// The price does not change while one who read it pays.
  run whatItReadStaysTest =
    init
      .then(start(1)).then(ask(1, 0)).then(ask(1, 1)).then(pay(1))
      .then(start(3)).then(prepare(3, 1))
      .then(all { assert(stage.get(3) == Waiting(Set(1))), answered(1) })
}

/// Two that pay twice, and want two keys on two shards the other way about.
module turned {
  import spread(
    Keys = Set("left", "right"),
    Home = Map("left" -> 0, "right" -> 1),
    Calls = Set(1, 2),
    Steps = Map(
      1 -> [
        { reads: Set("left"), writes: Set("left") },
        { reads: Set("right"), writes: Set("right") },
        { reads: Set(), writes: Set() },
      ],
      2 -> [
        { reads: Set("right"), writes: Set("right") },
        { reads: Set("left"), writes: Set("left") },
        { reads: Set(), writes: Set() },
      ]
    ),
    Faults = false
  ).*

  /// The second yields to the first, which comes before it.
  run theLaterYieldsTest =
    init
      .then(start(1)).then(ask(1, 0)).then(pay(1)).then(answered(1)).then(start(1))
      .then(start(2)).then(ask(2, 1)).then(pay(2)).then(answered(2)).then(start(2))
      .then(ask(1, 1))
      .then(all { assert(stage.get(1) == Waiting(Set(2))), ask(2, 0) })
      .then(all { assert(stage.get(2) == Waiting(Set(1))), start(1) })
      .then(ask(1, 1)).then(ask(1, 0))
      .then(all { assert(safety), pay(1) })
}

/// Two that book a seat and a room, while leaders change.
module shaken {
  pure val Trip = [
    { reads: Set("seat", "room"), writes: Set("seat", "room") },
    { reads: Set(), writes: Set() },
  ]
  import spread(
    Keys = Set("seat", "room"),
    Home = Map("seat" -> 0, "room" -> 1),
    Calls = Set(1, 2),
    Steps = Map(1 -> Trip, 2 -> Trip),
    Faults = true
  ).*
}
