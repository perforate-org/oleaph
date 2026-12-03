// -*- mode: Bluespec; -*-

/// A move of a span of a crash fault tolerant shard's keys into
/// Byzantine fault tolerant shards, as a client carries it
/// (`crates/client/src/client/carry.rs`, `Client::carry`): it reads the
/// span at one version, locks it with a transaction prepared on the shard
/// it comes from that read all of it and deletes every key it read, and
/// readies the import of what it read in each shard that holds a part of
/// the span on the other side (`ImportStep::Ready`), as a part of that
/// transaction. It commits the transaction once every part is ready, or
/// aborts it once one is refused, and settles each ready part as the
/// transaction came out (`ImportStep::Settle`). A transaction whose
/// deadline passed is resolved, aborted, by whoever finds it
/// (`resolve_expired`). A span larger than one import is carried in
/// pieces, one after another, each a move of its own as modelled here,
/// over the keys of its piece. A copy (`Carriage::keeping`) into one
/// shard seals what it read without a lock, and leaves the source as it
/// is.
///
/// The model is at the level of one move and the shards' states:
///
/// - Each shard applies commands in one order (`specs/txn` for the
///   transaction, `specs/import` for the import, whose part readies here
///   in one step, and lands or not in another).
/// - The span is every key, `1..MaxKey`; key `k` lands in shard
///   `holder(k)` of `Shards`. The import replaces the span on the other
///   side. A value is the name of whoever wrote it.
/// - A prepared transaction that read the span aborts any write into it,
///   to a key there or a new one (`Locks::conflict`), and does not
///   prepare if a key of it changed since it read (`KvState::check`).
/// - Writers write and delete keys of the span at any time.
/// - The client may stop after any step; what it leaves ready stays so.
///
/// The property is that no write is lost and the move is all or none:
/// each key's last value is where it came from, or, once the move took
/// it away, where it went or ready to land there, and no part lands
/// unless the source let the span go.
module moves {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// Who writes the keys.
  const Writers: Set[str]
  /// The highest key.
  const MaxKey: int
  /// How many shards the span lands in on the other side.
  const Parts: int

  pure val Keys: Set[int] = 1.to(MaxKey)
  pure val Shards: Set[int] = 1.to(Parts)

  /// The shard key `k` lands in.
  pure def holder(k: int): int = (k - 1) % Parts + 1

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The crash fault tolerant shard's keys and who wrote each.
  var source: int -> str
  /// The Byzantine fault tolerant shards' keys, together, and who wrote
  /// each.
  var target: int -> str
  /// The source's version, and the one each key last changed at.
  var version: int
  var changed: int -> int
  /// How far the move got: `idle`, `read`, `frozen` (the transaction is
  /// prepared), `failed` (a part was refused), `decided`, or `done`.
  var stage: str
  /// The version it read at, and what it read.
  var readAt: int
  var parcels: int -> str
  /// Whether the transaction holds its lock: prepared and not decided.
  var locked: bool
  /// How the transaction came out: `""` while it has not, `commit`, or
  /// `abort`; `copied` for a copy, which needs none.
  var decided: str
  /// The shards that hold their part ready, waiting to be settled.
  var ready: Set[int]
  /// What became of the last step.
  var outcome: str
  /// Ghost: each key's last value, as its writers left it.
  var latest: int -> str

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  /// `m` without the keys `gone`.
  pure def without(m: int -> str, gone: Set[int]): int -> str =
    m.keys().exclude(gone).mapBy(k => m.get(k))

  /// The part of `m` that lands in shard `s`.
  pure def part(m: int -> str, s: int): int -> str =
    m.keys().filter(k => holder(k) == s).mapBy(k => m.get(k))

  /// `m` with the entries of `n` over its own.
  pure def over(m: int -> str, n: int -> str): int -> str =
    m.keys().union(n.keys()).mapBy(k => if (n.keys().contains(k)) n.get(k) else m.get(k))

  /// Everything as it was, but `outcome`.
  action unchanged(why: str): bool = all {
    source' = source,
    target' = target,
    version' = version,
    changed' = changed,
    stage' = stage,
    readAt' = readAt,
    parcels' = parcels,
    locked' = locked,
    decided' = decided,
    ready' = ready,
    outcome' = why,
    latest' = latest,
  }

  // ------------------------------------------------------------------
  // Writers
  // ------------------------------------------------------------------

  /// `w` writes key `k`, unless the lock holds it.
  action write(w: str, k: int): bool =
    if (locked) unchanged("locked")
    else all {
      source' = source.put(k, w),
      target' = target,
      version' = version + 1,
      changed' = changed.set(k, version + 1),
      stage' = stage,
      readAt' = readAt,
      parcels' = parcels,
      locked' = locked,
      decided' = decided,
      ready' = ready,
      outcome' = "written",
      latest' = latest.put(k, w),
    }

  /// A writer deletes key `k`, unless the lock holds it.
  action erase(k: int): bool =
    if (locked) unchanged("locked")
    else all {
      source' = without(source, Set(k)),
      target' = target,
      version' = version + 1,
      changed' = changed.set(k, version + 1),
      stage' = stage,
      readAt' = readAt,
      parcels' = parcels,
      locked' = locked,
      decided' = decided,
      ready' = ready,
      outcome' = "erased",
      latest' = without(latest, Set(k)),
    }

  // ------------------------------------------------------------------
  // The move
  // ------------------------------------------------------------------

  /// The client reads the span, at the source's version.
  action read: bool =
    if (stage != "idle") unchanged("busy")
    else all {
      source' = source,
      target' = target,
      version' = version,
      changed' = changed,
      stage' = "read",
      readAt' = version,
      parcels' = source,
      locked' = locked,
      decided' = decided,
      ready' = ready,
      outcome' = "read",
      latest' = latest,
    }

  /// The source prepares the transaction, unless a key changed since the
  /// client read: then the client may read again.
  action freeze: bool =
    if (stage != "read") unchanged("busy")
    else if (Keys.exists(k => changed.get(k) > readAt)) all {
      source' = source,
      target' = target,
      version' = version,
      changed' = changed,
      stage' = "idle",
      readAt' = readAt,
      parcels' = parcels,
      locked' = locked,
      decided' = decided,
      ready' = ready,
      outcome' = "unfrozen",
      latest' = latest,
    }
    else all {
      source' = source,
      target' = target,
      version' = version + 1,
      changed' = changed,
      stage' = "frozen",
      readAt' = readAt,
      parcels' = parcels,
      locked' = true,
      decided' = decided,
      ready' = ready,
      outcome' = "frozen",
      latest' = latest,
    }

  /// Shard `s` readies its part of the import of what the client read.
  action readyIn(s: int): bool =
    if (stage != "frozen" or ready.contains(s)) unchanged("busy")
    else all {
      source' = source,
      target' = target,
      version' = version,
      changed' = changed,
      stage' = stage,
      readAt' = readAt,
      parcels' = parcels,
      locked' = locked,
      decided' = decided,
      ready' = ready.union(Set(s)),
      outcome' = "ready",
      latest' = latest,
    }

  /// The client copies what it read into the one shard: it seals the
  /// import of it, with no lock, and the source keeps its keys.
  action copy: bool =
    if (stage != "read" or Parts != 1) unchanged("busy")
    else all {
      source' = source,
      target' = parcels,
      version' = version,
      changed' = changed,
      stage' = "done",
      readAt' = readAt,
      parcels' = parcels,
      locked' = locked,
      decided' = "copied",
      ready' = ready,
      outcome' = "copied",
      latest' = latest,
    }

  /// A shard refuses a step of its part, or it is dropped: the client
  /// readies no more.
  action drop: bool =
    if (stage != "frozen") unchanged("busy")
    else all {
      source' = source,
      target' = target,
      version' = version,
      changed' = changed,
      stage' = "failed",
      readAt' = readAt,
      parcels' = parcels,
      locked' = locked,
      decided' = decided,
      ready' = ready,
      outcome' = "failed",
      latest' = latest,
    }

  /// Once every part is ready, the client commits the transaction: the
  /// keys it read leave the source. One resolved before is not committed.
  action commit: bool =
    if (stage != "frozen" or ready != Shards) unchanged("busy")
    else if (not(locked)) all {
      source' = source,
      target' = target,
      version' = version,
      changed' = changed,
      stage' = "decided",
      readAt' = readAt,
      parcels' = parcels,
      locked' = locked,
      decided' = decided,
      ready' = ready,
      outcome' = "rolledBack",
      latest' = latest,
    }
    else all {
      source' = without(source, parcels.keys()),
      target' = target,
      version' = version + 1,
      changed' = parcels.keys().fold(changed, (c, k) => c.set(k, version + 1)),
      stage' = "decided",
      readAt' = readAt,
      parcels' = parcels,
      locked' = false,
      decided' = "commit",
      ready' = ready,
      outcome' = "cleared",
      latest' = latest,
    }

  /// Once a part failed, the client aborts the transaction: the keys
  /// stay.
  action abort: bool =
    if (stage != "failed") unchanged("busy")
    else all {
      source' = source,
      target' = target,
      version' = version,
      changed' = changed,
      stage' = "decided",
      readAt' = readAt,
      parcels' = parcels,
      locked' = false,
      decided' = "abort",
      ready' = ready,
      outcome' = "aborted",
      latest' = latest,
    }

  /// The client settles shard `s`'s ready part as the transaction came
  /// out: it lands only if the transaction committed.
  action settle(s: int): bool =
    if (stage != "decided" or not(ready.contains(s))) unchanged("busy")
    else all {
      source' = source,
      target' = if (decided == "commit") over(target, part(parcels, s)) else target,
      version' = version,
      changed' = changed,
      stage' = if (ready == Set(s)) "done" else stage,
      readAt' = readAt,
      parcels' = parcels,
      locked' = locked,
      decided' = decided,
      ready' = ready.exclude(Set(s)),
      outcome' = if (decided == "commit") "landed" else "dropped",
      latest' = latest,
    }

  /// The transaction's deadline passed, and whoever found it aborted it.
  action resolve: bool =
    if (not(locked)) unchanged("unlocked")
    else all {
      source' = source,
      target' = target,
      version' = version,
      changed' = changed,
      stage' = stage,
      readAt' = readAt,
      parcels' = parcels,
      locked' = false,
      decided' = "abort",
      ready' = ready,
      outcome' = "resolved",
      latest' = latest,
    }

  action init: bool = all {
    source' = Map(),
    target' = Map(),
    version' = 0,
    changed' = Keys.mapBy(_ => 0),
    stage' = "idle",
    readAt' = 0,
    parcels' = Map(),
    locked' = false,
    decided' = "",
    ready' = Set(),
    outcome' = "",
    latest' = Map(),
  }

  action step: bool = {
    nondet w = oneOf(Writers)
    nondet k = oneOf(Keys)
    nondet s = oneOf(Shards)
    any {
      write(w, k), erase(k), read, freeze, readyIn(s), copy, drop, commit, abort,
      settle(s), resolve,
    }
  }

  // ------------------------------------------------------------------
  // Invariants
  // ------------------------------------------------------------------

  /// Whether key `k`'s part waits, ready, to land.
  def pending(k: int): bool = decided == "commit" and ready.contains(holder(k))

  /// No write is lost: each key's last value is in the source, or, once
  /// the move took the key away, in the target, or ready to land there.
  val kept: bool = latest.keys().forall(k =>
    if (source.keys().contains(k)) source.get(k) == latest.get(k)
    else if (pending(k)) parcels.keys().contains(k) and parcels.get(k) == latest.get(k)
    else target.keys().contains(k) and target.get(k) == latest.get(k))

  /// The source holds no key the writers did not leave there.
  val nothingElse: bool = source.keys().forall(k =>
    latest.keys().contains(k) and latest.get(k) == source.get(k))

  /// While the lock holds, the span is as the client read it.
  val still: bool = locked implies source == parcels

  /// All or none: no part lands unless the transaction committed, and
  /// one that aborted lands none.
  val whole: bool = Set("", "abort").contains(decided) implies target == Map()

  val safety: bool = kept and nothingElse and still and whole
}

/// Two writers, two keys, each landing in a shard of its own.
module w2k2s2 {
  import moves(Writers = Set("a", "b"), MaxKey = 2, Parts = 2).*

  /// The keys move once each shard holds its part ready, nothing writes
  /// them while they move, and each part lands as it is settled.
  run aSpanMovesWholeTest =
    init
      .then(write("a", 1))
      .then(write("b", 2))
      .then(read)
      .then(freeze)
      .then(all { assert(outcome == "frozen"), write("a", 1) })
      .then(all { assert(outcome == "locked"), erase(2) })
      .then(all { assert(outcome == "locked"), readyIn(1) })
      .then(all { assert(outcome == "ready"), commit })
      .then(all { assert(outcome == "busy"), readyIn(2) })
      .then(commit)
      .then(all {
        assert(outcome == "cleared"),
        assert(source == Map()),
        assert(target == Map()),
        assert(safety),
        settle(2),
      })
      .then(all {
        assert(target == Map(2 -> "b")),
        assert(stage == "decided"),
        assert(safety),
        write("b", 1),
      })
      .then(settle(1))
      .then(all {
        assert(target == Map(1 -> "a", 2 -> "b")),
        assert(source == Map(1 -> "b")),
        assert(stage == "done"),
        assert(safety),
        resolve,
      })

  /// A key written after the client read is not locked: it reads again.
  run aChangeSinceTheReadStopsTheLockTest =
    init
      .then(write("a", 1))
      .then(read)
      .then(write("b", 2))
      .then(freeze)
      .then(all { assert(outcome == "unfrozen"), assert(not(locked)), read })
      .then(freeze)
      .then(all { assert(outcome == "frozen"), assert(safety), resolve })

  /// A part refused leaves the keys where they were, unlocked, and the
  /// part another shard readied lands nothing.
  run aRefusedPartLeavesTheKeysTest =
    init
      .then(write("a", 1))
      .then(write("b", 2))
      .then(read)
      .then(freeze)
      .then(readyIn(1))
      .then(drop)
      .then(abort)
      .then(all {
        assert(outcome == "aborted"),
        assert(source == Map(1 -> "a", 2 -> "b")),
        settle(1),
      })
      .then(all {
        assert(outcome == "dropped"),
        assert(target == Map()),
        assert(stage == "done"),
        write("b", 1),
      })
      .then(all { assert(outcome == "written"), assert(safety), resolve })

  /// A lock resolved before the commit keeps the keys in the source, and
  /// what was written there after, and lands no part.
  run aResolvedLockKeepsTheKeysTest =
    init
      .then(write("a", 1))
      .then(write("b", 2))
      .then(read)
      .then(freeze)
      .then(readyIn(1))
      .then(readyIn(2))
      .then(resolve)
      .then(write("b", 1))
      .then(commit)
      .then(all { assert(outcome == "rolledBack"), settle(1) })
      .then(settle(2))
      .then(all {
        assert(source == Map(1 -> "b", 2 -> "b")),
        assert(target == Map()),
        assert(stage == "done"),
        assert(safety),
        resolve,
      })
}

/// Two writers, two keys, landing in one shard.
module w2k2s1 {
  import moves(Writers = Set("a", "b"), MaxKey = 2, Parts = 1).*

  /// A copy lands what the client read and keeps the source as it is,
  /// written since.
  run aCopyKeepsTheSourceTest =
    init
      .then(write("a", 1))
      .then(read)
      .then(write("b", 1))
      .then(copy)
      .then(all {
        assert(outcome == "copied"),
        assert(not(locked)),
        assert(source == Map(1 -> "b")),
        assert(target == Map(1 -> "a")),
        assert(safety),
        copy,
      })
      .then(all { assert(outcome == "busy"), assert(safety), resolve })

  /// The one shard's part lands once settled.
  run aSpanMovesIntoOneShardTest =
    init
      .then(write("a", 1))
      .then(write("b", 2))
      .then(read)
      .then(freeze)
      .then(readyIn(1))
      .then(commit)
      .then(settle(1))
      .then(all {
        assert(target == Map(1 -> "a", 2 -> "b")),
        assert(source == Map()),
        assert(stage == "done"),
        assert(safety),
        resolve,
      })
}
