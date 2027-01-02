// -*- mode: Bluespec; -*-

/// What Byzantine fault tolerant shards keep of an app's call that awaits the
/// answer to a payment, when its keys lie on several of them.
///
/// `ledger.qnt` has the ledger of one shard keep the call, and the keys that it
/// touched. Here no one shard holds them all, and whoever makes the call across
/// the shards is trusted by none (`specs/ahead/ahead.qnt`): it may tell each
/// anything about the keys of the others.
///
/// - A call that comes to a payment is prepared on every shard that it touched, as
///   one that is to commit is: each checks its own keys, runs the call on what it
///   is told of the others, and holds the keys of its part. The shard of the
///   call's first key, its home, always has a part, and decides.
/// - Once the home is shown that every part is prepared for the same claim, it
///   has the payment sent. So none is ever sent for keys that no shard held so.
/// - The home then refuses to let go until it has the answer, and a while longer.
/// - With the answer the call runs again from its start, for a later claim
///   of the same transaction. The home prepares that first, and only with the
///   answer that it has. The others are shown that it did, and put the later
///   part in place of the one before, which lets go of nothing in between.
/// - The home commits only the claim that it holds now, and another shard only the
///   one that the home is shown to have committed.
/// - A call that got its answer may want a key that another holds, which waits for
///   one of its own. So the home may let go a while after the answer came. It keeps
///   the answer: the call runs again in another transaction, and pays again only if
///   what it read meanwhile changed what it asks for.
///
/// How a home comes to an answer is as in `ledger.qnt`, and one step here.
///
/// What a key holds is how often it was written.
module apart {
  const Keys: Set[str]
  const Calls: Set[str]
  /// The shard that each key lies on, and that of each call's first key.
  const Where: str -> str
  const Home: str -> str

  type Step = { reads: Set[str], writes: Set[str] }
  /// What each call touches up to its payment, and up to its end.
  const First: str -> Step
  const Whole: str -> Step

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// What someone says that a run of a call read: whether it had its answer, and
  /// what the keys held. Of two claims of one transaction, the later `turn` counts.
  type Claim = { turn: int, answered: bool, saw: str -> int }

  type Stage = Clear | Prepared | Committed | Aborted

  /// Where a transaction stands on a shard (`Standing`).
  type Standing = { stage: Stage, claim: Claim }

  /// The transactions of a call are numbered.
  type Txn = (str, int)

  /// A standing that the shard's committee vouched for.
  type Shown = { txn: Txn, shard: str, standing: Standing }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  var store: str -> int
  var standings: (Txn, str) -> Standing
  /// Every standing that a shard ever had: what a proof can show.
  var shown: Set[Shown]
  /// What each call paid for last: what it read up to its payment.
  var asked: str -> (str -> int)
  /// The calls whose payment is not answered yet.
  var asking: Set[str]
  /// The calls whose home may let go of them, as their answer came a while ago.
  var late: Set[str]
  /// Ghosts: how often each call paid, the calls whose payment was for keys that
  /// no shard held so, and those that committed on such.
  var payments: str -> int
  var forged: Set[str]
  /// Ghosts: the calls that were ever late, and how often each call committed.
  var wasLate: Set[str]
  var commits: str -> int

  // ------------------------------------------------------------------
  // Rules
  // ------------------------------------------------------------------

  pure val Shards: Set[str] = Keys.map(key => Where.get(key)).union(Calls.map(call => Home.get(call)))
  pure val Tries: Set[int] = Set(0, 1)
  pure val Txns: Set[Txn] = tuples(Calls, Tries)
  pure val LastTurn: int = 2
  pure val Unknown: Standing = {
    stage: Clear, claim: { turn: -1, answered: false, saw: Map() }
  }

  pure def homeOf(txn: Txn): str = Home.get(txn._1)
  pure def all_(step: Step): Set[str] = step.reads.union(step.writes)

  /// What a run on `claim` touches, and the shards that its parts are on.
  pure def touches(txn: Txn, claim: Claim): Step =
    if (claim.answered) Whole.get(txn._1) else First.get(txn._1)
  pure def partsOf(txn: Txn, claim: Claim): Set[str] =
    all_(touches(txn, claim)).map(key => Where.get(key)).union(Set(homeOf(txn)))

  /// What decides which payment the call asks for: all that it read before.
  pure def question(call: str, claim: Claim): str -> int =
    all_(First.get(call)).mapBy(key => claim.saw.get(key))

  pure def clash(has: Step, wants: Step): bool = or {
    wants.writes.intersect(all_(has)) != Set(),
    wants.reads.intersect(has.writes) != Set(),
  }

  /// The part of `step` on `shard`.
  pure def within(step: Step, shard: str): Step = {
    reads: step.reads.filter(key => Where.get(key) == shard),
    writes: step.writes.filter(key => Where.get(key) == shard),
  }

  def standing(txn: Txn, shard: str): Standing = standings.get((txn, shard))
  def isPrepared(txn: Txn, shard: str): bool = standing(txn, shard).stage == Prepared

  /// Whether another transaction holds on `shard` what `txn` wants for `claim`.
  def isHeld(txn: Txn, shard: str, claim: Claim): bool =
    Txns.exclude(Set(txn)).exists(other => and {
      isPrepared(other, shard),
      clash(within(touches(other, standing(other, shard).claim), shard), within(touches(txn, claim), shard)),
    })

  /// Whether `shard` is shown that `other` prepared `txn` for `claim`.
  def isShown(txn: Txn, other: str, claim: Claim): bool =
    shown.contains({ txn: txn, shard: other, standing: { stage: Prepared, claim: claim } })

  /// Whether the home has the answer to what the call asks for on `claim`.
  def isAnswered(call: str, claim: Claim): bool = and {
    asked.get(call) == question(call, claim),
    not(asking.contains(call)),
  }

  /// Whether the home of `txn` may run it on `claim` (`Handlers::owes`): with the
  /// answer if it has that, and without if it has not. It runs one transaction of
  /// a call at a time, and none once one committed.
  def isOwed(txn: Txn, claim: Claim): bool = and {
    not(asking.contains(txn._1)),
    claim.answered == isAnswered(txn._1, claim),
    commits.get(txn._1) == 0,
    Tries.forall(i => i == txn._2 or not(isPrepared((txn._1, i), homeOf(txn)))),
  }

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action stands(txn: Txn, shard: str, now: Standing): bool = all {
    standings' = standings.set((txn, shard), now),
    shown' = shown.union(Set({ txn: txn, shard: shard, standing: now })),
  }

  action keepRest: bool = all {
    asked' = asked, asking' = asking, late' = late, payments' = payments,
    forged' = forged, wasLate' = wasLate, commits' = commits,
  }

  /// `shard` is sent `claim` for `txn`, and prepares its part, in place of one for
  /// an earlier claim if it holds that.
  action prepare(txn: Txn, shard: str, claim: Claim): bool = {
    val before = standing(txn, shard)
    val own = all_(touches(txn, claim)).filter(key => Where.get(key) == shard)
    all {
      partsOf(txn, claim).contains(shard),
      before.stage == Clear or before.stage == Prepared,
      claim.turn > before.claim.turn,
      own.forall(key => claim.saw.get(key) == store.get(key)),
      not(isHeld(txn, shard, claim)),
      if (shard == homeOf(txn)) isOwed(txn, claim) else isShown(txn, homeOf(txn), claim),
      stands(txn, shard, { stage: Prepared, claim: claim }),
      store' = store,
      keepRest,
    }
  }

  /// Whether the home is shown that all other parts are prepared for the claim
  /// that it holds.
  def isWhole(txn: Txn): bool = {
    val claim = standing(txn, homeOf(txn)).claim
    isPrepared(txn, homeOf(txn)) and
      partsOf(txn, claim).exclude(Set(homeOf(txn))).forall(other => isShown(txn, other, claim))
  }

  /// The home has the payment sent.
  action ask(txn: Txn): bool = {
    val call = txn._1
    val claim = standing(txn, homeOf(txn)).claim
    all {
      isWhole(txn),
      not(claim.answered),
      not(asking.contains(call)),
      not(isAnswered(call, claim)),
      asked' = asked.set(call, question(call, claim)),
      asking' = asking.union(Set(call)),
      late' = late.exclude(Set(call)),
      payments' = payments.setBy(call, n => n + 1),
      forged' = if (question(call, claim).keys().exists(key => claim.saw.get(key) != store.get(key)))
        forged.union(Set(call)) else forged,
      wasLate' = wasLate, commits' = commits,
      store' = store, standings' = standings, shown' = shown,
    }
  }

  action answer(call: str): bool = all {
    asking.contains(call),
    asking' = asking.exclude(Set(call)),
    asked' = asked, late' = late, payments' = payments, forged' = forged,
    wasLate' = wasLate, commits' = commits,
    store' = store, standings' = standings, shown' = shown,
  }

  /// A while passes since the answer came.
  action lapse(call: str): bool = all {
    payments.get(call) > 0,
    not(asking.contains(call)),
    late' = late.union(Set(call)),
    wasLate' = wasLate.union(Set(call)),
    asked' = asked, asking' = asking, payments' = payments, forged' = forged, commits' = commits,
    store' = store, standings' = standings, shown' = shown,
  }

  pure def written(was: str -> int, txn: Txn, shard: str, claim: Claim): str -> int = {
    val writes = within(touches(txn, claim), shard).writes
    Keys.mapBy(key => was.get(key) + (if (writes.contains(key)) 1 else 0))
  }

  /// The home commits what it holds.
  action commit(txn: Txn): bool = {
    val call = txn._1
    val claim = standing(txn, homeOf(txn)).claim
    val read = all_(touches(txn, claim))
    all {
      isWhole(txn),
      claim.answered,
      stands(txn, homeOf(txn), { stage: Committed, claim: claim }),
      store' = written(store, txn, homeOf(txn), claim),
      commits' = commits.setBy(call, n => n + 1),
      forged' = if (read.exists(key => claim.saw.get(key) != store.get(key)))
        forged.union(Set(call)) else forged,
      asked' = asked, asking' = asking, late' = late, payments' = payments, wasLate' = wasLate,
    }
  }

  /// The home lets go of `txn`, as anyone tells it to.
  action abort(txn: Txn): bool = all {
    isPrepared(txn, homeOf(txn)),
    payments.get(txn._1) == 0 or late.contains(txn._1),
    stands(txn, homeOf(txn), { stage: Aborted, claim: standing(txn, homeOf(txn)).claim }),
    store' = store,
    keepRest,
  }

  /// Another shard is shown what the home decided, and does the same.
  action follow(txn: Txn, shard: str): bool = {
    val claim = standing(txn, shard).claim
    val told = shown.filter(one => and {
      one.txn == txn, one.shard == homeOf(txn),
      one.standing.stage == Committed or one.standing.stage == Aborted,
    })
    val does = told.exists(one => one.standing == { stage: Committed, claim: claim })
    all {
      shard != homeOf(txn),
      isPrepared(txn, shard),
      told != Set(),
      stands(txn, shard, { stage: if (does) Committed else Aborted, claim: claim }),
      store' = if (does) written(store, txn, shard, claim) else store,
      keepRest,
    }
  }

  action init: bool = all {
    store' = Keys.mapBy(_ => 0),
    standings' = tuples(Txns, Shards).mapBy(_ => Unknown),
    shown' = Set(),
    asked' = Calls.mapBy(_ => Map()),
    asking' = Set(),
    late' = Set(),
    payments' = Calls.mapBy(_ => 0),
    forged' = Set(),
    wasLate' = Set(),
    commits' = Calls.mapBy(_ => 0),
  }

  /// What a run at this moment reads, for the turn after the one the home holds.
  def honest(txn: Txn): Claim = {
    val turn = standing(txn, homeOf(txn)).claim.turn + 1
    val plain = { turn: turn, answered: false, saw: store }
    { ...plain, answered: isAnswered(txn._1, plain) }
  }

  /// The same, but for what `key` holds, or for whether there is an answer.
  def lie(txn: Txn, key: str, isOfKey: bool): Claim = {
    val truth = honest(txn)
    if (isOfKey) { ...truth, saw: truth.saw.setBy(key, n => n + 1) }
    else { ...truth, answered: not(truth.answered) }
  }

  /// Someone goes on with `txn` as they ought to.
  action goesOn(txn: Txn): bool = {
    val held = standing(txn, homeOf(txn)).claim
    any {
      all { honest(txn).turn <= LastTurn, prepare(txn, homeOf(txn), honest(txn)) },
      nondet shard = Shards.oneOf()
      prepare(txn, shard, held),
      ask(txn),
      commit(txn),
      nondet shard = Shards.oneOf()
      follow(txn, shard),
    }
  }

  action step: bool = {
    nondet txn = Txns.oneOf()
    nondet key = Keys.oneOf()
    any {
      goesOn(txn),
      goesOn(txn),
      answer(txn._1),
      lapse(txn._1),
      abort(txn),
      // Whoever makes the call lies, about a key or the answer.
      nondet shard = Set(homeOf(txn), Where.get(key)).oneOf()
      nondet isOfKey = Set(true, false).oneOf()
      prepare(txn, shard, lie(txn, key, isOfKey)),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// No payment is sent, and no call commits, for what no shard held.
  val genuine: bool = forged == Set()

  val once: bool = Calls.forall(call => commits.get(call) <= 1)

  /// From the payment on until its home lets go, what the call read stays so.
  val held: bool = Calls.forall(call => or {
    payments.get(call) == 0,
    late.contains(call),
    commits.get(call) > 0,
    asked.get(call).keys().forall(key => asked.get(call).get(key) == store.get(key)),
  })

  /// A call pays once more only after its home let go of it.
  val noneForNothing: bool = Calls.forall(call => payments.get(call) <= 1 or wasLate.contains(call))

  /// What the home committed, no other shard drops.
  val atomic: bool = Txns.forall(txn => {
    val home = standing(txn, homeOf(txn))
    home.stage == Committed implies partsOf(txn, home.claim).forall(shard =>
      shard == homeOf(txn) or standing(txn, shard).claim == home.claim and
        (isPrepared(txn, shard) or standing(txn, shard).stage == Committed))
  })

  /// No two hold what only one may.
  val apart_: bool = tuples(Txns, Txns, Shards).forall(((one, other, shard)) => or {
    one == other,
    not(isPrepared(one, shard)),
    not(isHeld(one, shard, standing(one, shard).claim)),
  })

  val safety: bool = and { genuine, once, held, noneForNothing, atomic, apart_ }

  // Witnesses: a simulation finds a state where the last is false, and a scenario
  // of `entwined` one where the others are, which are too rare to wait for.
  val nonePaysAgain: bool = Calls.forall(call => payments.get(call) <= 1)
  val allDone: bool = Calls.exists(call => commits.get(call) == 0)
  val noneDone: bool = Calls.forall(call => commits.get(call) == 0)
}

/// Two that book the same seat and room, on a shard each, with the home of each on
/// one of them.
module booked {
  pure val Both = { reads: Set("price"), writes: Set("seat", "room") }
  pure val Ends = { reads: Set("price"), writes: Set("seat", "room", "log") }
  import apart(
    Keys = Set("seat", "room", "price", "log"),
    Calls = Set("ann", "bob"),
    Where = Map("seat" -> "A", "room" -> "B", "price" -> "B", "log" -> "C"),
    Home = Map("ann" -> "A", "bob" -> "B"),
    First = Map("ann" -> Both, "bob" -> Both),
    Whole = Map("ann" -> Ends, "bob" -> Ends)
  ).*

  pure val Ann = ("ann", 0)
  pure val Bob = ("bob", 0)
  pure def reads(turn: int, answered: bool): { turn: int, answered: bool, saw: str -> int } =
    { turn: turn, answered: answered, saw: Map("seat" -> 0, "room" -> 0, "price" -> 0, "log" -> 0) }

  run paid = init
    .then(prepare(Ann, "A", reads(0, false)))
    .then(prepare(Ann, "B", reads(0, false)))
    .then(ask(Ann))

  /// A call pays once every shard holds its part, and commits with the answer.
  run oneBooksTest = paid
    .then(all { assert(safety and isHeld(Bob, "B", reads(0, false))), answer("ann") })
    .then(prepare(Ann, "A", reads(1, true)))
    .then(prepare(Ann, "B", reads(1, true)))
    .then(prepare(Ann, "C", reads(1, true)))
    .then(commit(Ann))
    .then(all { assert(safety), follow(Ann, "B") })
    .then(follow(Ann, "C"))
    .then(all { assert(safety), assert(store.get("log") == 1), lapse("ann") })

  /// Nor does any shard prepare what another call holds there.
  run theOtherWaitsTest = paid.then(prepare(Bob, "B", reads(0, false))).fail()

  /// No payment goes before the other shard is shown to hold its part.
  run noPaymentUnshownTest = init
    .then(prepare(Ann, "A", reads(0, false)))
    .then(ask(Ann))
    .fail()

  /// Nor for what it does not hold.
  run noPaymentForALieTest = {
    val lie = { ...reads(0, false), saw: Map("seat" -> 0, "room" -> 0, "price" -> 7, "log" -> 0) }
    init.then(prepare(Ann, "A", lie)).then(prepare(Ann, "B", lie)).fail()
  }

  /// The home takes no answer but the one it has.
  run noAnswerMadeUpTest = init.then(prepare(Ann, "A", reads(0, true))).fail()

  /// It does not let go while it awaits one, nor at once after.
  run theHomeHoldsOnTest = paid.then(abort(Ann)).fail()
  run theHomeHoldsOnYetTest = paid.then(answer("ann")).then(abort(Ann)).fail()

  /// The first claim does not commit once the home holds a later one.
  run onlyTheLatestCommitsTest = paid
    .then(answer("ann"))
    .then(prepare(Ann, "A", reads(1, true)))
    .then(commit(Ann))
    .fail()

  /// A shard does not go back to an earlier claim, though it was shown once.
  run noneGoesBackTest = paid
    .then(answer("ann"))
    .then(prepare(Ann, "A", reads(1, true)))
    .then(prepare(Ann, "B", reads(1, true)))
    .then(prepare(Ann, "B", reads(0, false)))
    .fail()

  /// A shard keeps the part before until it has the later one.
  run nothingIsLetGoBetweenTest = paid
    .then(answer("ann"))
    .then(prepare(Ann, "A", reads(1, true)))
    .then(all { assert(isPrepared(Ann, "B") and isHeld(Bob, "B", reads(0, false))), lapse("ann") })
    .then(follow(Ann, "B"))
    .fail()
}

/// Two that each pay with a key that the other wants after.
module entwined {
  import apart(
    Keys = Set("left", "right"),
    Calls = Set("ann", "bob"),
    Where = Map("left" -> "A", "right" -> "B"),
    Home = Map("ann" -> "A", "bob" -> "B"),
    First = Map(
      "ann" -> { reads: Set(), writes: Set("left") },
      "bob" -> { reads: Set(), writes: Set("right") }
    ),
    Whole = Map(
      "ann" -> { reads: Set(), writes: Set("left", "right") },
      "bob" -> { reads: Set(), writes: Set("left", "right") }
    )
  ).*

  pure def reads(turn: int, answered: bool, n: int): { turn: int, answered: bool, saw: str -> int } =
    { turn: turn, answered: answered, saw: Map("left" -> n, "right" -> n) }

  /// One lets go for the other, and pays again as that changed what it had read.
  run oneLetsGoTest = init
    .then(prepare(("ann", 0), "A", reads(0, false, 0)))
    .then(prepare(("bob", 0), "B", reads(0, false, 0)))
    .then(ask(("ann", 0)))
    .then(ask(("bob", 0)))
    .then(answer("ann"))
    .then(answer("bob"))
    .then(prepare(("ann", 0), "A", reads(1, true, 0)))
    .then(all { assert(isHeld(("ann", 0), "B", reads(1, true, 0))), lapse("bob") })
    .then(abort(("bob", 0)))
    .then(prepare(("ann", 0), "B", reads(1, true, 0)))
    .then(commit(("ann", 0)))
    .then(follow(("ann", 0), "B"))
    .then(all { assert(safety), prepare(("bob", 1), "B", reads(0, false, 1)) })
    .then(ask(("bob", 1)))
    .then(all { assert(not(nonePaysAgain)), assert(safety), answer("bob") })
    .then(prepare(("bob", 1), "B", reads(1, true, 1)))
    .then(prepare(("bob", 1), "A", reads(1, true, 1)))
    .then(commit(("bob", 1)))
    .then(follow(("bob", 1), "A"))
    .then(all { assert(safety and not(allDone)), lapse("bob") })
}
