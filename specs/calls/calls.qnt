// -*- mode: Bluespec; -*-

/// The calls that a daemon's program makes to an app, each of which the
/// app runs once.
///
/// A daemon does its work in turns. A runner on one machine at a time
/// gives the program a turn's event, and commits the turn once the program
/// is done with it. When the machine stops first, another starts the turn
/// over, from the event. What a turn did so far is in its journal, in the
/// daemon's Plot:
///
/// - Before a call is sent, the journal records it at the next place of the
///   turn. A turn started over sends what the journal has, whatever the
///   program would call this time.
/// - The reply is recorded there too, and the program gets it again each
///   time the turn starts over.
///
/// So the app may get a call many times. Each has a number: the birth of
/// the daemon, its turn, and the place in the turn. The shard of the app
/// that has the call's key keeps, for each daemon, the latest turn it heard
/// of, and what it replied to the calls of that turn, in the same write as
/// what the call wrote:
///
/// - a call it has a reply for gets that reply, and runs nothing;
/// - another call of that turn runs;
/// - a call of a later turn runs, and what is kept of the turn before goes,
///   since no journal asks for it again;
/// - a call of an earlier turn is refused: only a copy that was long on its
///   way, or a runner that was replaced, still brings one.
///
/// No clock decides anything, so a daemon may be down for any time.
///
/// The model:
///
/// - One daemon, one app, and two shards that may hold the app's keys. At
///   first one holds them all. A split gives the other the second half of
///   the keys with a copy of all that is kept of the daemon, and a join
///   puts the two together.
/// - A turn is over when it commits or when it is given up, whether or not
///   its calls were answered. Turns are counted, never named by the
///   position of their event: a turn that is given up may leave its
///   position to the next.
/// - A daemon that is removed and made anew starts counting again, with a
///   later birth.
/// - A copy of a call that was sent once may come at any time, any number
///   of times, or never.
module calls {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The keys of the app that calls have.
  const Keys: Set[int]
  /// The keys that go to the other shard in a split.
  const Upper: Set[int]
  /// How many calls the program makes in all.
  const MaxAsks: int

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// A turn of the daemon, of all the turns of all its births.
  type Turn = { birth: int, turn: int }

  /// A call as it is sent. `ask` tells the calls of the model apart, and
  /// is what the call does and what its reply says: no shard looks at it
  /// to decide.
  type Sent = { turn: Turn, place: int, key: int, ask: int }

  /// What a shard keeps of the daemon: the latest turn it heard of, and
  /// its reply for each place of that turn.
  type Kept = { turn: Turn, replies: int -> int }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The daemon's turn, which its Plot counts.
  var turn: Turn
  /// The calls the turn's journal has, by their places.
  var journal: int -> Sent
  /// The places whose replies the journal has.
  var replied: Set[int]
  /// How many calls were made in all.
  var asks: int
  /// The calls that were sent, each of which may come any number of times.
  var sent: Set[Sent]
  /// The shard that holds each key.
  var holder: int -> int
  /// What each shard keeps of the daemon.
  var kept: int -> Kept
  /// How many times each call ran.
  var runs: int -> int
  /// The replies on their way back.
  var answers: Set[(Sent, int)]
  /// The reply the program was given for each call.
  var told: int -> int

  // ------------------------------------------------------------------
  // Rules
  // ------------------------------------------------------------------

  /// Whether turn `a` was before `b`.
  pure def before(a: Turn, b: Turn): bool =
    a.birth < b.birth or (a.birth == b.birth and a.turn < b.turn)

  /// What a shard keeps before it hears of the daemon.
  pure val Nothing: Kept = { turn: { birth: 0, turn: 0 }, replies: Map() }

  /// What a shard that keeps `at` and `other` keeps: what each has of the
  /// later turn.
  pure def joined(at: Kept, other: Kept): Kept =
    if (before(at.turn, other.turn)) other
    else if (before(other.turn, at.turn)) at
    else {
      turn: at.turn,
      replies: at.replies.keys().union(other.replies.keys()).mapBy(place =>
        if (at.replies.keys().contains(place)) at.replies.get(place) else other.replies.get(place)
      ),
    }

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action shardsStay: bool = all { holder' = holder, kept' = kept, runs' = runs }

  /// The program calls the app at `key`: the journal has it first.
  action call(key: int): bool = all {
    asks < MaxAsks,
    val place = journal.keys().size()
    journal' = journal.put(place, { turn: turn, place: place, key: key, ask: asks }),
    asks' = asks + 1,
    turn' = turn,
    replied' = replied,
    sent' = sent,
    answers' = answers,
    told' = told,
    shardsStay,
  }

  /// A runner sends the call at `place`, for the first time or again.
  action send(place: int): bool = all {
    journal.keys().contains(place),
    not(replied.contains(place)),
    sent' = sent.union(Set(journal.get(place))),
    turn' = turn,
    journal' = journal,
    replied' = replied,
    asks' = asks,
    answers' = answers,
    told' = told,
    shardsStay,
  }

  /// A copy of `it` applies on the shard that holds its key.
  action deliver(it: Sent): bool = {
    val shard = holder.get(it.key)
    val has = kept.get(shard)
    all {
      if (has.turn == it.turn and has.replies.keys().contains(it.place)) all {
        answers' = answers.union(Set((it, has.replies.get(it.place)))),
        kept' = kept,
        runs' = runs,
      } else if (before(it.turn, has.turn)) all {
        answers' = answers,
        kept' = kept,
        runs' = runs,
      } else {
        val replies = if (has.turn == it.turn) has.replies else Map()
        all {
          answers' = answers.union(Set((it, it.ask))),
          kept' = kept.set(shard, { turn: it.turn, replies: replies.put(it.place, it.ask) }),
          runs' = runs.setBy(it.ask, n => n + 1),
        }
      },
      holder' = holder,
      turn' = turn,
      journal' = journal,
      replied' = replied,
      asks' = asks,
      sent' = sent,
      told' = told,
    }
  }

  /// The runner records a reply that came back, and gives it to the
  /// program. One of a turn that is over finds no place to go.
  action record(it: Sent, reply: int): bool = all {
    it.turn == turn,
    journal.keys().contains(it.place),
    not(replied.contains(it.place)),
    replied' = replied.union(Set(it.place)),
    told' = told.put(journal.get(it.place).ask, reply),
    turn' = turn,
    journal' = journal,
    asks' = asks,
    sent' = sent,
    answers' = answers,
    shardsStay,
  }

  /// The turn commits, or is given up.
  action finish: bool = all {
    turn' = { ...turn, turn: turn.turn + 1 },
    journal' = Map(),
    replied' = Set(),
    asks' = asks,
    sent' = sent,
    answers' = answers,
    told' = told,
    shardsStay,
  }

  /// The daemon is removed and made anew.
  action anew: bool = all {
    turn' = { birth: turn.birth + 1, turn: 0 },
    journal' = Map(),
    replied' = Set(),
    asks' = asks,
    sent' = sent,
    answers' = answers,
    told' = told,
    shardsStay,
  }

  action daemonStays: bool = all {
    turn' = turn,
    journal' = journal,
    replied' = replied,
    asks' = asks,
    sent' = sent,
    answers' = answers,
    told' = told,
  }

  /// The upper keys go to the other shard.
  action split: bool = all {
    Upper.forall(key => holder.get(key) == 0),
    holder' = Keys.mapBy(key => if (Upper.contains(key)) 1 else 0),
    kept' = kept.set(1, kept.get(0)),
    runs' = runs,
    daemonStays,
  }

  /// And come back.
  action join: bool = all {
    Upper.forall(key => holder.get(key) == 1),
    holder' = Keys.mapBy(_ => 0),
    kept' = Map(0 -> joined(kept.get(0), kept.get(1)), 1 -> Nothing),
    runs' = runs,
    daemonStays,
  }

  action init: bool = all {
    turn' = { birth: 1, turn: 0 },
    journal' = Map(),
    replied' = Set(),
    asks' = 0,
    sent' = Set(),
    holder' = Keys.mapBy(_ => 0),
    kept' = Map(0 -> Nothing, 1 -> Nothing),
    runs' = 0.to(MaxAsks - 1).mapBy(_ => 0),
    answers' = Set(),
    told' = Map(),
  }

  action step: bool = any {
    nondet key = Keys.oneOf()
    call(key),
    nondet place = journal.keys().oneOf()
    send(place),
    nondet it = sent.oneOf()
    deliver(it),
    nondet answer = answers.oneOf()
    record(answer._1, answer._2),
    finish,
    anew,
    split,
    join,
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// No call runs twice.
  val atMostOnce: bool = runs.keys().forall(ask => runs.get(ask) <= 1)

  /// The reply the program gets is that of its own call, which ran.
  val toldTruly: bool = told.keys().forall(ask => told.get(ask) == ask and runs.get(ask) == 1)

  /// No shard heard of a turn that is yet to come, so that none refuses a
  /// call of the daemon's own turn.
  val neverRefused: bool = kept.keys().forall(shard => not(before(turn, kept.get(shard).turn)))

  val safety: bool = atMostOnce and toldTruly and neverRefused

  // Witnesses: a simulation finds a state where each is false.
  val wholeTurn: bool = not(replied.size() >= 2)
  val toldAfterSplit: bool = not(holder.keys().exists(key => holder.get(key) == 1) and replied.size() >= 1)
  val aLaterTurn: bool = not(turn.turn >= 1 and replied.size() >= 1)
}

/// Two keys, the second of which moves, and four calls.
module c4 {
  import calls(Keys = Set(1, 2), Upper = Set(2), MaxAsks = 4).*

  pure def at(turn: int, place: int, key: int, ask: int): Sent =
    { turn: { birth: 1, turn: turn }, place: place, key: key, ask: ask }

  /// A turn that starts over after its call ran gets the first reply.
  run aCallSentAgainRunsOnceTest =
    init
      .then(call(1))
      .then(send(0))
      .then(deliver(at(0, 0, 1, 0)))
      .then(send(0))
      .then(deliver(at(0, 0, 1, 0)))
      .then(all { assert(runs.get(0) == 1), record(at(0, 0, 1, 0), 0) })
      .then(all { assert(told.get(0) == 0), assert(safety), finish })

  /// Each call of a turn is remembered until the turn is over.
  run theCallsOfATurnAreAllRememberedTest =
    init
      .then(call(1))
      .then(call(1))
      .then(send(0))
      .then(send(1))
      .then(deliver(at(0, 0, 1, 0)))
      .then(deliver(at(0, 1, 1, 1)))
      .then(deliver(at(0, 0, 1, 0)))
      .then(deliver(at(0, 1, 1, 1)))
      .then(all { assert(runs.get(0) == 1), assert(runs.get(1) == 1), assert(safety), finish })

  /// A copy that comes after a later turn's call does not run.
  run aCallOfAnEarlierTurnIsRefusedTest =
    init
      .then(call(1))
      .then(send(0))
      .then(deliver(at(0, 0, 1, 0)))
      .then(finish)
      .then(call(1))
      .then(send(0))
      .then(deliver(at(1, 0, 1, 1)))
      .then(deliver(at(0, 0, 1, 0)))
      .then(all { assert(runs.get(0) == 1), record(at(1, 0, 1, 1), 1) })
      .then(all { assert(kept.get(0).replies.keys() == Set(0)), assert(safety), finish })

  /// The first call of the turn after one that was given up is another
  /// call, and gets its own reply.
  run aTurnGivenUpLeavesNoReplyTest =
    init
      .then(call(1))
      .then(send(0))
      .then(deliver(at(0, 0, 1, 0)))
      .then(finish)
      .then(call(1))
      .then(all { assert(journal.get(0) == at(turn.turn, 0, 1, 1)), send(0) })
      .then(deliver(journal.get(0)))
      .then(record(journal.get(0), if (runs.get(1) == 1) 1 else 0))
      .then(all { assert(told.get(1) == 1), assert(safety), finish })

  /// A daemon made anew is not taken for the one before it.
  run aDaemonMadeAnewIsAnotherTest =
    init
      .then(finish)
      .then(call(1))
      .then(send(0))
      .then(deliver(at(1, 0, 1, 0)))
      .then(anew)
      .then(all { assert(safety), call(1) })
      .then(send(0))
      .then(deliver(journal.get(0)))
      .then(all { assert(runs.get(1) == 1), assert(safety), finish })

  /// A call that ran before a split is remembered where its key went.
  run aSplitKeepsWhatRanTest =
    init
      .then(call(2))
      .then(send(0))
      .then(deliver(at(0, 0, 2, 0)))
      .then(split)
      .then(deliver(at(0, 0, 2, 0)))
      .then(all { assert(runs.get(0) == 1), assert(safety), finish })

  /// And so are the calls of both shards after a join.
  run aJoinKeepsWhatRanOnEitherTest =
    init
      .then(split)
      .then(call(1))
      .then(call(2))
      .then(send(0))
      .then(send(1))
      .then(deliver(at(0, 0, 1, 0)))
      .then(deliver(at(0, 1, 2, 1)))
      .then(join)
      .then(deliver(at(0, 0, 1, 0)))
      .then(deliver(at(0, 1, 2, 1)))
      .then(all { assert(runs.get(0) == 1), assert(runs.get(1) == 1), assert(safety), finish })

  /// A join keeps the later turn, whichever shard heard of it.
  run aJoinKeepsTheLaterTurnTest =
    init
      .then(call(2))
      .then(send(0))
      .then(deliver(at(0, 0, 2, 0)))
      .then(split)
      .then(finish)
      .then(call(2))
      .then(send(0))
      .then(deliver(at(1, 0, 2, 1)))
      .then(join)
      .then(deliver(at(1, 0, 2, 1)))
      .then(deliver(at(0, 0, 2, 0)))
      .then(all { assert(runs.get(0) == 1), assert(runs.get(1) == 1), assert(safety), finish })
}
