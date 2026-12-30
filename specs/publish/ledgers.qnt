// -*- mode: Bluespec; -*-

/// When a shard erases what the app for a pull request kept, where the shard's
/// own ledger says which apps stand in for others.
///
/// `stand_ins.qnt` is of spaces whose shards go by the records of the meta
/// shard, which may be late. A Byzantine fault tolerant shard goes by its own
/// ledger, which is never late to itself. What it does to such an app comes in
/// the ledger's order, so a name is free as soon as nothing is left.
///
/// But a space may have several shards. Each is told of a version, of an end,
/// and of an administrator's installs for itself, so they may stand apart. Then
/// the keys of two may come together in one, or a shard may split in two:
///
/// - where an app in its own right has the name on either of two shards that
///   come together, it is one from then on;
/// - where both have the stand-in, it lasts as long as on the one where it
///   lasts longer.
///
/// The model follows one name on two shards, which come together and split. The
/// code is in `crates/replication/bft/src/replica/rules/apps/versions/publishing/stand_ins.rs`.
module ledgers {
  const Lasts: int
  const MaxTime: int

  /// What has the name: an app in its own right, a stand-in, or none.
  type Holder = Own | Lent | Nothing
  /// Who has the name, until when the stand-in lasts, or -1 where the ledger
  /// knows of none, and whose data is there.
  type Shard = { holder: Holder, until: int, kept: Set[Holder] }

  var now: int
  /// One, or two.
  var shards: List[Shard]
  /// Ghost: whether data was erased while an app in its own right had the name.
  var harmed: bool

  action becomes(i: int, s: Shard): bool = all {
    shards' = shards.replaceAt(i, s),
    now' = now, harmed' = harmed,
  }

  action tick: bool = all {
    now < MaxTime,
    now' = now + 1,
    shards' = shards, harmed' = harmed,
  }

  /// Whether the shard is to remove the stand-in with what it kept.
  pure def leaves(s: Shard, at: int): bool =
    s.until != -1 and (s.until <= at or s.holder == Nothing)

  // ------------------------------------------------------------------
  // What the ledger of a shard is told
  // ------------------------------------------------------------------

  /// A job puts a version of the stand-in.
  action puts(i: int): bool = {
    val s = shards[i]
    all {
      s.holder != Own,
      not(leaves(s, now)),
      becomes(i, { holder: Lent, until: now + Lasts, kept: s.kept.union(Set(Lent)) }),
    }
  }

  /// A job closes it.
  action close(i: int): bool = {
    val s = shards[i]
    all {
      s.until != -1,
      becomes(i, { ...s, until: if (s.until < now) s.until else now }),
    }
  }

  /// An administrator installs an app of that name.
  action install(i: int): bool = {
    val s = shards[i]
    all {
      s.until == -1,
      becomes(i, { ...s, holder: Own, kept: s.kept.union(Set(Own)) }),
    }
  }

  /// One uninstalls whichever app has it.
  action uninstall(i: int): bool = {
    val s = shards[i]
    all {
      s.holder != Nothing,
      becomes(i, { ...s, holder: Nothing }),
    }
  }

  // ------------------------------------------------------------------
  // What it does by itself
  // ------------------------------------------------------------------

  /// It removes the stand-in, and erases some of what is there, or the last.
  action clear(i: int, last: bool): bool = {
    val s = shards[i]
    all {
      leaves(s, now),
      shards' = shards.replaceAt(i,
        if (last) { holder: Nothing, until: -1, kept: Set() }
        else { ...s, holder: Nothing }),
      harmed' = or { harmed, s.holder == Own },
      now' = now,
    }
  }

  // ------------------------------------------------------------------
  // Shards that come together and split
  // ------------------------------------------------------------------

  /// Who has the name once the keys of `a` and `b` are together.
  pure def together(a: Shard, b: Shard): Shard = {
    val holder =
      if (a.holder == Own or b.holder == Own) Own
      else if (a.holder == Lent or b.holder == Lent) Lent
      else Nothing
    {
      holder: holder,
      until: if (holder == Own) -1 else if (a.until < b.until) b.until else a.until,
      kept: a.kept.union(b.kept),
    }
  }

  action join: bool = all {
    shards.length() == 2,
    shards' = List(together(shards[0], shards[1])),
    now' = now, harmed' = harmed,
  }

  action split: bool = all {
    shards.length() == 1,
    shards' = List(shards[0], shards[0]),
    now' = now, harmed' = harmed,
  }

  action init: bool = all {
    now' = 0,
    shards' = List(
      { holder: Nothing, until: -1, kept: Set() },
      { holder: Nothing, until: -1, kept: Set() }
    ),
    harmed' = false,
  }

  action step: bool = any {
    tick,
    join,
    split,
    nondet i = oneOf(shards.indices())
    nondet last = oneOf(Set(true, false))
    any {
      puts(i),
      close(i),
      install(i),
      uninstall(i),
      clear(i, last),
    },
  }

  /// What an app in its own right keeps is never erased.
  val spared: bool = not(harmed)

  /// Nor is there a name that is both.
  val told: bool = shards.select(s => s.holder == Own and s.until != -1).length() == 0

  /// What stays of a stand-in is always known to be one's, or an app in its own
  /// right has it.
  val known: bool = shards.select(s =>
    s.kept == Set(Lent) and s.until == -1 and s.holder != Own).length() == 0

  val safety: bool = spared and told and known

  /// Not so: a stand-in's data comes to an app in its own right, where shards
  /// stood apart. Reached by some runs, or the above says little.
  val noneMixed: bool = shards.select(s => s.kept == Set(Lent, Own)).length() == 0
}

module two {
  import ledgers(Lasts = 3, MaxTime = 8).*

  run opened = init.then(puts(0)).then(puts(1))

  /// What the stand-in of a closed pull request kept goes, batch after batch,
  /// and then the name is free.
  run closedTest =
    opened.then(close(0)).then(clear(0, false)).then(clear(0, true))
      .then(install(0)).expect(safety and shards[0].kept == Set(Own))

  /// The name is taken for as long as anything is left.
  run takenTest = opened.then(close(0)).then(clear(0, false)).then(install(0).fail())

  run lentTest = opened.then(install(0).fail())

  /// No version comes to one that is being removed.
  run leavingTest = opened.then(close(0)).then(puts(0).fail())

  /// One that no job came back to goes too, but not before.
  run lastsTest = opened.then(2.reps(_ => tick)).then(clear(0, true).fail())

  run forgottenTest =
    opened.then(3.reps(_ => tick)).then(clear(0, true))
      .expect(safety and shards[0].kept == Set())

  /// Another version has it last as long again.
  run anotherTest =
    opened.then(2.reps(_ => tick)).then(puts(0)).then(2.reps(_ => tick))
      .then(clear(0, true).fail())

  /// And one that an administrator uninstalls.
  run uninstalledTest =
    opened.then(uninstall(0)).then(clear(0, true)).expect(safety and shards[0].kept == Set())

  /// What an app in its own right kept stays when it is uninstalled.
  run ownTest =
    init.then(install(0)).then(uninstall(0)).then(clear(0, true).fail())

  run overOwnTest = init.then(install(0)).then(puts(0).fail())

  run closesOwnTest = init.then(install(0)).then(close(0).fail())

  /// One shard closed the pull request, and an administrator took the name
  /// there. The other had yet to hear of either.
  run apartTest =
    opened.then(close(0)).then(clear(0, true)).then(install(0)).then(join)
      .then(4.reps(_ => tick)).then(clear(0, true).fail())

  run apartTheOtherWayTest =
    opened.then(close(1)).then(clear(1, true)).then(install(1)).then(join)
      .then(4.reps(_ => tick)).then(clear(0, true).fail())

  /// One where it lasts longer has it last.
  run longerTest =
    opened.then(tick).then(puts(1)).then(join).expect(shards[0].until == 4)

  /// Each part of a shard that split erases what it has.
  run splitTest =
    opened.then(join).then(split).then(close(0)).then(close(1))
      .then(clear(0, true)).then(clear(1, true)).then(join)
      .expect(safety and shards[0].kept == Set())
}
