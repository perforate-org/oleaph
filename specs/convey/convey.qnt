// -*- mode: Bluespec; -*-

/// How the registry the global meta shard keeps (`specs/registry`) goes on
/// with a handover of keys between two BFT shards (`specs/handover`), when
/// it also records the splits that shards make as they follow it.
///
/// A split is made by the registry: it records the split, and the shard
/// makes it once it follows. A handover is made by the two shards, in a
/// transaction decided at the one that gives the keys away. Were each free
/// to go first, a shard could hand keys over in the epoch the registry has
/// already recorded a split of, and never make that split. So the registry
/// is asked first here too: it records a conveyance, which both
/// committees consent to, and until that is settled it records no split of
/// either shard, nor another conveyance.
///
/// The two shards hand the keys over only as a conveyance the registry
/// they follow records, in the epochs it names, and prepare it only until
/// the moment it names. The registry settles it by a proof of the state of
/// the giver alone:
///
/// - The giver's span is an epoch further: it gave the keys away, as
///   nothing else changes its span meanwhile. The registry records what
///   both shards hold then, though the taker may not have been told yet.
/// - The giver's clock is past the moment, its span is as it was, and it
///   holds no part of the handover prepared: it never will give them. The
///   registry drops the conveyance.
///
/// The model is at the level of whole commands:
///
/// - The registry is one sequence of versions, and each shard follows any
///   later one at any time (`Listed`). Each shard applies commands in one
///   order, so an action is atomic at one shard.
/// - What the committees consent to is left out: anything the registry
///   admits, once the shard has a replica, as they consent through its
///   blocks. So is what is staged, and the contents the parts
///   name, which `specs/handover` checks.
/// - Proofs are of the newest state of a shard. An older one proves the
///   same, as what is read off one stays so: a giver an epoch further
///   stays so, and one past the moment with nothing prepared does too.
/// - The moment passes once, at any time; clocks of different shards
///   differ, but only the giver's is asked.
module conveyances {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The keys: `1..MaxKey`. Shard 1 starts with those up to `Middle`,
  /// shard 2 with the rest.
  const MaxKey: int
  const Middle: int
  /// The most splits and conveyances recorded: a bound for the checker.
  const Bound: int

  pure val Keys: Set[int] = 1.to(MaxKey)
  /// The shards: the first two, and one for each split.
  pure val Shards: Set[int] = 1.to(2 + Bound)
  pure val Epochs: List[int] = range(0, 2 * Bound)

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// `keys` of shard `giver`, whose span is in epoch `gave`, to go to
  /// shard `taker`, whose span is in epoch `took`: the `serial`th.
  type Conveyance = {
    serial: int, keys: Set[int], giver: int, gave: int, taker: int, took: int,
  }

  /// What a shard holds, in which epoch.
  type Held = { keys: Set[int], epoch: int }

  /// What a version of the registry says: each shard's span, the splits
  /// by the shard and the epoch they split, with the first key of the new
  /// shard and its id, and the conveyances not settled yet.
  type Registry = {
    spans: int -> Held,
    splits: (int, int) -> (int, int),
    open: Set[Conveyance],
  }

  /// A shard's replica: what it holds, the version it follows, the
  /// conveyances it may take part in, and how far its part of each came:
  /// `prepared`, `committed` or `aborted`, or none.
  type Replica = {
    held: Held,
    version: int,
    allowed: Set[Conveyance],
    parts: int -> str,
  }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The registry at each version, from 0.
  var history: List[Registry]
  /// The shards that have a replica.
  var replicas: int -> Replica
  /// How many conveyances were recorded.
  var serials: int
  /// The conveyances whose moment passed at their giver.
  var passed: Set[int]

  def version: int = history.length() - 1
  def now: Registry = history[version]

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  pure def part(r: Replica, c: Conveyance): str =
    if (r.parts.keys().contains(c.serial)) r.parts.get(c.serial) else ""

  pure def withPart(r: Replica, c: Conveyance, stage: str): Replica =
    { ...r, parts: r.parts.put(c.serial, stage) }

  /// Whether a part of any conveyance is prepared at `r`.
  pure def locked(r: Replica): bool =
    r.parts.keys().exists(serial => r.parts.get(serial) == "prepared")

  /// Whether `r` records a conveyance of shard `s` not settled yet.
  pure def conveying(r: Registry, s: int): bool =
    r.open.exists(c => c.giver == s or c.taker == s)

  pure def give(h: Held, moved: Set[int]): Held =
    { keys: h.keys.exclude(moved), epoch: h.epoch + 1 }

  pure def take(h: Held, moved: Set[int]): Held =
    { keys: h.keys.union(moved), epoch: h.epoch + 1 }

  action registered(r: Registry): bool = all {
    version < 2 * Bound,
    history' = history.append(r),
    replicas' = replicas,
    passed' = passed,
  }

  action replaced(s: int, r: Replica): bool = all {
    replicas' = replicas.put(s, r),
    history' = history, serials' = serials, passed' = passed,
  }

  // ------------------------------------------------------------------
  // The registry
  // ------------------------------------------------------------------

  /// It records a split of shard `s` at `at` (`Mutation::Split`).
  action split(s: int, at: int): bool =
    val span = now.spans.get(s)
    val fresh = now.spans.keys().size() + 1
    val right = span.keys.filter(k => k >= at)
    val left = span.keys.exclude(right)
    all {
      replicas.keys().contains(s),
      now.splits.keys().size() < Bound,
      left != Set() and right != Set(),
      not(conveying(now, s)),
      registered({
        ...now,
        spans: now.spans
          .set(s, { keys: left, epoch: span.epoch + 1 })
          .put(fresh, { keys: right, epoch: span.epoch + 1 }),
        splits: now.splits.put((s, span.epoch), (at, fresh)),
      }),
      serials' = serials,
    }

  /// It records that shard `giver` is to hand `moved` to `taker`
  /// (`Mutation::Convey`).
  action convey(giver: int, taker: int, moved: Set[int]): bool =
    val from = now.spans.get(giver)
    val conveyance = {
      serial: serials + 1, keys: moved,
      giver: giver, gave: from.epoch, taker: taker, took: now.spans.get(taker).epoch,
    }
    all {
      serials < Bound,
      giver != taker,
      Set(giver, taker).subseteq(replicas.keys()),
      moved != Set() and moved.subseteq(from.keys) and moved != from.keys,
      not(conveying(now, giver)) and not(conveying(now, taker)),
      registered({ ...now, open: now.open.union(Set(conveyance)) }),
      serials' = serials + 1,
    }

  /// It settles `c` by the state of its giver (`Mutation::Settle`): one
  /// that gave the keys away.
  action settle(c: Conveyance): bool = all {
    now.open.contains(c),
    replicas.get(c.giver).held.epoch > c.gave,
    registered({
      ...now,
      spans: now.spans
        .setBy(c.giver, h => give(h, c.keys))
        .setBy(c.taker, h => take(h, c.keys)),
      open: now.open.exclude(Set(c)),
    }),
    serials' = serials,
  }

  /// Or one that never will.
  action drop(c: Conveyance): bool =
    val giver = replicas.get(c.giver)
    all {
      now.open.contains(c),
      passed.contains(c.serial),
      giver.held.epoch <= c.gave,
      part(giver, c) != "prepared",
      registered({ ...now, open: now.open.exclude(Set(c)) }),
      serials' = serials,
    }

  // ------------------------------------------------------------------
  // The shards
  // ------------------------------------------------------------------

  /// Shard `s` follows version `v` (`Ledger::list`): it makes the splits
  /// recorded of its span, earliest first, unless a part is prepared, and
  /// may take part in what conveyances of it the version holds open.
  action follow(s: int, v: int): bool =
    val r = history[v]
    val mine = replicas.get(s)
    val splits = r.splits.keys().exists(at => at._1 == s and at._2 >= mine.held.epoch)
    val after = Epochs.foldl(replicas, (acc, e) =>
      val held = acc.get(s).held
      if (held.epoch == e and r.splits.keys().contains((s, e)))
        val made = r.splits.get((s, e))
        val right = held.keys.filter(k => k >= made._1)
        acc
          .setBy(s, m => { ...m, held: { keys: held.keys.exclude(right), epoch: e + 1 } })
          .put(made._2, {
            held: { keys: right, epoch: e + 1 }, version: v, allowed: Set(), parts: Map(),
          })
      else acc)
    val allowed = r.open.filter(c => c.giver == s or c.taker == s)
    all {
      v > mine.version,
      not(splits and locked(mine)),
      replicas' = after.setBy(s, m => { ...m, version: v, allowed: allowed }),
      history' = history, serials' = serials, passed' = passed,
    }

  /// The giver, or the taker, of `c` prepares its part.
  action prepare(s: int, c: Conveyance): bool =
    val r = replicas.get(s)
    all {
      r.allowed.contains(c),
      part(r, c) == "",
      not(locked(r)),
      or {
        s == c.giver and r.held.epoch == c.gave and not(passed.contains(c.serial)),
        s == c.taker and r.held.epoch == c.took,
      },
      replaced(s, withPart(r, c, "prepared")),
    }

  /// The giver commits, as the taker proves its part prepared.
  action commit(c: Conveyance): bool =
    val r = replicas.get(c.giver)
    all {
      part(r, c) == "prepared",
      part(replicas.get(c.taker), c) == "prepared",
      replaced(c.giver, { ...withPart(r, c, "committed"), held: give(r.held, c.keys) }),
    }

  /// The giver aborts, whether it prepared or not.
  action abort(c: Conveyance): bool =
    val r = replicas.get(c.giver)
    all {
      part(r, c) != "committed",
      replaced(c.giver, withPart(r, c, "aborted")),
    }

  /// The giver forgets that it aborted, once the moment passed.
  action forget(c: Conveyance): bool =
    val r = replicas.get(c.giver)
    all {
      passed.contains(c.serial),
      part(r, c) == "aborted",
      replaced(c.giver, { ...r, parts: r.parts.keys().exclude(Set(c.serial)).mapBy(o => r.parts.get(o)) }),
    }

  /// The taker, which holds its part prepared, decides as the giver did.
  action tell(c: Conveyance): bool =
    val r = replicas.get(c.taker)
    val decided = part(replicas.get(c.giver), c)
    all {
      part(r, c) == "prepared",
      Set("committed", "aborted").contains(decided),
      val held = if (decided == "committed") take(r.held, c.keys) else r.held
      replaced(c.taker, { ...withPart(r, c, decided), held: held }),
    }

  /// The moment `c` names passes at its giver.
  action pass(c: Conveyance): bool = all {
    not(passed.contains(c.serial)),
    passed' = passed.union(Set(c.serial)),
    history' = history, replicas' = replicas, serials' = serials,
  }

  /// Every conveyance ever recorded.
  def conveyances: Set[Conveyance] =
    history.foldl(Set(), (acc, r) => acc.union(r.open))

  action init = all {
    history' = [{
      spans: Map(
        1 -> { keys: 1.to(Middle), epoch: 0 },
        2 -> { keys: (Middle + 1).to(MaxKey), epoch: 0 },
      ),
      splits: Map(),
      open: Set(),
    }],
    replicas' = Map(
      1 -> { held: { keys: 1.to(Middle), epoch: 0 }, version: 0, allowed: Set(), parts: Map() },
      2 -> { held: { keys: (Middle + 1).to(MaxKey), epoch: 0 }, version: 0, allowed: Set(), parts: Map() },
    ),
    serials' = 0,
    passed' = Set(),
  }

  action step = any {
    nondet s = now.spans.keys().oneOf()
    nondet at = Keys.oneOf()
    split(s, at),
    nondet giver = now.spans.keys().oneOf()
    nondet taker = now.spans.keys().oneOf()
    nondet moved = Keys.powerset().oneOf()
    convey(giver, taker, moved),
    nondet s = replicas.keys().oneOf()
    // Mostly the newest version.
    nondet v = Set(version, version - 1).filter(v => v >= 0).oneOf()
    follow(s, v),
    all {
      conveyances != Set(),
      nondet c = conveyances.oneOf()
      any {
        all { replicas.keys().contains(c.giver), any {
          settle(c), drop(c), prepare(c.giver, c), abort(c), forget(c), pass(c),
        } },
        all { replicas.keys().contains(c.taker), prepare(c.taker, c) },
        all { replicas.keys().contains(c.giver), replicas.keys().contains(c.taker), any {
          commit(c), tell(c),
        } },
      },
    },
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// No two shards hold one key, and one no shard holds is on its way: its
  /// giver gave it away, and its taker was not told yet.
  val held: bool = Keys.forall(k =>
    val holders = replicas.keys().filter(s => replicas.get(s).held.keys.contains(k))
    val onTheWay = conveyances.filter(c => and {
      c.keys.contains(k),
      replicas.keys().contains(c.giver) and part(replicas.get(c.giver), c) == "committed",
      part(replicas.get(c.taker), c) == "prepared",
    })
    holders.size() + onTheWay.size() == 1)

  /// The registry gives each key to one shard.
  val tiled: bool = Keys.forall(k =>
    now.spans.keys().filter(s => now.spans.get(s).keys.contains(k)).size() == 1)

  /// A shard that follows the newest version, which records no open
  /// conveyance of it, holds what the registry says once it holds no part
  /// prepared: it made every split recorded, and none is left that it
  /// cannot make.
  val inStep: bool = replicas.keys().forall(s =>
    val r = replicas.get(s)
    (r.version == version and not(conveying(now, s)) and not(locked(r))) implies
      r.held == now.spans.get(s))

  val safety: bool = held and tiled and inStep
}

/// Five keys and three splits and conveyances of each kind at most.
module k5b3 {
  import conveyances(MaxKey = 5, Middle = 3, Bound = 3).*

  val third = { serial: 1, keys: Set(3), giver: 1, gave: 0, taker: 2, took: 0 }

  /// The registry records a conveyance and both shards prepare it.
  run readyTest =
    init
      .then(convey(1, 2, Set(3)))
      .then(follow(1, 1))
      .then(follow(2, 1))
      .then(prepare(1, third))
      .then(prepare(2, third))
      .expect(safety)

  /// A key changes hands, and the registry records it before the taker is
  /// told; both shards split afterwards, in step with the registry.
  run conveyedTest =
    readyTest
      .then(commit(third))
      .expect(held and replicas.get(1).held.keys == Set(1, 2) and replicas.get(2).held.keys == Set(4, 5))
      .then(settle(third))
      .expect(now.spans.get(2) == { keys: Set(3, 4, 5), epoch: 1 })
      .then(split(2, 5))
      .then(tell(third))
      .then(follow(2, 3))
      .expect(replicas.get(2).held == { keys: Set(3, 4), epoch: 2 })
      .expect(replicas.get(3).held.keys == Set(5) and safety)

  /// Nothing splits either shard while the conveyance is open.
  run noSplitMeanwhileTest = readyTest.then(split(1, 2)).fail()
  run noSplitOfTheTakerTest = readyTest.then(split(2, 5)).fail()

  /// Nor is another conveyance of either recorded, whichever way it goes.
  run oneAtATimeTest = readyTest.then(convey(1, 2, Set(1))).fail()
  run oneAtATimeOfTheTakerTest = readyTest.then(convey(2, 1, Set(4))).fail()

  /// The giver commits only once the taker holds its part prepared.
  run commitTooEarlyTest =
    init
      .then(convey(1, 2, Set(3)))
      .then(follow(1, 1))
      .then(prepare(1, third))
      .then(commit(third))
      .fail()

  /// One that is given up on is dropped once its moment passed, and the
  /// shard splits again.
  run droppedTest =
    readyTest
      .then(pass(third))
      .then(abort(third))
      .then(drop(third))
      .then(split(1, 3))
      .then(tell(third))
      .then(follow(1, 3))
      .expect(replicas.get(1).held.keys == Set(1, 2) and replicas.get(3).held.keys == Set(3))
      .expect(safety)

  /// Not before its moment passed, nor while the giver may still commit.
  run dropTooEarlyTest = readyTest.then(abort(third)).then(drop(third)).fail()
  run dropWhilePreparedTest = readyTest.then(pass(third)).then(drop(third)).fail()

  /// Nor once the giver gave the keys away, however late it is settled.
  run dropAfterTheCommitTest =
    readyTest.then(commit(third)).then(pass(third)).then(drop(third)).fail()

  /// Nor is it settled before the giver committed.
  run settleTooEarlyTest = readyTest.then(settle(third)).fail()

  /// A shard that follows a stale version may prepare what was dropped,
  /// but never past its moment.
  run lateGiverTest =
    init
      .then(convey(1, 2, Set(3)))
      .then(pass(third))
      .then(drop(third))
      .then(follow(1, 1))
      .then(prepare(1, third))
      .fail()

  /// A part of the taker's prepared late is told that it is aborted, and
  /// only then does the taker split.
  run lateTakerTest =
    init
      .then(convey(1, 2, Set(3)))
      .then(pass(third))
      .then(drop(third))
      .then(follow(2, 1))
      .then(prepare(2, third))
      .then(split(2, 5))
      .then(abort(third))
      .then(tell(third))
      .then(follow(2, 3))
      .expect(replicas.get(2).held.keys == Set(4) and safety)

  run noSplitWhilePreparedTest =
    init
      .then(convey(1, 2, Set(3)))
      .then(pass(third))
      .then(drop(third))
      .then(follow(2, 1))
      .then(prepare(2, third))
      .then(split(2, 5))
      .then(follow(2, 3))
      .fail()
}
