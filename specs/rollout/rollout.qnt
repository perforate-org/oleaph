// -*- mode: Bluespec; -*-

/// Giving a new version of an app to some people first, to more of them stage
/// by stage, and to nobody any more if it fails.
///
/// The records are `crates/meta/src/apps/rollouts.rs`. A shard takes them in
/// `crates/node/src/chores/install.rs`, and picks a person's version in
/// `crates/procedures/cohort/src/cohort.rs`.
///
/// The rules:
///
/// - The meta shard records which version an app runs, and beside it at most
///   one that is widening: the candidate, how many people get it, and its
///   turn. Each change of that kind has a turn of its own, so the same version
///   started twice is two candidates.
/// - Each change of the records has a stamp, one more than the last. A shard
///   takes the records and their stamp in one log entry, and skips an entry
///   whose stamp is not newer than what it has.
/// - A person has a number for each turn, made from what their browser keeps
///   and the turn. Whoever has a number below the share gets the candidate.
/// - A call says who makes it, not which version it is for and not what the
///   number is. The shard works out both as it applies the call, by the
///   records it has then.
/// - Whoever moves a candidate on names its turn and its stage, and whoever
///   stops it names its turn. The meta shard refuses what is not so any more.
/// - A candidate moves on by itself only once a replica of each shard told the
///   meta shard, which records it, that the shard has this stage; and not while
///   a person holds it.
///
/// The model is of one app and of `cft` spaces. That the replicas of a shard
/// agree on its log is `specs/raft`, so a shard here is its state. Whatever is
/// on its way may be late, repeated, lost, and out of order: a leader that was
/// replaced, or a node that was cut off, still sends what it decided before.
module rollout {
  const Shards: Set[str]
  const Bodies: Set[str]
  /// The people, `0..PEOPLE - 1`, which are also the numbers they can have.
  const PEOPLE: int
  /// How many numbers get the candidate at each stage. After the last,
  /// everybody does.
  const SHARES: List[int]
  /// How many times the records change at most.
  const CHANGES: int

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// A version on its way to everybody.
  type Candidate = { turn: int, body: str, stage: int, held: bool }

  type Rollout =
    | Still
    | Widening(Candidate)

  /// A version that someone gets, and the turn it came with. One that became
  /// everybody's keeps the turn it had as a candidate.
  type Version = { turn: int, body: str }

  /// What the records say of the app.
  type Record = { stamp: int, live: Version, rollout: Rollout }

  /// What someone wants of a candidate.
  type Order =
    // The time of the stage is up and nothing speaks against the next.
    | Onward({ turn: int, stage: int })
    // A person wants the next stage now.
    | Next({ turn: int, stage: int })
    // A person wants it to stay at the stage it has.
    | Hold(int)
    // A person wants it to go on by itself again.
    | Resume(int)
    // A person or the counts of failures want it gone.
    | Abort(int)

  /// The stage that a shard has, as its replicas tell it.
  type Say = { shard: str, turn: int, stage: int }

  /// A call of a person, with what the node that sends it knew then.
  type Call = { shard: str, person: int, saw: Record }

  /// Ghost: a call that a shard ran, the version it ran, and the stamp of its
  /// record at that time.
  type Ran = { shard: str, person: int, stamp: int, version: Version }

  /// Ghost: a candidate that moved on: which stage the order named, by
  /// itself or not, whether it was held, and whether each shard had it.
  type Move = { turn: int, stage: int, named: int, alone: bool, held: bool, tried: bool }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The records of the meta shard, and how many turns there were.
  var record: Record
  var turns: int
  /// What each shard took of the records.
  var shards: str -> Record
  /// Records that leaders of shards read and have yet to log.
  var reads: Set[Record]
  /// Orders on their way, for ever.
  var orders: Set[Order]
  /// What replicas of shards tell of the stage that theirs has, on its way.
  var says: Set[Say]
  /// The last stage that each shard is known to have, as the meta shard
  /// records it.
  var told: str -> { turn: int, stage: int }
  /// Calls on their way.
  var calls: Set[Call]

  /// Ghosts: the turns that were stopped, and at which stamp; the calls that
  /// ran; and the moves.
  var stopped: int -> int
  var ran: List[Ran]
  var moves: List[Move]

  // ------------------------------------------------------------------
  // Who gets what
  // ------------------------------------------------------------------

  /// The number of `person` in the rollout of `turn`. The code hashes both.
  pure def numberOf(person: int, turn: int): int = (person + turn) % PEOPLE

  /// The version that `person` gets by `known`.
  pure def picks(known: Record, person: int): Version = match known.rollout {
    | Still => known.live
    | Widening(c) =>
        if (numberOf(person, c.turn) < SHARES[c.stage]) { turn: c.turn, body: c.body }
        else known.live
  }

  pure def turnOf(rollout: Rollout): int = match rollout {
    | Still => 0
    | Widening(c) => c.turn
  }

  pure def stageOf(rollout: Rollout): int = match rollout {
    | Still => -1
    | Widening(c) => c.stage
  }

  // ------------------------------------------------------------------
  // The records change
  // ------------------------------------------------------------------

  action othersSame: bool = all {
    shards' = shards, reads' = reads, orders' = orders, told' = told, says' = says, calls' = calls, ran' = ran,
  }

  /// The records are `next` from now on.
  action recorded(live: Version, rollout: Rollout): bool = all {
    record.stamp < CHANGES,
    record' = { stamp: record.stamp + 1, live: live, rollout: rollout },
    othersSame,
  }

  /// The candidate that there was, if any, is stopped by this change.
  action stops: bool = stopped' = match record.rollout {
    | Still => stopped
    | Widening(c) => stopped.put(c.turn, record.stamp + 1)
  }

  /// Someone puts `body` for some people first. A candidate that there was
  /// makes room.
  action start(body: str): bool = all {
    body != record.live.body,
    recorded(record.live, Widening({ turn: turns + 1, body: body, stage: 0, held: false })),
    stops,
    turns' = turns + 1, moves' = moves,
  }

  /// Someone puts `body` for everybody at once, or goes back to it.
  action now(body: str): bool = all {
    body != record.live.body,
    recorded({ turn: turns + 1, body: body }, Still),
    stops,
    turns' = turns + 1, moves' = moves,
  }

  /// The candidate `c` goes to its next stage, or to everybody.
  action moved(c: Candidate, named: int, alone: bool): bool = all {
    if (c.stage + 1 < SHARES.length())
      recorded(record.live, Widening({ ...c, stage: c.stage + 1 }))
    else recorded({ turn: c.turn, body: c.body }, Still),
    moves' = moves.append({
      turn: c.turn, stage: c.stage, named: named, alone: alone, held: c.held,
      tried: Shards.forall(s => shards.get(s).rollout == record.rollout),
    }),
    turns' = turns, stopped' = stopped,
  }

  /// The meta shard logs `order`, if it is about what is still so.
  action obey(order: Order): bool = all {
    orders.contains(order),
    match record.rollout {
      | Still => all { false, recordsSame, othersSame }
      | Widening(c) => match order {
          | Onward(o) => all {
              o.turn == c.turn, o.stage == c.stage, not(c.held),
              moved(c, o.stage, true),
            }
          | Next(o) => all {
              o.turn == c.turn, o.stage == c.stage,
              moved(c, o.stage, false),
            }
          | Hold(turn) => all {
              turn == c.turn, not(c.held),
              recorded(record.live, Widening({ ...c, held: true })),
              turns' = turns, stopped' = stopped, moves' = moves,
            }
          | Resume(turn) => all {
              turn == c.turn, c.held,
              recorded(record.live, Widening({ ...c, held: false })),
              turns' = turns, stopped' = stopped, moves' = moves,
            }
          | Abort(turn) => all {
              turn == c.turn,
              recorded(record.live, Still),
              stops,
              turns' = turns + 1, moves' = moves,
            }
        }
    },
  }

  // ------------------------------------------------------------------
  // Deciding
  // ------------------------------------------------------------------

  action recordsSame: bool = all {
    record' = record, turns' = turns, stopped' = stopped, moves' = moves,
  }

  action ordered(order: Order): bool = all {
    not(orders.contains(order)),
    orders' = orders.union(Set(order)),
    recordsSame, shards' = shards, reads' = reads, told' = told, says' = says, calls' = calls, ran' = ran,
  }

  /// A replica of `s` tells which stage the shard has.
  action tell(s: str): bool = {
    val here = shards.get(s).rollout
    val say = { shard: s, turn: turnOf(here), stage: stageOf(here) }
    all {
      here != Still,
      not(says.contains(say)),
      says' = says.union(Set(say)),
      told' = told, recordsSame,
      shards' = shards, reads' = reads, orders' = orders, calls' = calls, ran' = ran,
    }
  }

  /// The meta shard hears it, maybe late and more than once: what it is told
  /// of an earlier stage, or of another turn than it records, changes nothing.
  action hear(say: Say): bool = {
    val had = told.get(say.shard)
    all {
      says.contains(say),
      say.turn == turnOf(record.rollout),
      had.turn != say.turn or had.stage < say.stage,
      told' = told.set(say.shard, { turn: say.turn, stage: say.stage }),
      says' = says, recordsSame,
      shards' = shards, reads' = reads, orders' = orders, calls' = calls, ran' = ran,
    }
  }

  /// The leader finds that the candidate may go on.
  action judge: bool = match record.rollout {
    | Still => all { false, recordsSame, othersSame }
    | Widening(c) => all {
        Shards.forall(s => told.get(s) == { turn: c.turn, stage: c.stage }),
        ordered(Onward({ turn: c.turn, stage: c.stage })),
      }
  }

  /// A person who looks at the candidate, or the leader who counts failures,
  /// decides.
  action want(what: str): bool = match record.rollout {
    | Still => all { false, recordsSame, othersSame }
    | Widening(c) =>
        if (what == "next") ordered(Next({ turn: c.turn, stage: c.stage }))
        else if (what == "hold") ordered(Hold(c.turn))
        else if (what == "resume") ordered(Resume(c.turn))
        else ordered(Abort(c.turn))
  }

  // ------------------------------------------------------------------
  // Shards and calls
  // ------------------------------------------------------------------

  /// The leader of a shard reads the records, and is slow to log them.
  action read: bool = all {
    not(reads.contains(record)),
    reads' = reads.union(Set(record)),
    recordsSame, shards' = shards, orders' = orders, told' = told, says' = says, calls' = calls, ran' = ran,
  }

  /// The shard `s` logs what one of its leaders read.
  action take(s: str, found: Record): bool = all {
    reads.contains(found),
    shards' = shards.setBy(s, had => if (found.stamp > had.stamp) found else had),
    recordsSame, reads' = reads, orders' = orders, told' = told, says' = says, calls' = calls, ran' = ran,
  }

  /// `person` calls the app through a node that last looked at the records
  /// when they were `saw`.
  action call(s: str, person: int, saw: Record): bool = all {
    calls' = calls.union(Set({ shard: s, person: person, saw: saw })),
    recordsSame, shards' = shards, reads' = reads, orders' = orders, told' = told, says' = says, ran' = ran,
  }

  /// The shard applies the call `c`.
  action serve(c: Call): bool = {
    val here = shards.get(c.shard)
    all {
      calls.contains(c),
      calls' = calls.exclude(Set(c)),
      ran' = ran.append({
        shard: c.shard, person: c.person, stamp: here.stamp,
        version: picks(here, c.person),
      }),
      recordsSame, shards' = shards, reads' = reads, orders' = orders, told' = told, says' = says,
    }
  }

  // ------------------------------------------------------------------
  // Runs
  // ------------------------------------------------------------------

  /// Everybody gets `body`.
  action begin(body: str): bool = {
    val first = { stamp: 0, live: { turn: 0, body: body }, rollout: Still }
    all {
      record' = first,
      turns' = 0,
      shards' = Shards.mapBy(_ => first),
      reads' = Set(first),
      orders' = Set(),
      says' = Set(),
      told' = Shards.mapBy(_ => { turn: 0, stage: 0 }),
      calls' = Set(),
      stopped' = Map(),
      ran' = List(),
      moves' = List(),
    }
  }

  action init: bool = {
    nondet body = Bodies.oneOf()
    begin(body)
  }

  action step: bool = {
    nondet s = Shards.oneOf()
    nondet body = Bodies.oneOf()
    nondet person = 0.to(PEOPLE - 1).oneOf()
    nondet found = reads.oneOf()
    nondet what = Set("next", "hold", "resume", "abort").oneOf()
    any {
      start(body),
      now(body),
      { nondet order = orders.oneOf() obey(order) },
      tell(s),
      { nondet say = says.oneOf() hear(say) },
      judge,
      want(what),
      read,
      take(s, found),
      call(s, person, found),
      { nondet c = calls.oneOf() serve(c) },
    }
  }

  /// A run of `step`s in which few dawdle, so that a random one often sees a
  /// candidate go all the way.
  action hurry: bool = {
    nondet s = Shards.oneOf()
    nondet body = Bodies.oneOf()
    nondet person = 0.to(PEOPLE - 1).oneOf()
    nondet found = reads.oneOf()
    any {
      all { record.rollout == Still, start(body) },
      { nondet order = orders.oneOf() obey(order) },
      tell(s),
      { nondet say = says.oneOf() hear(say) },
      judge,
      read,
      all { shards.get(s) != record, take(s, record) },
      all { calls == Set(), call(s, person, found) },
      { nondet c = calls.oneOf() serve(c) },
    }
  }

  // ------------------------------------------------------------------
  // What must hold
  // ------------------------------------------------------------------

  /// Once a shard knows that a candidate was stopped, it runs no call with
  /// it: nothing more is written by it there.
  val quiet: bool = ran.indices().forall(i =>
    stopped.keys().contains(ran[i].version.turn) implies
      ran[i].stamp < stopped.get(ran[i].version.turn))

  //= docs/apps.md#who-gets-it
  //# Whoever has it keeps it at the next step
  /// Whoever got a version from a shard gets no older one there, unless it
  /// was stopped: neither as more people get it, nor once everybody does.
  val steady: bool = ran.indices().forall(i => ran.indices().forall(j => or {
    j <= i,
    ran[i].shard != ran[j].shard,
    ran[i].person != ran[j].person,
    ran[i].version.turn <= ran[j].version.turn,
    stopped.keys().contains(ran[i].version.turn) and
      stopped.get(ran[i].version.turn) <= ran[j].stamp,
  }))

  /// What was stopped does not come back: not in the records, and not in a
  /// shard that knew.
  val over: bool = and {
    not(stopped.keys().contains(turnOf(record.rollout))),
    Shards.forall(s => {
      val here = shards.get(s)
      stopped.keys().contains(turnOf(here.rollout)) implies
        here.stamp < stopped.get(turnOf(here.rollout))
    }),
  }

  /// An order moves a candidate on from the stage it is about, so that one
  /// given twice does not skip a stage.
  val meant: bool = moves.select(m => m.named != m.stage).length() == 0

  /// None moves on by itself while it is held, nor before every shard had
  /// its stage.
  val careful: bool = moves.select(m => m.alone and (m.held or not(m.tried))).length() == 0

  val safety: bool = and { quiet, steady, over, meant, careful }

  // Witnesses: a simulation finds a state where each is false.

  /// No candidate becomes everybody's by itself.
  val neverThrough: bool = moves.select(m =>
    m.alone and m.stage + 1 == SHARES.length()).length() == 0
  /// None is stopped after it ran for someone.
  val neverStopped: bool = not(ran.indices().exists(i =>
    stopped.keys().contains(ran[i].version.turn)))
  /// No shard still runs one that was stopped.
  val neverLate: bool = not(Shards.exists(s =>
    stopped.keys().contains(turnOf(shards.get(s).rollout))))
}

/// Two shards, and four people of whom one, then two, get the
/// candidate first.
module two {
  import rollout(Shards = Set("s", "t"), Bodies = Set("x", "y", "z"),
    PEOPLE = 4, SHARES = List(1, 2), CHANGES = 6).*

  /// Every shard takes the records as they are.
  run spread: bool =
    read.then(take("s", record)).then(take("t", record))

  /// The leaders of both shards tell the stage that theirs has, and the leader
  /// of the meta shard lets it go on.
  run judged: bool = heard("s").then(heard("t")).then(judge)

  /// The leader of `s` tells the stage that it has, and is heard.
  run heard(s: str): bool = {
    val say = { shard: s, turn: turnOf(record.rollout), stage: stageOf(record.rollout) }
    tell(s).then(hear(say))
  }

  /// `person` calls through a node that knows the records as they are, and
  /// is served by `s`.
  run served(s: str, person: int): bool =
    call(s, person, record).then(serve({ shard: s, person: person, saw: record }))

  /// The version that the last call ran.
  def last: str = ran[ran.length() - 1].version.body

  // In turn 1 the number of person 3 is 0, that of 0 is 1, and so on.

  run aCandidateGoesAllTheWayTest =
    begin("x").then(start("y")).then(spread)
      .then(served("s", 3)).then(all { assert(last == "y"), served("s", 0) })
      .then(all { assert(last == "x"), judged })
      .then(obey(Onward({ turn: 1, stage: 0 }))).then(spread)
      .then(served("s", 3)).then(all { assert(last == "y"), served("s", 0) })
      .then(all { assert(last == "y"), served("s", 1) })
      .then(all { assert(last == "x"), judged })
      .then(obey(Onward({ turn: 1, stage: 1 }))).then(spread)
      .then(served("s", 1))
      .expect(safety and last == "y" and record.live == { turn: 1, body: "y" })

  /// The next candidate begins with other people.
  run othersComeFirstNextTest =
    begin("x").then(start("y")).then(obeyed(Abort(1))).then(start("y")).then(spread)
      .then(served("s", 3)).then(all { assert(last == "x"), served("s", 1) })
      .expect(safety and last == "y")

  /// Someone, or the leader, decides `order`, which is logged at once.
  run obeyed(order: Order): bool = ordered(order).then(obey(order))

  /// A call that was on its way when the candidate was stopped runs the
  /// version of before, though its node knew of the candidate.
  run aCallOnItsWayTest =
    begin("x").then(start("y")).then(spread)
      .then(call("s", 3, record))
      .then(obeyed(Abort(1))).then(spread)
      .then({ nondet c = calls.oneOf() serve(c) })
      .expect(safety and last == "x")

  /// A shard that has not heard yet still runs it.
  run aShardThatHasYetToHearTest =
    begin("x").then(start("y")).then(spread)
      .then(obeyed(Abort(1))).then(read).then(take("s", record))
      .then(served("t", 3))
      .expect(safety and last == "y" and not(neverLate))

  /// What a leader read before the candidate was stopped, and logs after,
  /// brings it back nowhere.
  run aLateReadTest =
    begin("x").then(start("y")).then(read).then(obeyed(Abort(1))).then(spread)
      .then({ nondet old = reads.filter(r => r.rollout != Still).oneOf() take("s", old) })
      .then(served("s", 3))
      .expect(safety and last == "x")

  /// Nor does what the leader decided before that, even if the same version
  /// is a candidate again.
  run aLateDecisionTest =
    begin("x").then(start("y")).then(spread).then(judged)
      .then(obeyed(Abort(1)))
      .then(all { assert(safety), start("y") })
      .then(obey(Onward({ turn: 1, stage: 0 })))
      .fail()

  /// A late wish to stop one does not stop the one after it.
  run aLateAbortTest =
    begin("x").then(start("y")).then(ordered(Abort(1))).then(start("z"))
      .then(obey(Abort(1)))
      .fail()

  /// Two people ask for the next stage at once: it moves by one.
  run aNextGivenTwiceTest =
    begin("x").then(start("y")).then(obeyed(Next({ turn: 1, stage: 0 })))
      .then(all { assert(safety), obey(Next({ turn: 1, stage: 0 })) })
      .fail()

  /// The same of the leader's own.
  run anOnwardLoggedTwiceTest =
    begin("x").then(start("y")).then(spread).then(judged)
      .then(obey(Onward({ turn: 1, stage: 0 })))
      .then(all { assert(safety), obey(Onward({ turn: 1, stage: 0 })) })
      .fail()

  /// One that is held stays, whatever was decided before, until a person
  /// lets it go on.
  run aHeldOneStaysTest =
    begin("x").then(start("y")).then(spread).then(judged).then(obeyed(Hold(1)))
      .then(obey(Onward({ turn: 1, stage: 0 })))
      .fail()
  run aPersonLetsItGoOnTest =
    begin("x").then(start("y")).then(obeyed(Hold(1)))
      .then(obeyed(Next({ turn: 1, stage: 0 })))
      .expect(safety and turnOf(record.rollout) == 1 and stageOf(record.rollout) == 1)
  run aResumedOneGoesOnTest =
    begin("x").then(start("y")).then(obeyed(Hold(1))).then(obeyed(Resume(1)))
      .then(spread).then(judged)
      .then(obey(Onward({ turn: 1, stage: 0 })))
      .expect(safety and stageOf(record.rollout) == 1)

  /// Nobody speaks of a stage that some shard does not have.
  run aShardThatLagsHoldsItTest =
    begin("x").then(start("y")).then(read).then(take("s", record)).then(tell("t")).fail()

  /// A shard that says nothing holds it, and so does what was said of the
  /// stage before, also when it is heard late.
  run aSilentShardHoldsItTest =
    begin("x").then(start("y")).then(spread).then(heard("s")).then(judge).fail()
  run whatWasSaidOfTheStageBeforeTest =
    begin("x").then(start("y")).then(spread).then(judged)
      .then(obey(Onward({ turn: 1, stage: 0 }))).then(spread)
      .then(judge)
      .fail()
  run whatIsHeardLateTest =
    begin("x").then(start("y")).then(spread).then(judged)
      .then(obey(Onward({ turn: 1, stage: 0 }))).then(spread).then(judged)
      .then(hear({ shard: "s", turn: 1, stage: 0 }))
      .fail()

  /// A version for everybody at once ends the candidate, and so does another
  /// candidate.
  run aVersionForAllEndsItTest =
    begin("x").then(start("y")).then(spread).then(now("z")).then(spread)
      .then(served("s", 3))
      .expect(safety and last == "z" and stopped.keys() == Set(1))
  run anotherCandidateEndsItTest =
    begin("x").then(start("y")).then(spread).then(start("z")).then(spread)
      .then(served("s", 3)).then(all { assert(last == "x"), served("s", 2) })
      .expect(safety and last == "z" and stopped.keys() == Set(1))
}
