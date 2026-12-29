// -*- mode: Bluespec; -*-

/// Running the setup of an app once, when it is first installed.
///
/// The setup of an app writes its first data and starts its jobs. A key
/// beside the app's area, the mark, says that it did. The records of the app
/// in the meta shard say whether it runs.
///
/// It models `install` in `crates/node/src/chores/install.rs`,
/// `KvState::set_up` in `crates/storage/src/state/setup.rs` and
/// `apps::started` in `crates/meta/src/apps/data/starting.rs`.
///
/// The rules:
///
/// - An app that is installed is first `Starting`. No shard takes a call of
///   it then.
/// - The shard that holds the mark runs the setup as it applies the install,
///   unless the mark is set. What the setup writes, the mark and that the app
///   runs on this shard are one write. One that fails writes nothing.
/// - The leader of that shard reports what came of it. The app runs
///   everywhere once the meta shard hears of a success, and is gone once it
///   hears of a failure.
/// - The mark moves with the first key of the app's area, and stays when the
///   app is uninstalled.
///
/// Reports and records may come late, more than once and out of order. The
/// mark may move to another shard at any time.
module setup {
  /// How many times the records change, at most.
  const CHANGES: int

  pure val Shards: Set[str] = Set("first", "second")

  type Phase = Gone | Starting | Running

  type Records = { stamp: int, phase: Phase }

  type Mark = Unset | Done

  type Report = { stamp: int, worked: bool }

  var records: Records
  var shards: str -> Records
  /// The shard that holds the mark.
  var holder: str
  var mark: Mark
  var reports: Set[Report]
  /// What leaders read of the records, and may log late.
  var read: Set[Records]

  /// How often a setup wrote its data.
  var written: int
  /// Whether a call ran before one did.
  var early: bool

  action dataSame: bool = all { mark' = mark, written' = written }

  action init: bool = all {
    records' = { stamp: 0, phase: Gone },
    shards' = Shards.mapBy(s => { stamp: 0, phase: Gone }),
    holder' = "first", mark' = Unset, reports' = Set(), read' = Set(),
    written' = 0, early' = false,
  }

  /// The records change to `phase`.
  action record(phase: Phase): bool = all {
    records.stamp < CHANGES,
    records' = { stamp: records.stamp + 1, phase: phase },
    shards' = shards, holder' = holder, reports' = reports, read' = read,
    dataSame, early' = early,
  }

  action install: bool = all { records.phase == Gone, record(Starting) }

  action uninstall: bool = all { records.phase != Gone, record(Gone) }

  /// The meta shard hears `report`.
  action hear(report: Report): bool = all {
    reports.contains(report),
    records.phase == Starting,
    report.stamp == records.stamp,
    record(if (report.worked) Running else Gone),
  }

  action propose: bool = all {
    read' = read.union(Set(records)),
    records' = records, shards' = shards, holder' = holder, reports' = reports,
    dataSame, early' = early,
  }

  /// `s` logs what a leader read, now or long ago.
  action log(s: str, has: Records): bool = all {
    read.contains(has),
    has != shards.get(s),
    shards' = shards.put(s, has),
    records' = records, holder' = holder, reports' = reports, read' = read,
    dataSame, early' = early,
  }

  /// The mark goes to `s`.
  action give(s: str): bool = all {
    s != holder,
    holder' = s,
    records' = records, shards' = shards, reports' = reports, read' = read,
    dataSame, early' = early,
  }

  /// The holder of the mark starts the app: it runs the setup, unless the
  /// mark is set. The app runs there at once if that works. If not, its leader
  /// reports so.
  action runs(works: bool): bool = {
    val stamp = shards.get(holder).stamp
    all {
      shards.get(holder).phase == Starting,
      if (mark == Done or works) all {
        mark' = Done,
        written' = if (mark == Done) written else written + 1,
        shards' = shards.put(holder, { stamp: stamp, phase: Running }),
        reports' = reports,
      } else all {
        dataSame,
        shards' = shards,
        reports' = reports.union(Set({ stamp: stamp, worked: false })),
      },
      records' = records, holder' = holder, read' = read, early' = early,
    }
  }

  /// A leader of a shard where the app runs reports so.
  action report(s: str): bool = all {
    shards.get(s).phase == Running,
    reports' = reports.union(Set({ stamp: shards.get(s).stamp, worked: true })),
    records' = records, shards' = shards, holder' = holder, read' = read,
    dataSame, early' = early,
  }

  /// `s` runs a call of the app.
  action call(s: str): bool = all {
    shards.get(s).phase == Running,
    early' = (early or written == 0),
    records' = records, shards' = shards, holder' = holder, reports' = reports,
    read' = read, dataSame,
  }

  action step = {
    nondet s = Shards.oneOf()
    nondet works = Set(true, false).oneOf()
    any {
      install,
      uninstall,
      { nondet heard = reports.oneOf() hear(heard) },
      propose,
      { nondet has = read.oneOf() log(s, has) },
      give(s),
      runs(works),
      report(s),
      call(s),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// The setup writes its data once, however often the app is installed.
  val once: bool = written <= 1

  /// The mark says so.
  val marked: bool = (mark == Done) == (written == 1)

  /// No call of the app runs before.
  val ready: bool = not(early)

  /// An app whose setup did not succeed does not run.
  val refused: bool = records.phase == Running implies written == 1

  val safety: bool = and { once, marked, ready, refused }

  // Witnesses: a simulation finds a state where each is false.

  /// No setup succeeds after one that failed.
  val neverMended: bool = not(written == 1 and reports.exists(r => not(r.worked)))
  /// No app is installed again with its data.
  val neverAgain: bool = not(records.phase == Running and records.stamp >= 5)
  /// The mark does not leave the shard that ran the setup before it is
  /// heard of.
  val neverMoved: bool = not(and {
    mark == Done, records.phase == Starting, shards.get(holder).phase == Gone,
  })
}

module app {
  import setup(CHANGES = 7).*

  /// `s` takes the records of now.
  run hears(s: str): bool = propose.then(log(s, records))

  run anInstallTest =
    init
      .then(install).then(hears("first"))
      .then(runs(true)).then(report("first"))
      .then(hear({ stamp: 1, worked: true }))
      .then(hears("second")).then(call("second"))
      .expect(safety and written == 1)

  /// The app takes no call before its setup is done.
  run noCallBeforeTest =
    init.then(install).then(hears("first")).then(call("first")).fail()

  /// It takes some on the shard that did it before the others hear of it.
  run theHolderIsFirstTest =
    init
      .then(install).then(hears("first")).then(runs(true)).then(call("first"))
      .expect(safety and records.phase == Starting)

  /// A shard without the mark takes none until then.
  run theOthersWaitTest =
    init
      .then(install).then(hears("first")).then(hears("second"))
      .then(runs(true)).then(call("second"))
      .fail()

  /// One that fails is gone. The next try runs the setup again.
  run aFailureTest =
    init
      .then(install).then(hears("first"))
      .then(runs(false))
      .then(hear({ stamp: 1, worked: false }))
      .then(all { assert(records.phase == Gone and safety), install })
      .then(hears("first"))
      .then(runs(true))
      .expect(safety and written == 1)

  /// It may be tried again for the same install, as it wrote nothing.
  run aSecondTryTest =
    init
      .then(install).then(hears("first")).then(runs(false)).then(runs(true))
      .expect(safety and written == 1)

  /// What is heard of an install before says nothing of this one.
  run aLateReportTest =
    init
      .then(install).then(hears("first"))
      .then(runs(false))
      .then(uninstall)
      .then(install)
      .then(hear({ stamp: 1, worked: false }))
      .fail()

  /// Uninstalling an app keeps its data, and its mark: the setup does not run
  /// again.
  run anAppComesBackTest =
    init
      .then(install).then(hears("first"))
      .then(runs(true)).then(report("first"))
      .then(hear({ stamp: 1, worked: true }))
      .then(uninstall)
      .then(install).then(hears("first"))
      .then(runs(false)).then(report("first"))
      .then(hear({ stamp: 4, worked: true }))
      .expect(records.phase == Running and written == 1 and safety)

  /// Another shard that gets the mark does not run it again, and reports in
  /// place of the one that did.
  run theMarkMovesTest =
    init
      .then(install).then(hears("first")).then(runs(true))
      .then(give("second")).then(hears("second"))
      .then(runs(true)).then(report("second"))
      .then(hear({ stamp: 1, worked: true }))
      .expect(written == 1 and safety)

  /// Records from before that a leader logs late start the app again, and do
  /// not run its setup again.
  run lateRecordsTest =
    init
      .then(install).then(hears("first")).then(runs(true)).then(report("first"))
      .then(hear({ stamp: 1, worked: true }))
      .then(hears("first"))
      .then(log("first", { stamp: 1, phase: Starting }))
      .then(runs(true)).then(call("first"))
      .expect(written == 1 and safety)
}
