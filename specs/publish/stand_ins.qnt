// -*- mode: Bluespec; -*-

/// When a shard may erase what the app for a pull request kept.
///
/// A CI job puts versions of an app's stand-in for a pull request, such as
/// `shop-pr-12` for `shop`, which has data of its own. When the pull request
/// is closed the stand-in is uninstalled, and what it kept is erased; the same
/// when no job has put a version of it for `Lasts` ticks. An app that an
/// administrator uninstalls keeps its data, so the shards must tell the two
/// apart, and must never erase what an app in its own right keeps.
///
/// The meta shard records which apps a space has, and until when each stand-in
/// lasts. The node that leads a shard brings it in line with the records, by
/// its own replica of them, which may be `Lag` ticks behind, and by its own
/// clock, which may be `Skew` ticks off. So a node may believe in a stand-in
/// whose name an app in its own right has by now. Two rules keep it from doing
/// harm:
///
/// - a shard is told to erase what a stand-in kept only for `Erasing` ticks
///   after its end. After that it is told to uninstall it, no more;
/// - no app in its own right gets the name until `Taken` ticks after that end.
///
/// The model follows one name of one space, and one shard. The code is in
/// `crates/meta/src/apps/data/stand_ins.rs` and `crates/node/src/chores/install.rs`.
module standing {
  const Lasts: int
  const Erasing: int
  const Taken: int
  const Lag: int
  const Skew: int
  const MaxTime: int

  /// What has the name: an app in its own right, a stand-in, or none.
  type Holder = Own | Lent | Nothing
  /// Who has the name, and when the last stand-in's end is, or -1.
  type Record = { holder: Holder, until: int }

  var now: int
  /// The records as they stood at the end of each tick so far. The last is as
  /// they stand.
  var records: List[Record]
  /// Whose data the shard keeps under the name.
  var kept: Set[Holder]
  /// Ghost: whether data was erased while an app in its own right had the name.
  var harmed: bool

  def record: Record = records[now]

  action recorded(r: Record): bool = all {
    records' = records.replaceAt(now, r),
    now' = now, kept' = kept, harmed' = harmed,
  }

  action tick: bool = all {
    now < MaxTime,
    now' = now + 1,
    records' = records.append(record),
    kept' = kept, harmed' = harmed,
  }

  // ------------------------------------------------------------------
  // The meta shard
  // ------------------------------------------------------------------

  /// A job puts a version of the stand-in.
  action puts: bool = all {
    record.holder != Own,
    recorded({ holder: Lent, until: now + Lasts }),
  }

  /// A job closes it.
  action close: bool = all {
    record.holder == Lent,
    recorded({ holder: Nothing, until: if (record.until < now) record.until else now }),
  }

  /// An administrator installs an app of that name.
  action install: bool = all {
    record.until == -1 or record.until + Taken <= now,
    recorded({ holder: Own, until: -1 }),
  }

  /// One uninstalls whichever app has it.
  action uninstall: bool = all {
    record.holder != Nothing,
    recorded({ ...record, holder: Nothing }),
  }

  /// The records of a stand-in long gone are dropped with another job's call.
  action sweep: bool = all {
    record.until != -1,
    record.until + Taken <= now,
    recorded({ holder: Nothing, until: -1 }),
  }

  // ------------------------------------------------------------------
  // The shard
  // ------------------------------------------------------------------

  /// Whether a node whose clock says `clock` has the shard erase the data, by
  /// the records `r`.
  pure def erases(r: Record, clock: int): bool = and {
    r.until != -1,
    r.until <= clock or r.holder == Nothing,
    clock - r.until < Erasing,
  }

  /// A node whose replica is as of the tick `at` and whose clock says `clock`
  /// brings the shard in line.
  action chore(at: int, clock: int): bool = {
    val r = records[at]
    all {
      if (erases(r, clock)) all {
        kept' = Set(),
        harmed' = or { harmed, record.holder == Own },
      } else all {
        kept' = if (r.holder == Nothing) kept else kept.union(Set(r.holder)),
        harmed' = harmed,
      },
      now' = now, records' = records,
    }
  }

  action init: bool = all {
    now' = 0,
    records' = List({ holder: Nothing, until: -1 }),
    kept' = Set(),
    harmed' = false,
  }

  action step: bool = any {
    tick,
    puts,
    close,
    install,
    uninstall,
    sweep,
    nondet at = oneOf(records.indices().filter(at => now - at <= Lag))
    nondet off = oneOf((-Skew).to(Skew))
    chore(at, now + off),
  }

  /// What an app in its own right keeps is never erased.
  val safety: bool = not(harmed)

  /// Not so: an app in its own right may follow a stand-in that no shard
  /// erased in time. Reached by some runs, or the above says little.
  val noneFollowed: bool = not(kept == Set(Lent, Own))
}

/// A node is up to three ticks behind, and its clock one off.
module behind {
  import standing(
    Lasts = 3, Erasing = 2, Taken = 4, Lag = 3, Skew = 1, MaxTime = 12
  ).*

  run opened = init.then(puts).then(chore(0, 0)).expect(kept == Set(Lent))

  /// What the stand-in of a closed pull request kept goes.
  run closedTest =
    opened.then(close).then(chore(0, 0)).expect(safety and kept == Set())

  /// So does that of one no job came back to.
  run forgottenTest =
    opened.then(3.reps(_ => tick)).then(chore(3, 2)).expect(kept == Set(Lent))
      .then(chore(3, 3)).expect(safety and kept == Set())

  /// And of one an administrator uninstalls.
  run uninstalledTest =
    opened.then(uninstall).then(chore(0, 0)).expect(safety and kept == Set())

  /// Another version has it last as long again.
  run anotherTest =
    opened.then(2.reps(_ => tick)).then(puts).then(2.reps(_ => tick))
      .then(chore(4, 4)).expect(safety and kept == Set(Lent))

  /// What an app in its own right kept stays when it is uninstalled.
  run ownTest =
    init.then(install).then(chore(0, 0)).then(uninstall).then(chore(0, 0))
      .expect(safety and kept == Set(Own))

  run overOwnTest = init.then(install).then(puts.fail())

  run closesOwnTest = init.then(install).then(close.fail())

  /// The name is taken for as long as a node may still believe in the
  /// stand-in.
  run takenTest =
    opened.then(install.fail())

  run stillTakenTest =
    opened.then(close).then(3.reps(_ => tick)).then(install.fail())

  /// Then a node that is behind, and whose clock is too, does no harm.
  run lateTest =
    opened.then(close).then(4.reps(_ => tick)).then(install)
      .then(chore(4, 4)).then(chore(1, 3)).then(chore(3, 3))
      .expect(safety and kept.contains(Own))

  /// The record goes without a trace, and another pull request of that number,
  /// of another repository, may come.
  run sweptTest =
    opened.then(close).then(4.reps(_ => tick)).then(sweep).then(puts)
      .expect(safety and record.until == 7)

  run sweptEarlyTest =
    opened.then(close).then(3.reps(_ => tick)).then(sweep.fail())
}
