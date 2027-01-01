// -*- mode: Bluespec; -*-

/// What the leader of a shard holds for an app's call that awaits the
/// answer to a request which cannot be taken back, such as a payment.
///
/// A call that sends one stops there. It has written nothing. Once the
/// answer came it runs again from its start, on what the keys hold then. If
/// they changed meanwhile, it may come to something else, and the payment
/// was for nothing. So until the call ends, the leader holds the keys it
/// touched, in its memory:
///
/// - Calls of apps that want to write are tried first. One waits while it
///   would write a key that an awaiting call read or wrote, or read one
///   that such a call wrote.
/// - A call that writes nothing never waits.
/// - A write that passed this check may still be on its way through the
///   log. So the leader takes the keys, lets all that were on their way
///   apply, and tries the call again. Only then is its request sent.
/// - A call that awaits an answer and comes to another request holds more
///   keys. It waits for them like any other, but not for one that waits
///   itself: two would wait for each other. Then it goes on without.
/// - An awaiting call that is done does not wait to write: two that only
///   read a key may hold it together and both write it at last. The
///   payment of one is then for nothing. The app is told to write the key
///   before it pays.
/// - A hold lasts for a time at most, and a new leader knows of none.
///
/// Whether the data is right never rests on this: the last run of a call
/// reads what the keys hold then. What is checked is that no payment is for
/// nothing, but in the cases named.
///
/// The model: each call does a list of steps, each of which touches keys and
/// may end in a payment. What a key holds is how often it was written.
module payments {
  const Keys: Set[str]
  const Calls: Set[str]

  /// What a call touches up to a payment, or up to its end.
  type Step = { reads: Set[str], writes: Set[str] }
  /// The steps of each call. Each but the last ends in a payment.
  const Steps: str -> List[Step]
  /// Whether leaders change and holds run out.
  const Faults: bool

  /// - `Ready`: it is to run, and holds what it held.
  /// - `Settling`: it was tried and wants to pay, once these applied.
  /// - `Waiting`: this one holds a key that it touches.
  /// - `Paying`: it awaits the answer to its payment.
  /// - `Flying`: its last run is on its way through the log.
  type Stage =
    | Ready
    | Settling(Set[str])
    | Waiting(str)
    | Paying
    | Flying
    | Done

  var store: str -> int
  var stage: str -> Stage
  /// How many of its payments were answered.
  var paid: str -> int
  /// What each call saw in the keys it read as it paid.
  var saw: str -> (str -> int)
  /// The keys held for each call that awaits an answer, or did.
  var held: str -> Step
  /// The calls one of whose payments was for nothing.
  var wasted: Set[str]
  /// The calls that went on though another held a key of theirs.
  var bold: Set[str]
  /// Whether a hold was lost.
  var lost: bool

  // ------------------------------------------------------------------
  // Rules
  // ------------------------------------------------------------------

  /// The places of the steps of a call: the model checker takes only ranges
  /// of which it knows both ends.
  pure val Places: Set[int] = 0.to(2)

  pure val Nothing: Step = { reads: Set(), writes: Set() }

  /// What `call` touches from its start through its step `n`: it runs from
  /// its start each time.
  pure def through(call: str, n: int): Step = {
    pure val upTo = Places.filter(i => i <= n and i < Steps.get(call).length())
    {
      reads: upTo.map(i => Steps.get(call)[i].reads).flatten(),
      writes: upTo.map(i => Steps.get(call)[i].writes).flatten(),
    }
  }

  pure def last(call: str): int = Steps.get(call).length() - 1

  /// Whether a call that touches `wants` waits for one that holds `has`.
  pure def holdsBack(has: Step, wants: Step): bool = or {
    wants.writes.intersect(has.reads.union(has.writes)) != Set(),
    wants.reads.intersect(has.writes) != Set(),
  }

  def touches(call: str): Step = through(call, paid.get(call))
  def pays(call: str): bool = paid.get(call) < last(call)
  def holds(call: str): bool = held.get(call) != Nothing
  def waits(call: str): bool = match stage.get(call) {
    | Waiting(_) => true
    | _ => false
  }

  /// The calls whose holds are in the way of `call`.
  def before(call: str): Set[str] =
    Calls.exclude(Set(call)).filter(other => holdsBack(held.get(other), touches(call)))

  /// Whether `call` goes on though `other` holds what it touches.
  def passes(call: str, other: str): bool = holds(call) and waits(other)

  /// Whether the one `call` waits for is in its way no more.
  def wakes(call: str): bool = match stage.get(call) {
    | Waiting(other) => not(holdsBack(held.get(other), touches(call))) or passes(call, other)
    | _ => false
  }

  val flying: Set[str] = Calls.filter(call => stage.get(call) == Flying)

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action keep: bool = all {
    store' = store, saw' = saw, wasted' = wasted, lost' = lost,
  }

  /// The leader tries a call.
  action try(call: str): bool = all {
    stage.get(call) == Ready,
    keep,
    paid' = paid,
    val wants = touches(call)
    val inTheWay = before(call).filter(other => not(passes(call, other)))
    val atLast = not(pays(call)) and (holds(call) or wants.writes == Set())
    if (inTheWay != Set() and not(atLast)) {
      nondet other = inTheWay.oneOf()
      all { stage' = stage.set(call, Waiting(other)), held' = held, bold' = bold }
    } else all {
      bold' = if (before(call) != Set() and wants.writes != Set()) bold.union(Set(call)) else bold,
      if (pays(call)) all {
        held' = held.set(call, wants),
        stage' = stage.set(call, Settling(flying)),
      } else all {
        held' = held,
        stage' = stage.set(call, Flying),
      },
    },
  }

  /// The call that `call` waits for holds its key no more.
  action wake(call: str): bool = all {
    wakes(call),
    stage' = stage.set(call, Ready),
    keep, paid' = paid, held' = held, bold' = bold,
  }

  /// All that were on their way applied: the call is tried again, and its
  /// payment sent.
  action pay(call: str): bool = all {
    match stage.get(call) {
      | Settling(others) => others.intersect(flying) == Set()
      | _ => false
    },
    stage' = stage.set(call, Paying),
    saw' = saw.set(call, touches(call).reads.mapBy(key => store.get(key))),
    store' = store, wasted' = wasted, lost' = lost,
    paid' = paid, held' = held, bold' = bold,
  }

  /// Whether a key of `call` changed since it paid.
  def changed(call: str): bool =
    saw.get(call).keys().exists(key => saw.get(call).get(key) != store.get(key))

  action answered(call: str): bool = all {
    stage.get(call) == Paying,
    stage' = stage.set(call, Ready),
    paid' = paid.setBy(call, n => n + 1),
    wasted' = if (changed(call)) wasted.union(Set(call)) else wasted,
    store' = store, saw' = saw, lost' = lost, held' = held, bold' = bold,
  }

  /// The last run of a call applies.
  action apply(call: str): bool = all {
    stage.get(call) == Flying,
    stage' = stage.set(call, Done),
    wasted' = if (changed(call)) wasted.union(Set(call)) else wasted,
    val writes = touches(call).writes
    store' = Keys.mapBy(key => store.get(key) + (if (writes.contains(key)) 1 else 0)),
    held' = held.set(call, Nothing),
    saw' = saw, lost' = lost, paid' = paid, bold' = bold,
  }

  /// A hold runs out.
  action expire(call: str): bool = all {
    Faults,
    holds(call),
    held' = held.set(call, Nothing),
    lost' = true,
    store' = store, saw' = saw, wasted' = wasted,
    stage' = stage, paid' = paid, bold' = bold,
  }

  /// Another leads from here on. What was on its way applies or is tried
  /// again; the model has it tried again.
  action lead: bool = all {
    Faults,
    held' = Calls.mapBy(_ => Nothing),
    lost' = true,
    stage' = Calls.mapBy(call => match stage.get(call) {
      | Paying => Paying
      | Done => Done
      | _ => Ready
    }),
    store' = store, saw' = saw, wasted' = wasted, paid' = paid, bold' = bold,
  }

  action init: bool = all {
    store' = Keys.mapBy(_ => 0),
    stage' = Calls.mapBy(_ => Ready),
    paid' = Calls.mapBy(_ => 0),
    saw' = Calls.mapBy(_ => Map()),
    held' = Calls.mapBy(_ => Nothing),
    wasted' = Set(),
    bold' = Set(),
    lost' = false,
  }

  action step: bool = any {
    nondet call = Calls.oneOf()
    any { try(call), wake(call), pay(call), answered(call), apply(call), expire(call) },
    lead,
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Whether `call` writes at last what it had only read as it paid.
  pure def unclaimed(call: str): bool = and {
    last(call) > 0,
    val before = through(call, last(call) - 1)
    through(call, last(call)).writes.intersect(before.reads.exclude(before.writes)) != Set(),
  }

  /// A payment is for nothing only once a hold was lost, a call went on for
  /// one that waited, or an app paid before it wrote.
  val noneForNothing: bool = or {
    wasted == Set(),
    lost,
    bold != Set(),
    Calls.exists(call => unclaimed(call)),
  }

  /// No two wait for each other, by way of others or not: some call waits
  /// for one that does not, or need not wait any longer.
  val noneStuck: bool = {
    val waiting = Calls.filter(call => waits(call))
    or {
      waiting == Set(),
      waiting.exists(call => match stage.get(call) {
        | Waiting(other) => not(waits(other)) or wakes(call)
        | _ => false
      }),
    }
  }

  val safety: bool = noneForNothing and noneStuck

  // Witnesses: a simulation finds a state where each is false.
  val onePaysForNothing: bool = wasted == Set()
  val oneGoesOn: bool = bold == Set()
  val allDone: bool = Calls.exists(call => stage.get(call) != Done)
}

/// Two that buy the same seat, a third that changes the price, one that reads.
module claims {
  pure val Claim = [
    { reads: Set("price", "seat"), writes: Set("seat") },
    { reads: Set(), writes: Set("seat") },
  ]
  import payments(
    Keys = Set("seat", "price"),
    Calls = Set("ann", "bob", "shop", "page"),
    Steps = Map(
      "ann" -> Claim,
      "bob" -> Claim,
      "shop" -> [{ reads: Set(), writes: Set("price") }],
      "page" -> [{ reads: Set("seat"), writes: Set() }]
    ),
    Faults = false
  ).*

  /// One buys the seat; the other waits, and sees it taken.
  run oneWaitsForTheOtherTest =
    init
      .then(try("ann"))
      .then(pay("ann"))
      .then(try("bob"))
      .then(all { assert(stage.get("bob") == Waiting("ann")), answered("ann") })
      .then(try("ann"))
      .then(apply("ann"))
      .then(wake("bob"))
      .then(all { assert(safety), assert(wasted == Set()), try("bob") })

  /// One that reads alone does not wait.
  run aPageIsShownMeanwhileTest =
    init
      .then(try("ann"))
      .then(pay("ann"))
      .then(try("page"))
      .then(all { assert(stage.get("page") == Flying), apply("page") })

  /// What was on its way applies before the payment is sent.
  run whatIsOnItsWayAppliesFirstTest =
    init
      .then(try("shop"))
      .then(try("ann"))
      .then(all { assert(stage.get("ann") == Settling(Set("shop"))), pay("ann").fail() })

  run thenItPaysTest =
    init
      .then(try("shop"))
      .then(try("ann"))
      .then(apply("shop"))
      .then(pay("ann"))
      .then(answered("ann"))
      .then(all { assert(wasted == Set()), assert(safety), try("ann") })

  /// The price does not change while one who read it pays.
  run whatItReadStaysTest =
    init
      .then(try("ann"))
      .then(pay("ann"))
      .then(try("shop"))
      .then(all { assert(stage.get("shop") == Waiting("ann")), answered("ann") })
}

/// Two that each pay twice, and want the same two keys the other way about.
module crossed {
  import payments(
    Keys = Set("left", "right"),
    Calls = Set("ann", "bob"),
    Steps = Map(
      "ann" -> [
        { reads: Set("left"), writes: Set("left") },
        { reads: Set("right"), writes: Set("right") },
        { reads: Set(), writes: Set() },
      ],
      "bob" -> [
        { reads: Set("right"), writes: Set("right") },
        { reads: Set("left"), writes: Set("left") },
        { reads: Set(), writes: Set() },
      ]
    ),
    Faults = false
  ).*

  /// The second does not wait for the first, which waits for it.
  run twoDoNotWaitForEachOtherTest =
    init
      .then(try("ann"))
      .then(try("bob"))
      .then(pay("ann"))
      .then(pay("bob"))
      .then(answered("ann"))
      .then(answered("bob"))
      .then(try("ann"))
      .then(all { assert(stage.get("ann") == Waiting("bob")), try("bob") })
      .then(all { assert(stage.get("bob") == Settling(Set())), assert(safety), pay("bob") })
}

/// Two that buy the same seat, while leaders change and holds run out.
module troubled {
  pure val Claim = [
    { reads: Set("seat"), writes: Set("seat") },
    { reads: Set(), writes: Set("seat") },
  ]
  import payments(
    Keys = Set("seat"),
    Calls = Set("ann", "bob"),
    Steps = Map("ann" -> Claim, "bob" -> Claim),
    Faults = true
  ).*

  /// A new leader knows of no hold, so both pay.
  run aNewLeaderKnowsOfNoHoldTest =
    init
      .then(try("ann"))
      .then(pay("ann"))
      .then(lead)
      .then(try("bob"))
      .then(pay("bob"))
      .then(answered("bob"))
      .then(try("bob"))
      .then(apply("bob"))
      .then(answered("ann"))
      .then(all { assert(wasted == Set("ann")), assert(safety), try("ann") })
}

/// Two that pay before they write the seat, whose payments may be for nothing.
module unclaimed {
  pure val Late = [
    { reads: Set("seat"), writes: Set() },
    { reads: Set(), writes: Set("seat") },
  ]
  import payments(
    Keys = Set("seat"),
    Calls = Set("ann", "bob"),
    Steps = Map("ann" -> Late, "bob" -> Late),
    Faults = false
  ).*

  run bothPayTest =
    init
      .then(try("ann"))
      .then(try("bob"))
      .then(pay("ann"))
      .then(pay("bob"))
      .then(answered("ann"))
      .then(answered("bob"))
      .then(try("ann"))
      .then(try("bob"))
      .then(apply("ann"))
      .then(apply("bob"))
      .then(all { assert(wasted == Set("bob")), assert(safety), lead.fail() })
}
