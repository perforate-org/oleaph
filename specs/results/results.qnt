// -*- mode: Bluespec; -*-

/// The results that a node keeps of an app's functions (`Cache`), and gives to
/// later calls until something that a function read changes.
///
/// A function reads the app's data and may ask for the result of another one.
/// Here `Inner` reads the key `a`, and `Outer` reads the key `b` and asks for
/// `Inner`. This spec checks that a call is never given anything but what the
/// function would come to on the very data that the call sees. It is about one
/// shard, and one replica of it, whose results are its own.
///
/// - A call sees one version of the data at one moment, which it settles as it
///   begins. The shard may apply more before the call asks for a result.
/// - A result notes the version and the moment it was computed at, and when the
///   first value goes that it was made from. It stands for calls that see no
///   less, and no moment past that.
/// - What a write touches is dropped in the step that applies it. So a result
///   that is kept stands for every version from its own up to the newest.
/// - A function computes for a while, and what it read may change meanwhile. The
///   shard remembers its last changes: a result is kept only if they go back to
///   its version, and none of them touches what it read.
/// - `Outer` notes what `Inner` came to, not what `Inner` read. Whoever asks for
///   `Outer` first asks for `Inner`, which may have to be computed again: if that
///   comes to the same, the result of `Outer` stands. So a write that `Inner`
///   makes nothing of costs `Outer` nothing.
/// - A replica that is sent a whole state, as it lagged behind, learns not what
///   changed. It drops all results, and remembers no change before.
/// - Results are kept apart by the version of the app that computed them.
/// - Any result may be dropped at any time, to make room.
///
/// A call that finds another at work on the same result may wait for it: all it
/// does then is look again, which is why no waiting is in here.
module results {
  /// The calls, each of which is made again and again.
  const Calls: Set[str]
  /// The most often the data changes, the last moment, and the most versions of
  /// the app installed after the first.
  const Changes: int
  const Moments: int
  const Installs: int

  type What = Inner | Outer

  /// A value, which is gone from the moment `ends` on.
  type Cell = { value: int, ends: int }

  /// What a call sees: a version of the data, a moment, and the version of
  /// the app that runs it.
  type Sees = { version: int, moment: int, app: int }

  type Kept = {
    what: What,
    app: int,
    value: int,
    // What `Inner` came to, for `Outer`.
    inner: int,
    version: int,
    moment: int,
    ends: int,
  }

  type Stage =
    | Away
    | Asks({ what: What, sees: Sees })
    | Computes({ what: What, sees: Sees })
    | Got({ what: What, sees: Sees, value: int })

  /// The data as of each version.
  var past: List[str -> Cell]
  /// The last changes, and the first version of which all are remembered.
  var recent: Set[{ version: int, key: str }]
  var from: int
  var now: int
  var installs: int
  var kept: Set[Kept]
  var stage: str -> Stage

  pure val Keys: Set[str] = Set("a", "b")
  pure val Whats: Set[What] = Set(Inner, Outer)
  pure val NEVER: int = 1000

  /// The digest of what was installed: the first version comes back.
  pure def digest(n: int): int = n % 2

  /// What a function reads itself.
  pure def reads(what: What): Set[str] = if (what == Inner) Set("a") else Set("b")

  val newest: int = past.length() - 1

  // ------------------------------------------------------------------
  // What functions come to
  // ------------------------------------------------------------------

  pure def live(cell: Cell, moment: int): int = if (moment < cell.ends) cell.value else 0

  /// What `Inner` comes to: the same for some values of `a`.
  def innerAt(s: Sees): int = (live(past[s.version].get("a"), s.moment) + s.app) / 2

  def truth(what: What, s: Sees): int =
    if (what == Inner) innerAt(s)
    else innerAt(s) * 10 + live(past[s.version].get("b"), s.moment)

  /// When the first value goes that `what` reads as of `s`.
  def endsOf(what: What, s: Sees): int = {
    val cells = reads(what).map(k => past[s.version].get(k)).filter(c => s.moment < c.ends)
    cells.fold(NEVER, (least, c) => if (c.ends < least) c.ends else least)
  }

  // ------------------------------------------------------------------
  // When a result stands
  // ------------------------------------------------------------------

  /// Whether `e` stands for a call that sees `s`, but for what `Inner` comes to.
  pure def stands(e: Kept, s: Sees): bool = and {
    e.app == s.app,
    e.version <= s.version,
    e.moment <= s.moment,
    s.moment < e.ends,
  }

  /// What a call that sees `s` is told that `Inner` came to: what is kept, or
  /// else what it comes to now.
  def inner(s: Sees): int = {
    val found = kept.filter(e => e.what == Inner and stands(e, s))
    found.fold(innerAt(s), (_, e) => e.value)
  }

  /// The results that a call that sees `s` may be given.
  def given(what: What, s: Sees): Set[Kept] = kept.filter(e => and {
    e.what == what,
    stands(e, s),
    what == Outer implies e.inner == inner(s),
  })

  /// Whether nothing changed that `what` read as of `s`, as far as is known.
  def unchanged(what: What, s: Sees): bool = and {
    from <= s.version + 1,
    not(recent.exists(c => c.version > s.version and reads(what).contains(c.key))),
  }

  // ------------------------------------------------------------------
  // The shard
  // ------------------------------------------------------------------

  action init = all {
    past' = [Keys.mapBy(_ => { value: 0, ends: NEVER })],
    recent' = Set(),
    from' = 1,
    now' = 0,
    installs' = 0,
    kept' = Set(),
    stage' = Calls.mapBy(_ => Away),
  }

  action shardSame = all {
    past' = past,
    recent' = recent,
    from' = from,
    now' = now,
    installs' = installs,
  }

  /// `key` is set to `cell`: what read it is dropped at once.
  action write(key: str, cell: Cell): bool = all {
    newest < Changes,
    past' = past.append(past[newest].set(key, cell)),
    recent' = recent.union(Set({ version: newest + 1, key: key })),
    from' = from,
    kept' = kept.filter(e => not(reads(e.what).contains(key))),
    now' = now,
    installs' = installs,
    stage' = stage,
  }

  /// The replica is sent a whole state in which `key` is `cell`.
  action receive(key: str, cell: Cell): bool = all {
    newest < Changes,
    past' = past.append(past[newest].set(key, cell)),
    recent' = Set(),
    from' = newest + 2,
    kept' = Set(),
    now' = now,
    installs' = installs,
    stage' = stage,
  }

  /// The oldest change is not remembered any more.
  action forget: bool = all {
    from <= newest,
    recent' = recent.filter(c => c.version > from),
    from' = from + 1,
    past' = past,
    now' = now,
    installs' = installs,
    kept' = kept,
    stage' = stage,
  }

  action tick: bool = all {
    now < Moments,
    now' = now + 1,
    past' = past,
    recent' = recent,
    from' = from,
    installs' = installs,
    kept' = kept,
    stage' = stage,
  }

  /// Another version of the app is installed. Calls that began run on.
  action install: bool = all {
    installs < Installs,
    installs' = installs + 1,
    past' = past,
    recent' = recent,
    from' = from,
    now' = now,
    kept' = kept,
    stage' = stage,
  }

  /// A result makes room.
  action drop(e: Kept): bool = all {
    kept' = kept.exclude(Set(e)),
    stage' = stage,
    shardSame,
  }

  // ------------------------------------------------------------------
  // The calls
  // ------------------------------------------------------------------

  /// `c` begins, and will ask for `what`.
  action begin(c: str, what: What): bool = all {
    or { stage.get(c) == Away, isGot(stage.get(c)) },
    stage' = stage.set(c, Asks({ what: what, sees: { version: newest, moment: now, app: digest(installs) } })),
    kept' = kept,
    shardSame,
  }

  pure def isGot(s: Stage): bool = match s {
    | Got(_) => true
    | _ => false
  }

  /// `c` is given what is kept.
  action take(c: str): bool = match stage.get(c) {
    | Asks(asked) => {
        nondet e = given(asked.what, asked.sees).oneOf()
        all {
          stage' = stage.set(c, Got({ what: asked.what, sees: asked.sees, value: e.value })),
          kept' = kept,
          shardSame,
        }
      }
    | _ => all { false, stage' = stage, kept' = kept, shardSame }
  }

  /// `c` finds nothing that it may be given, and has it computed.
  action compute(c: str): bool = match stage.get(c) {
    | Asks(asked) => all {
        given(asked.what, asked.sees) == Set(),
        stage' = stage.set(c, Computes(asked)),
        kept' = kept,
        shardSame,
      }
    | _ => all { false, stage' = stage, kept' = kept, shardSame }
  }

  /// What `c` had computed is there. It is kept for others if nothing that it
  /// was made from changed.
  action finish(c: str): bool = match stage.get(c) {
    | Computes(asked) => {
        val s = asked.sees
        val e = {
          what: asked.what,
          app: s.app,
          value: truth(asked.what, s),
          inner: if (asked.what == Outer) inner(s) else 0,
          version: s.version,
          moment: s.moment,
          ends: endsOf(asked.what, s),
        }
        all {
          stage' = stage.set(c, Got({ what: asked.what, sees: s, value: e.value })),
          kept' =
            if (unchanged(asked.what, s))
              kept.filter(o => not(o.what == e.what and o.app == e.app)).union(Set(e))
            else kept,
          shardSame,
        }
      }
    | _ => all { false, stage' = stage, kept' = kept, shardSame }
  }

  action step = {
    nondet c = Calls.oneOf()
    nondet what = Whats.oneOf()
    nondet key = Keys.oneOf()
    nondet value = 0.to(3).oneOf()
    nondet ends = 1.to(Moments).union(Set(NEVER)).oneOf()
    any {
      write(key, { value: value, ends: ends }),
      receive(key, { value: value, ends: ends }),
      forget,
      tick,
      install,
      all {
        kept != Set(),
        nondet e = kept.oneOf()
        drop(e),
      },
      begin(c, what),
      take(c),
      compute(c),
      finish(c),
    }
  }

  // ------------------------------------------------------------------
  // What holds
  // ------------------------------------------------------------------

  /// A call is given what the function comes to on what the call sees.
  //= docs/app-data.md#cache
  //# it is never older than what the function would return now
  val exact: bool = Calls.forall(c => match stage.get(c) {
    | Got(g) => g.value == truth(g.what, g.sees)
    | _ => true
  })

  /// Whatever is kept would be right for a call that began now.
  val current: bool = {
    val s = { version: newest, moment: now, app: digest(installs) }
    Whats.forall(what => given(what, s).forall(e => e.value == truth(what, s)))
  }

  val safety: bool = exact and current

  // Witnesses: states that some run has to reach.

  /// No call is given `Outer` as it was computed before `a` changed.
  val neverOutlives: bool = {
    val s = { version: newest, moment: now, app: digest(installs) }
    given(Outer, s).forall(e => past[e.version].get("a") == past[newest].get("a"))
  }
  /// No call asks for a result that was computed on newer data than it sees.
  val neverTooNew: bool = Calls.forall(c => match stage.get(c) {
    | Asks(asked) => kept.forall(e => not(e.what == asked.what and e.app == asked.sees.app and e.version > asked.sees.version))
    | _ => true
  })
  /// No result is computed from what changed meanwhile.
  val neverLate: bool = Calls.forall(c => match stage.get(c) {
    | Computes(asked) => unchanged(asked.what, asked.sees)
    | _ => true
  })
  /// No result is kept past its end.
  val neverEnds: bool = kept.forall(e => now < e.ends)
}

module two {
  import results(Calls = Set("one", "other"), Changes = 4, Moments = 2, Installs = 2).*

  pure def forever(value: int): Cell = { value: value, ends: NEVER }

  /// `c` asks for `what`, and has it computed.
  action computes(c: str, what: What): bool = begin(c, what).then(compute(c)).then(finish(c))

  /// `c` is given `value` for what it asked.
  def was(c: str, value: int): bool = match stage.get(c) {
    | Got(g) => g.value == value
    | _ => false
  }

  run keptIsGivenTest = init
    .then(write("a", forever(2))).then(computes("one", Inner))
    .then(begin("other", Inner)).then(take("other"))
    .expect(safety and was("other", 1))

  run aWriteDropsWhatReadItTest = init
    .then(computes("one", Inner)).then(write("a", forever(2)))
    .expect(safety and kept == Set())
    .then(computes("other", Inner)).expect(safety and was("other", 1))

  run outerStandsWhileInnerComesToTheSameTest = init
    .then(computes("one", Outer)).then(write("a", forever(1)))
    .then(begin("other", Outer)).then(take("other"))
    .expect(safety and was("other", 0))

  run outerFallsWithInnerTest = init
    .then(computes("one", Outer)).then(write("a", forever(2)))
    .expect(safety)
    .then(computes("other", Outer)).expect(safety and was("other", 10))

  run whatChangedMeanwhileIsNotKeptTest = init
    .then(begin("one", Inner)).then(compute("one")).then(write("a", forever(2)))
    .then(finish("one")).expect(safety and was("one", 0) and kept == Set())

  run whatMayHaveChangedIsNotKeptTest = init
    .then(begin("one", Inner)).then(compute("one")).then(write("a", forever(2))).then(forget)
    .then(finish("one")).expect(safety and kept == Set())

  run nothingOutlivesAStateSentTest = init
    .then(computes("one", Inner)).then(receive("a", forever(2)))
    .expect(safety and kept == Set())

  run whatIsComputedAsAStateIsSentIsNotKeptTest = init
    .then(begin("one", Inner)).then(compute("one")).then(receive("a", forever(2)))
    .then(finish("one")).expect(safety and kept == Set())

  run aCallThatSeesOlderDataComputesTest = init
    .then(begin("one", Inner)).then(write("a", forever(2))).then(computes("other", Inner))
    .then(compute("one")).then(finish("one"))
    .expect(safety and was("one", 0) and was("other", 1))

  run aResultGoesWithWhatItWasMadeFromTest = init
    .then(write("a", { value: 2, ends: 1 })).then(computes("one", Inner)).then(tick)
    .expect(safety).then(computes("other", Inner))
    .expect(safety and was("one", 1) and was("other", 0))

  run aCallOfAnEarlierMomentComputesTest = init
    .then(write("a", { value: 2, ends: 1 })).then(begin("one", Inner)).then(tick)
    .then(computes("other", Inner)).then(compute("one")).then(finish("one"))
    .expect(safety and was("one", 1) and was("other", 0))

  run versionsOfTheAppAreApartTest = init
    .then(write("a", forever(1))).then(computes("one", Inner)).then(install)
    .expect(safety).then(computes("other", Inner))
    .expect(safety and was("one", 0) and was("other", 1) and kept.size() == 2)
    .then(install).then(begin("other", Inner)).then(take("other"))
    .expect(safety and was("other", 0))
}
