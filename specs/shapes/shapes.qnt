// -*- mode: Bluespec; -*-

/// Changing the format of the data an app keeps, while the app runs.
///
/// This is a design: the code does not do it yet. A version of an app
/// reads and writes some formats, which have numbers. Each value says which
/// one it is in. The records of the app in the meta shard name the version
/// that runs, a candidate that runs beside it for some people, and the one
/// format that both write.
///
/// The rules:
///
/// - The records keep the formats that may be in the data. A version may run
///   only if it reads all of those.
/// - A version runs at first with the format that was written before it. The
///   records change that format once every key is in a shard that runs only that
///   version: the last candidate is gone there too.
/// - A version that cannot write the format of before changes it at once.
///   No version may be a candidate that way. Until a shard has the records
///   of that, its app may meet a value that it cannot read, and says so.
/// - When a shard learns of a change of the format, it notes all of its keys
///   as not looked at. It then takes them one by one, and rewrites each value
///   that is in another format.
/// - The formats of before leave the records once the shards that looked at
///   all of their keys cover every key.
/// - Each change of the records has a stamp. A shard takes only newer ones,
///   and takes in keys only from a shard whose stamp is not newer than its
///   own. Those keys count as not looked at.
/// - A shard refuses a value from another shard's call that is not in the
///   format it writes itself. A key with a value of a transaction that is not
///   decided is not looked at before that is.
///
/// A key's stamp never falls, and nothing puts an old format back without
/// a newer stamp. So what a shard once reported stays true, and it does not
/// matter how late a report comes: the meta shard here reads any report that
/// was ever made.
module shapes {
  const Versions: Set[str]
  /// The formats that a version reads, and those that it can write.
  const Reads: str -> Set[int]
  const Writes: str -> Set[int]
  /// The version at first.
  const First: str
  /// How many times the records change, at most.
  const CHANGES: int

  pure val Keys: Set[str] = Set("a", "b")
  pure val Shards: Set[str] = Set("first", "second")
  pure val NONE: str = ""

  /// The records of an app that a shard learns. `changed` is the stamp of
  /// the last change of the format.
  type Records = {
    stamp: int, live: str, candidate: str, format: int, changed: int,
  }

  /// `left` are the keys it has yet to look at.
  type Shard = {
    has: Records, holds: Set[str], left: Set[str],
  }

  type Report = { stamp: int, changed: int, holds: Set[str], done: bool }

  /// The records in the meta shard, with what only it needs: the formats
  /// that may be in the data, the stamp since which only the live version
  /// runs, and that of the last change of format with a version that
  /// could not write the one before.
  var records: Records
  var present: Set[int]
  var since: int
  var leapt: int
  /// Every report that a shard made.
  var reports: Set[Report]
  /// What leaders read of the records, and may log late.
  var read: Set[Records]
  var shards: str -> Shard
  /// The format of the value of each key, and of the value that a
  /// transaction staged there, 0 for none.
  var data: str -> int
  var staged: str -> int

  def running(has: Records): Set[str] =
    if (has.candidate == NONE) Set(has.live) else Set(has.live, has.candidate)

  /// A shard without keys runs no calls.
  def idle(s: str): bool = shards.get(s).holds == Set()

  /// The keys that the shards of these reports hold.
  def covered(these: Set[Report]): Set[str] = these.map(r => r.holds).flatten()

  /// Every key is in a shard that runs only the live version.
  val everywhere: bool = Keys.subseteq(covered(reports.filter(r => r.stamp >= since)))

  /// No value is left in a format other than that of the records.
  val rewritten: bool =
    Keys.subseteq(covered(reports.filter(r => r.done and r.changed == records.changed)))

  action dataSame: bool = all { data' = data, staged' = staged }
  action metaSame: bool = all {
    records' = records, present' = present, since' = since, leapt' = leapt,
  }

  // ------------------------------------------------------------------
  // The meta shard
  // ------------------------------------------------------------------

  action begin: bool =
    val format = Writes.get(First).fold(0, (most, f) => if (f > most) f else most)
    val has = { stamp: 1, live: First, candidate: NONE, format: format, changed: 1 }
    all {
      records' = has, present' = Set(format), since' = 1, leapt' = 0,
      reports' = Set(), read' = Set(),
      shards' = Map("first" -> { has: has, holds: Keys, left: Set() }),
      data' = Keys.mapBy(k => format), staged' = Keys.mapBy(k => 0),
    }

  /// The records change to `after`.
  action record(after: Records): bool = all {
    records.stamp < CHANGES,
    records' = { ...after, stamp: records.stamp + 1 },
    reports' = reports, read' = read, shards' = shards, dataSame,
  }

  def runs(version: str): bool = present.subseteq(Reads.get(version))

  /// `version` runs for everyone from here on, whichever ran before.
  action deploy(version: str): bool = all {
    runs(version),
    version != records.live,
    records.candidate == NONE,
    Writes.get(version).contains(records.format),
    record({ ...records, live: version }),
    present' = present, since' = records.stamp + 1, leapt' = leapt,
  }

  /// The same for one that cannot write the format of now.
  action leap(version: str): bool =
    val format = Writes.get(version).fold(0, (most, f) => if (f > most) f else most)
    val stamp = records.stamp + 1
    all {
      runs(version),
      records.candidate == NONE,
      not(Writes.get(version).contains(records.format)),
      Reads.get(version).contains(format),
      record({ ...records, live: version, format: format, changed: stamp }),
      present' = present.union(Set(format)), since' = stamp, leapt' = stamp,
    }

  /// `version` runs for some, beside the live one.
  action start(version: str): bool = all {
    runs(version),
    version != records.live,
    records.candidate == NONE,
    Writes.get(version).contains(records.format),
    record({ ...records, candidate: version }),
    present' = present, since' = since, leapt' = leapt,
  }

  /// The candidate becomes the live version, or goes.
  action finish: bool = all {
    records.candidate != NONE,
    record({ ...records, live: records.candidate, candidate: NONE }),
    present' = present, since' = records.stamp + 1, leapt' = leapt,
  }
  action withdraw: bool = all {
    records.candidate != NONE,
    record({ ...records, candidate: NONE }),
    present' = present, since' = records.stamp + 1, leapt' = leapt,
  }

  /// The app writes `format` from here on: the newest, or an older one so
  /// that a version of before can run again.
  action switch(format: int): bool = all {
    records.candidate == NONE,
    format != records.format,
    Writes.get(records.live).contains(format),
    everywhere,
    record({ ...records, format: format, changed: records.stamp + 1 }),
    present' = present.union(Set(format)), since' = since, leapt' = leapt,
  }

  /// The formats of before leave the records.
  action forget: bool = all {
    present != Set(records.format),
    rewritten,
    present' = Set(records.format),
    records' = records, since' = since, leapt' = leapt,
    reports' = reports, read' = read, shards' = shards, dataSame,
  }

  // ------------------------------------------------------------------
  // The shards
  // ------------------------------------------------------------------

  /// A leader reads the records, and is slow to log what they say.
  action propose: bool = all {
    read' = read.union(Set(records)),
    metaSame, reports' = reports, shards' = shards, dataSame,
  }

  /// `s` logs them, if they are newer than what it has.
  action log(s: str, has: Records): bool = all {
    shards.keys().contains(s),
    read.contains(has),
    val shard = shards.get(s)
    all {
      has.stamp > shard.has.stamp,
      shards' = shards.put(s, {
        ...shard,
        has: has,
        left: if (has.changed > shard.has.changed) shard.holds else shard.left,
      }),
    },
    metaSame, reports' = reports, read' = read, dataSame,
  }

  /// The key `k` goes from `s` to `t`: in a split, `t` begins with what `s`
  /// knows.
  action give(s: str, t: str, k: str): bool = all {
    s != t,
    shards.keys().contains(s),
    val from = shards.get(s)
    val into = if (shards.keys().contains(t)) shards.get(t)
      else { ...from, holds: Set(), left: Set() }
    all {
      from.holds.contains(k),
      into.has.stamp >= from.has.stamp,
      shards' = shards
        .put(s, { ...from, holds: from.holds.exclude(Set(k)), left: from.left.exclude(Set(k)) })
        .put(t, { ...into, holds: into.holds.union(Set(k)), left: into.left.union(Set(k)) }),
    },
    metaSame, reports' = reports, read' = read, dataSame,
  }

  action report(s: str): bool = all {
    shards.keys().contains(s),
    val shard = shards.get(s)
    reports' = reports.union(Set({
      stamp: shard.has.stamp, changed: shard.has.changed,
      holds: shard.holds, done: shard.left == Set(),
    })),
    metaSame, read' = read, shards' = shards, dataSame,
  }

  /// A call that `c` runs writes `k`, which `s` holds: at once if that is
  /// `c`, else in a transaction.
  action write(c: str, s: str, k: str): bool = all {
    shards.keys().contains(c),
    not(idle(c)),
    shards.keys().contains(s),
    shards.get(s).holds.contains(k),
    staged.get(k) == 0,
    val format = shards.get(c).has.format
    all {
      format == shards.get(s).has.format,
      data' = if (c == s) data.put(k, format) else data,
      staged' = if (c == s) staged else staged.put(k, format),
    },
    metaSame, reports' = reports, read' = read, shards' = shards,
  }

  /// The transaction that wrote `k` commits, or not.
  action decide(k: str, commits: bool): bool = all {
    staged.get(k) != 0,
    data' = if (commits) data.put(k, staged.get(k)) else data,
    staged' = staged.put(k, 0),
    metaSame, reports' = reports, read' = read, shards' = shards,
  }

  /// `s` looks at `k`.
  action look(s: str, k: str): bool = all {
    shards.keys().contains(s),
    val shard = shards.get(s)
    all {
      shard.left.contains(k),
      staged.get(k) == 0,
      data' = data.put(k, shard.has.format),
      shards' = shards.put(s, { ...shard, left: shard.left.exclude(Set(k)) }),
    },
    staged' = staged,
    metaSame, reports' = reports, read' = read,
  }

  action init = begin

  action step = {
    nondet version = Versions.oneOf()
    nondet format = Writes.get(version).oneOf()
    nondet s = Shards.oneOf()
    nondet t = Shards.oneOf()
    nondet k = Keys.oneOf()
    nondet commits = Set(true, false).oneOf()
    any {
      deploy(version),
      leap(version),
      start(version),
      finish,
      withdraw,
      switch(format),
      forget,
      propose,
      { nondet has = read.oneOf() log(s, has) },
      give(s, t, k),
      report(s),
      write(s, t, k),
      decide(k, commits),
      look(s, k),
    }
  }

  /// Runs of `step` in which the shards hurry, so that a random one often
  /// comes to the end of a change.
  action hurry = {
    nondet version = Versions.oneOf()
    nondet format = Writes.get(version).oneOf()
    nondet s = shards.keys().oneOf()
    nondet t = Shards.oneOf()
    nondet k = Keys.oneOf()
    nondet commits = Set(true, false).oneOf()
    // The records change in few steps of many.
    nondet turn = 1.to(12).oneOf()
    if (turn == 1) any { deploy(version), leap(version), start(version), finish, withdraw, stay }
    else if (turn == 2) any { switch(format), stay }
    else if (turn == 3) any { give(s, t, k), stay }
    else if (turn <= 5) any { write(s, t, k), stay }
    else any {
      forget,
      all { not(read.contains(records)), propose },
      log(s, records),
      report(s),
      decide(k, commits),
      look(s, k),
    }
  }

  action stay: bool = all {
    metaSame, reports' = reports, read' = read, shards' = shards, dataSame,
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// The formats that are there, values not decided included.
  val there: Set[int] =
    Keys.map(k => data.get(k)).union(Keys.map(k => staged.get(k))).exclude(Set(0))

  /// The records know every format that is there: when they name only one, no
  /// value of before is left.
  val known: bool = there.subseteq(present)

  /// What runs on any shard reads every value on any. Only a shard that has
  /// yet to hear of a version that cannot write the format of before may
  /// meet others.
  val readable: bool = shards.keys().forall(s => {
    val has = shards.get(s).has
    or {
      idle(s),
      has.stamp < leapt,
      running(has).forall(v => there.subseteq(Reads.get(v))),
    }
  })

  /// The version of the records may start on any shard at any time.
  val startable: bool =
    running(records).forall(v => and {
      present.subseteq(Reads.get(v)),
      Writes.get(v).contains(records.format),
    })

  /// A candidate can go at any time, back to the live version.
  val revocable: bool = records.candidate != NONE implies there.subseteq(Reads.get(records.live))

  val safety: bool = and { known, readable, startable, revocable }

  // Witnesses: a simulation finds a state where each is false.

  /// No change of format ends.
  val neverRewritten: bool = not(present == Set(2) and leapt == 0)
  /// None ends that went back to the format of before.
  val neverBack: bool = not(present == Set(1) and records.changed > 1)
  /// None ends with two shards.
  val neverApart: bool = not(and {
    present == Set(2),
    leapt == 0,
    shards.keys().forall(s => shards.get(s).holds != Set()),
    shards.keys() == Shards,
  })
  /// No version runs that dropped the first format.
  val neverDropped: bool = not(records.live == "three")
  /// No shard meets a value it cannot read.
  val neverMet: bool = shards.keys().forall(s =>
    idle(s) or running(shards.get(s).has).forall(v => there.subseteq(Reads.get(v))))
}

/// The versions: `one` knows the first format only. `two` reads both and
/// can write both. `rash` is `two` without the way back. `three` dropped the
/// first format.
module app {
  import shapes(
    Versions = Set("one", "two", "rash", "three"),
    Reads = Map("one" -> Set(1), "two" -> Set(1, 2), "rash" -> Set(1, 2), "three" -> Set(2, 3)),
    Writes = Map("one" -> Set(1), "two" -> Set(1, 2), "rash" -> Set(2), "three" -> Set(2, 3)),
    First = "one", CHANGES = 9).*

  /// `s` takes the records of now, and says so.
  run hears(s: str): bool = propose.then(log(s, records)).then(report(s))
  /// `s` looks at `k`, the last it had left, and says so.
  run looks(s: str, k: str): bool = look(s, k).then(report(s))
  /// `two` runs on the first shard, and writes the second format there.
  run changed: bool =
    begin
      .then(deploy("two")).then(hears("first"))
      .then(switch(2)).then(hears("first"))

  /// One release changes the format, and the next drops the old one.
  run aChangeEndsTest =
    changed
      .then(look("first", "a"))
      .then(looks("first", "b"))
      .then(forget)
      .then(deploy("three"))
      .then(hears("first"))
      .expect(safety and there == Set(2))

  /// Not before the values of before are rewritten.
  run anUnfinishedChangeKeepsTheOldFormatTest =
    changed.then(looks("first", "a")).then(deploy("three")).fail()

  /// While a version spreads, it writes the format of before, so the last
  /// one runs again at once.
  run aCandidateGoesAtOnceTest =
    begin
      .then(start("two")).then(hears("first")).then(write("first", "first", "a"))
      .then(withdraw)
      .expect(safety and there == Set(1))

  /// The format waits for the last shard.
  run aShardOfBeforeHoldsTheSwitchTest =
    begin
      .then(give("first", "second", "b"))
      .then(deploy("two")).then(hears("first"))
      .then(report("second"))
      .then(switch(2))
      .fail()

  /// And for the candidate to go, or to be the live version.
  run aCandidateHoldsTheSwitchTest =
    begin
      .then(deploy("two")).then(hears("first"))
      .then(start("one")).then(hears("first"))
      .then(switch(2))
      .fail()

  /// So does one that is gone, but not on every shard.
  run aLostCandidateHoldsTheSwitchTest =
    begin
      .then(deploy("two")).then(hears("first"))
      .then(start("one")).then(hears("first"))
      .then(withdraw)
      .then(switch(2))
      .fail()

  /// After the change, the version of before waits until all is written
  /// back.
  run theWayBackTest =
    changed
      .then(looks("first", "a"))
      .then(all { assert(not(runs("one"))), switch(1) })
      .then(hears("first"))
      .then(look("first", "a"))
      .then(looks("first", "b"))
      .then(forget)
      .then(deploy("one"))
      .then(hears("first"))
      .expect(safety and there == Set(1))

  /// What the version of before then writes is rewritten in the next change.
  run aSecondChangeTest =
    changed
      .then(look("first", "a")).then(looks("first", "b")).then(forget)
      .then(switch(1)).then(hears("first"))
      .then(look("first", "a")).then(looks("first", "b")).then(forget)
      .then(switch(2)).then(hears("first"))
      .then(forget)
      .fail()

  /// A candidate has a way back.
  run aRashCandidateTest = begin.then(start("rash")).fail()

  /// A version without one runs for all at once, and there is no return.
  run aLeapTest =
    begin
      .then(leap("rash")).then(hears("first")).then(write("first", "first", "a"))
      .then(all { assert(safety), deploy("one") })
      .fail()

  /// A transaction that began before the change holds its key back.
  run aTransactionHoldsItsKeyTest =
    begin
      .then(give("first", "second", "b"))
      .then(deploy("two")).then(hears("first"))
      .then(log("second", records)).then(report("second"))
      .then(write("second", "first", "a"))
      .then(switch(2)).then(hears("first"))
      .then(look("first", "a"))
      .fail()

  /// One that a shard of before runs is refused after it.
  run aCallOfBeforeIsRefusedTest =
    begin
      .then(give("first", "second", "b"))
      .then(deploy("two")).then(hears("first"))
      .then(log("second", records)).then(report("second"))
      .then(switch(2)).then(hears("first"))
      .then(looks("first", "a"))
      .then(write("second", "first", "a"))
      .fail()

  /// Keys do not go to a shard of before.
  run keysGoToNoShardOfBeforeTest =
    begin
      .then(give("first", "second", "b"))
      .then(deploy("two")).then(hears("first"))
      .then(give("first", "second", "a"))
      .fail()

  /// Keys that come from one are looked at.
  run keysOfAShardOfBeforeTest =
    begin
      .then(give("first", "second", "b"))
      .then(deploy("two")).then(hears("first"))
      .then(log("second", records)).then(report("second"))
      .then(switch(2)).then(hears("first"))
      .then(looks("first", "a"))
      .then(give("second", "first", "b"))
      .then(report("first"))
      .then(forget)
      .fail()

  /// What a leader logs late changes nothing.
  run lateRecordsTest =
    begin
      .then(propose)
      .then(deploy("two")).then(hears("first"))
      .then(log("first", { stamp: 1, live: "one", candidate: NONE, format: 1, changed: 1 }))
      .fail()
}
