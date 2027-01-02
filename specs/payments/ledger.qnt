// -*- mode: Bluespec; -*-

/// What a Byzantine fault tolerant shard keeps of an app's call that awaits
/// the answer to a request which cannot be taken back, such as a payment.
///
/// `payments.qnt` has the leader of a crash fault tolerant shard hold the keys
/// of such a call in its memory. Here no member may be trusted to lead, so the
/// ledger keeps them: every member holds the same keys at the same height, and
/// no hold is ever lost.
///
/// - A height applies one call after another. One that comes to a payment
///   has written nothing. The ledger keeps the call, the answers it has, and
///   what it touched.
/// - One more member than may be faulty sends the payment, as any request of
///   an app. Once so many were answered alike, or can no longer be, the next
///   height runs the call again from its start, with that.
/// - A call that would write a key that an awaiting call read or wrote, or
///   read one that it wrote as it writes, is kept too, and runs again once
///   nothing is in its way, in the order that they came.
/// - One that awaited an answer before, and comes to another payment, waits
///   like any other, but not for one that waits itself: two would wait for
///   each other.
/// - One that has all its answers does not wait to write.
/// - A call that only reads never waits.
///
/// As one applies after another, no write is ever on its way past a check,
/// as it may be past a leader's.
///
/// What a key holds is how often it was written.
module ledger {
  const Keys: Set[str]
  const Calls: Set[str]

  /// What a call touches up to a payment, or up to its end.
  type Step = { reads: Set[str], writes: Set[str] }
  /// The steps of each call. Each but the last ends in a payment.
  const Steps: str -> List[Step]
  /// The members, and how many of them may be faulty.
  const Members: Set[int]
  const Faulty: Set[int]

  /// What a member says that a payment was answered: `Real` is what it was.
  type Answer = Real | Lie

  /// - `New`: no height held it yet.
  /// - `Waiting`: the ledger keeps it, as one was in its way.
  /// - `Paying`: it awaits the answer to its payment.
  type Stage = New | Waiting | Paying | Done

  var store: str -> int
  var stage: str -> Stage
  /// How many of its payments were answered.
  var paid: str -> int
  /// What each call saw in the keys it read as it paid.
  var saw: str -> (str -> int)
  /// The keys held for each call that awaits an answer, or did.
  var held: str -> Step
  /// The calls that wait, the first that came first.
  var queue: List[str]
  /// What each member said to the payment that a call awaits now.
  var said: str -> (int -> Answer)
  /// The calls one of whose payments was for nothing.
  var wasted: Set[str]
  /// The calls that went on though another held a key of theirs.
  var bold: Set[str]
  /// The calls that were handed a lie.
  var fooled: Set[str]

  // ------------------------------------------------------------------
  // Rules
  // ------------------------------------------------------------------

  pure val Places: Set[int] = 0.to(2)
  pure val Nothing: Step = { reads: Set(), writes: Set() }
  pure val faults: int = Faulty.size()

  /// What `call` touches from its start through its step `n`.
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
  def waits(call: str): bool = stage.get(call) == Waiting

  /// The calls whose holds are in the way of `call`.
  def before(call: str): Set[str] =
    Calls.exclude(Set(call)).filter(other => holdsBack(held.get(other), touches(call)))

  /// Whether `call` goes on though `other` holds what it touches.
  def passes(call: str, other: str): bool = holds(call) and waits(other)

  /// Whether `call` runs now. One that touches what it writes at last does not
  /// wait if it paid, nor one that only reads.
  def goes(call: str): bool = or {
    before(call).forall(other => passes(call, other)),
    not(pays(call)) and (holds(call) or touches(call).writes == Set()),
  }

  /// Those that wait and may run now, the first that came first.
  val runnable: List[str] = queue.select(call => goes(call))

  /// What `call` is handed once these members said so much, if anything: what
  /// more than may be faulty say alike.
  def verdict(call: str): Set[Answer] =
    Set(Real, Lie).filter(answer =>
      said.get(call).keys().filter(one => said.get(call).get(one) == answer).size() > faults)

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  /// Whether a key of `call` changed since it paid.
  def changed(call: str): bool =
    saw.get(call).keys().exists(key => saw.get(call).get(key) != store.get(key))

  /// A height runs `call`.
  action run_(call: str): bool = {
    val wants = touches(call)
    val others = queue.select(other => other != call)
    if (not(goes(call))) all {
      stage' = stage.set(call, Waiting),
      queue' = if (waits(call)) queue else queue.append(call),
      store' = store, paid' = paid, saw' = saw, held' = held,
      said' = said, wasted' = wasted, bold' = bold, fooled' = fooled,
    } else all {
      queue' = others,
      bold' = if (before(call) != Set() and wants.writes != Set()) bold.union(Set(call)) else bold,
      wasted' = if (changed(call)) wasted.union(Set(call)) else wasted,
      paid' = paid, fooled' = fooled,
      if (pays(call)) all {
        stage' = stage.set(call, Paying),
        held' = held.set(call, wants),
        saw' = saw.set(call, wants.reads.mapBy(key => store.get(key))),
        said' = said.set(call, Map()),
        store' = store,
      } else all {
        stage' = stage.set(call, Done),
        held' = held.set(call, Nothing),
        saw' = saw, said' = said,
        store' = Keys.mapBy(key => store.get(key) + (if (wants.writes.contains(key)) 1 else 0)),
      },
    }
  }

  /// No call goes before one that waits and may run.
  action comes(call: str): bool = all {
    stage.get(call) == New,
    runnable.length() == 0,
    run_(call),
  }

  action wake: bool = all {
    runnable.length() > 0,
    run_(runnable[0]),
  }

  /// A member says what the payment of `call` was answered.
  action say(call: str, member: int, answer: Answer): bool = all {
    stage.get(call) == Paying,
    verdict(call) == Set(),
    not(said.get(call).keys().contains(member)),
    Faulty.contains(member) or answer == Real,
    said' = said.set(call, said.get(call).put(member, answer)),
    store' = store, stage' = stage, paid' = paid, saw' = saw, held' = held,
    queue' = queue, wasted' = wasted, bold' = bold, fooled' = fooled,
  }

  /// The ledger has the answer of enough, and keeps the call to run next.
  action answered(call: str): bool = all {
    stage.get(call) == Paying,
    verdict(call) != Set(),
    fooled' = if (verdict(call).contains(Lie)) fooled.union(Set(call)) else fooled,
    paid' = paid.setBy(call, n => n + 1),
    stage' = stage.set(call, Waiting),
    queue' = queue.append(call),
    wasted' = if (changed(call)) wasted.union(Set(call)) else wasted,
    store' = store, saw' = saw, held' = held, said' = said, bold' = bold,
  }

  action init: bool = all {
    store' = Keys.mapBy(_ => 0),
    stage' = Calls.mapBy(_ => New),
    paid' = Calls.mapBy(_ => 0),
    saw' = Calls.mapBy(_ => Map()),
    held' = Calls.mapBy(_ => Nothing),
    queue' = [],
    said' = Calls.mapBy(_ => Map()),
    wasted' = Set(),
    bold' = Set(),
    fooled' = Set(),
  }

  action step: bool = any {
    wake,
    nondet call = Calls.oneOf()
    any {
      comes(call),
      answered(call),
      nondet member = Members.oneOf()
      nondet answer = Set(Real, Lie).oneOf()
      say(call, member, answer),
    },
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

  /// A payment is for nothing only once a call went on for one that waited,
  /// or an app paid before it wrote.
  val noneForNothing: bool = or {
    wasted == Set(),
    bold != Set(),
    Calls.exists(call => unclaimed(call)),
  }

  /// While calls wait, one of them may run, or one that does not wait awaits an
  /// answer.
  val noneStuck: bool = or {
    queue.length() == 0,
    runnable.length() > 0,
    Calls.exists(call => stage.get(call) == Paying),
  }

  /// Those that wait are those in the queue, each once.
  val queued: bool = and {
    queue.length() == Calls.filter(call => waits(call)).size(),
    queue.indices().forall(i => waits(queue[i])),
  }

  val safety: bool = and { noneForNothing, noneStuck, queued, fooled == Set() }

  // Witnesses: a simulation finds a state where each is false.
  val onePaysForNothing: bool = wasted == Set()
  val oneGoesOn: bool = bold == Set()
  val oneLies: bool = Calls.forall(call =>
    said.get(call).keys().forall(member => said.get(call).get(member) == Real))
  val allDone: bool = Calls.exists(call => stage.get(call) != Done)
}

/// Two that buy the same seat, a third that changes the price, one that reads.
module kept {
  pure val Claim = [
    { reads: Set("price", "seat"), writes: Set("seat") },
    { reads: Set(), writes: Set("seat") },
  ]
  import ledger(
    Keys = Set("seat", "price"),
    Calls = Set("ann", "bob", "shop", "page"),
    Steps = Map(
      "ann" -> Claim,
      "bob" -> Claim,
      "shop" -> [{ reads: Set(), writes: Set("price") }],
      "page" -> [{ reads: Set("seat"), writes: Set() }]
    ),
    Members = 1.to(4),
    Faulty = Set(4)
  ).*

  /// One buys the seat; the other waits, and runs as the first is done.
  run oneWaitsForTheOtherTest =
    init
      .then(comes("ann"))
      .then(comes("bob"))
      .then(all { assert(waits("bob")), say("ann", 1, Real) })
      .then(all { assert(verdict("ann") == Set()), assert(runnable == []), say("ann", 2, Real) })
      .then(answered("ann"))
      .then(wake)
      .then(all { assert(stage.get("ann") == Done), wake })
      .then(all { assert(stage.get("bob") == Paying), assert(wasted == Set()), assert(safety), comes("page") })

  run aPageIsShownMeanwhileTest =
    init
      .then(comes("ann"))
      .then(comes("page"))
      .then(all { assert(stage.get("page") == Done), comes("shop") })
      .then(all { assert(waits("shop")), assert(safety), say("ann", 1, Real) })

  /// A lie of one is not enough.
  run oneLiesTest =
    init
      .then(comes("ann"))
      .then(say("ann", 4, Lie))
      .then(say("ann", 1, Real))
      .then(all { assert(verdict("ann") == Set()), say("ann", 2, Real) })
      .then(answered("ann"))
      .then(all { assert(fooled == Set()), wake })

  /// An honest member says what it was answered.
  run theHonestDoNotLieTest = init.then(comes("ann")).then(say("ann", 1, Lie)).fail()
}

/// Two that each pay twice, and want the same two keys the other way about.
module opposed {
  import ledger(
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
    Members = 1.to(2),
    Faulty = Set()
  ).*

  /// The second does not wait for the first, which waits for it.
  run twoDoNotWaitForEachOtherTest =
    init
      .then(comes("ann"))
      .then(comes("bob"))
      .then(say("ann", 1, Real))
      .then(say("bob", 1, Real))
      .then(answered("ann"))
      .then(all { assert(runnable == []), answered("bob") })
      .then(all { assert(runnable.length() > 0), assert(noneStuck), wake })
      .then(all { assert(Calls.exists(call => stage.get(call) == Paying)), assert(bold != Set()), assert(safety), step })
}

/// Two that pay before they write the seat, whose payments may be for nothing.
module heedless {
  pure val Late = [
    { reads: Set("seat"), writes: Set() },
    { reads: Set(), writes: Set("seat") },
  ]
  import ledger(
    Keys = Set("seat"),
    Calls = Set("ann", "bob"),
    Steps = Map("ann" -> Late, "bob" -> Late),
    Members = 1.to(2),
    Faulty = Set()
  ).*

  run bothPayTest =
    init
      .then(comes("ann"))
      .then(comes("bob"))
      .then(say("ann", 1, Real))
      .then(say("bob", 1, Real))
      .then(answered("ann"))
      .then(wake)
      .then(answered("bob"))
      .then(all { assert(wasted == Set("bob")), assert(safety), wake })
}
