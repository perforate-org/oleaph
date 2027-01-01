// -*- mode: Bluespec; -*-

/// Whether a call that reads several shards is right that takes a result which a
/// node keeps for it.
///
/// No shard can drop such a result as `results` does: none knows of all that it
/// was made from. The node hears of a change only later, and nobody waits for
/// that.
///
/// - A result is made from what each shard held as of one moment, and all of that
///   is watched from then on.
/// - A call takes the result that is kept, right or not, and reads the rest by
///   itself. It asks nobody, so the result costs it no time.
/// - It commits as each transaction does, though it writes nothing: at one moment
///   all that it read by itself still stands, and the app is the one that it ran.
/// - Only then the node asks each shard whether what the result was made from
///   still stands. If so, the result was right at that moment too: it was
///   made before, and it stood after.
/// - If not, the call runs again. After a few times it does without.
///
/// What the shards say is that of `specs/live/once.qnt`: no change that was
/// answered before they were asked is missed. Here each is heard of at once.
module across {
  /// `x` and `y` make the result, and lie on two shards. A call reads `x` and
  /// `z` by itself.
  pure val Keys: Set[str] = Set("x", "y", "z")
  pure val Sources: Set[str] = Set("x", "y")
  pure val Own: Set[str] = Set("x", "z")
  pure val Changes: int = 4
  pure val Versions: int = 1

  /// What all shards hold, by who wrote it, and the version of the app.
  type State = { data: str -> int, app: int }

  /// What the function of a version of the app comes to: that and what it read.
  type Result = { app: int, of: str -> int }

  type Made = { result: Result, stands: bool }
  type Kept = Nothing | Has(Made)

  type Ran = { app: int, own: str -> int, made: Made }
  type Call =
      Waits
      // It ran on what it read, and on the result.
    | Runs(Ran)
      // It committed, when all was so.
    | Settled({ ran: Ran, at: State })
      // It was answered.
    | Answered({ ran: Ran, at: State })

  var state: State
  /// How often something was written.
  var changed: int
  var kept: Kept
  var call: Call

  pure def work(s: State): Result = { app: s.app, of: Sources.mapBy(k => s.data.get(k)) }

  /// What a result is once `key` changed.
  pure def heard(made: Made, key: str): Made =
    if (Sources.contains(key)) { ...made, stands: false } else made

  pure def hears(k: Kept, key: str): Kept = match k {
    | Has(made) => Has(heard(made, key))
    | _ => k
  }

  pure def hearing(ran: Ran, key: str): Ran = { ...ran, made: heard(ran.made, key) }

  action init = all {
    state' = { data: Keys.mapBy(_ => 0), app: 0 },
    changed' = 0,
    kept' = Nothing,
    call' = Waits,
  }

  action write(key: str): bool = all {
    changed < Changes,
    changed' = changed + 1,
    state' = { ...state, data: state.data.set(key, changed + 1) },
    kept' = hears(kept, key),
    call' = match call {
      | Runs(ran) => Runs(hearing(ran, key))
      | Settled(done) => Settled({ ...done, ran: hearing(done.ran, key) })
      | _ => call
    },
  }

  /// Another version of the app is installed. The results of the one before stay
  /// under its name.
  action install: bool = all {
    state.app < Versions,
    state' = { ...state, app: state.app + 1 },
    changed' = changed, kept' = kept, call' = call,
  }

  /// The result is worked out, by the version there is.
  action make: bool = all {
    kept' = Has({ result: work(state), stands: true }),
    state' = state, changed' = changed, call' = call,
  }

  /// The node lets go of it, for one that changed or to make room.
  action drop: bool = all {
    kept != Nothing,
    kept' = Nothing,
    state' = state, changed' = changed, call' = call,
  }

  /// A call runs and takes the result, if that is of its version.
  action run_: bool = match kept {
    | Has(made) => all {
        call == Waits,
        made.result.app == state.app,
        call' = Runs({ app: state.app, own: Own.mapBy(k => state.data.get(k)), made: made }),
        state' = state, changed' = changed, kept' = kept,
      }
    | _ => all { false, state' = state, changed' = changed, kept' = kept, call' = call }
  }

  val running: Set[Ran] = match call { | Runs(ran) => Set(ran) | _ => Set() }
  val settled: Set[{ ran: Ran, at: State }] =
    match call { | Settled(done) => Set(done) | _ => Set() }
  val answered: Set[{ ran: Ran, at: State }] =
    match call { | Answered(done) => Set(done) | _ => Set() }

  /// It commits if what it read by itself still stands, and runs again if not.
  action settle: bool = {
    nondet ran = oneOf(running)
    all {
      call' =
        if (ran.app == state.app and Own.forall(k => ran.own.get(k) == state.data.get(k)))
          Settled({ ran: ran, at: state })
        else Waits,
      state' = state, changed' = changed, kept' = kept,
    }
  }

  /// The shards are asked whether the result stands: it is answered if so, and
  /// runs again if not.
  action check: bool = {
    nondet done = oneOf(settled)
    all {
      call' = if (done.ran.made.stands) Answered(done) else Waits,
      state' = state, changed' = changed, kept' = kept,
    }
  }

  action leave: bool = all {
    answered != Set(),
    call' = Waits,
    state' = state, changed' = changed, kept' = kept,
  }

  action step = {
    nondet key = oneOf(Keys)
    any { write(key), install, make, drop, run_, settle, check, leave }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/app-data.md#cache
  //# it is never older than what the function would return now
  /// A call is answered as if it had worked the result out by itself, on
  /// what there was at the one moment that it committed at.
  val exact: bool = answered.forall(done => and {
    done.ran.made.result == work(done.at),
    Own.forall(k => done.ran.own.get(k) == done.at.data.get(k)),
  })

  val safety: bool = exact

  // Witnesses: a simulation finds a state where each is false.

  /// None is answered while something that the result was made from is another.
  val neverMeanwhile: bool = answered.forall(done => work(state) == done.ran.made.result)
  /// None takes a result that is right no more.
  val neverStale: bool = running.forall(ran => ran.made.stands)
  /// None is answered by the second version.
  val neverSecond: bool = answered.forall(done => done.ran.app == 0)

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  val isAnswered: bool = answered != Set()

  /// It is answered with the result while nothing changes.
  run itIsTakenTest =
    init.then(make).then(run_).then(settle).then(check).expect(isAnswered and safety)

  /// A change of nothing that it was made from is not in the way.
  run aChangeElsewhereTest =
    init.then(make).then(write("z")).then(run_).then(settle).then(check)
      .expect(isAnswered and safety)

  /// A result that is right no more is found out, and the call runs again.
  run aStaleOneTest =
    init.then(make).then(write("y")).then(run_).then(settle).then(check)
      .expect(call == Waits)
      .then(make).then(run_).then(settle).then(check).expect(isAnswered and safety)

  /// So is a change between the run and the commit.
  run aChangeMeanwhileTest =
    init.then(make).then(run_).then(write("y")).then(settle).then(check)
      .expect(call == Waits)

  /// A change after the commit is found out too: nobody can tell that it was
  /// later.
  run aChangeAfterTheCommitTest =
    init.then(make).then(run_).then(settle).then(write("y")).then(check)
      .expect(call == Waits)

  /// What the call read by itself changes before it commits.
  run aChangeOfItsOwnTest =
    init.then(make).then(run_).then(write("z")).then(settle).expect(call == Waits)

  /// Another version of the app takes none of the one before.
  run anotherVersionTest =
    init.then(make).then(install).then(run_.fail())
}
