// -*- mode: Bluespec; -*-

/// A move of a span of a crash fault tolerant shard's keys into a
/// Byzantine fault tolerant shard, as a client carries it
/// (`crates/client/src/client/carry.rs`, `Client::carry`): it reads the
/// span at one version, locks it with a transaction prepared on the shard
/// it comes from that read all of it and deletes every key it read,
/// imports what it read, and commits the transaction once the import is
/// sealed, or aborts it if not. A transaction whose deadline passed is
/// resolved, aborted, by whoever finds it (`resolve_expired`). A span
/// larger than one import is carried in pieces, one after another, each
/// a move of its own as modelled here, over the keys of its piece. A
/// copy (`Carriage::keeping`) seals what it read without a lock, and
/// leaves the source as it is.
///
/// The model is at the level of one move and the two shards' states:
///
/// - Each shard applies commands in one order (`specs/txn` for the
///   transaction, `specs/import` for the import, which lands here whole
///   in one step or not at all).
/// - The span is every key, `1..MaxKey`; the import replaces the span on
///   the other side. A value is the name of whoever wrote it.
/// - A prepared transaction that read the span aborts any write into it,
///   to a key there or a new one (`Locks::conflict`), and does not
///   prepare if a key of it changed since it read (`KvState::check`).
/// - Writers write and delete keys of the span at any time.
///
/// The property is that no write is lost: each key's last value is where
/// it came from, or, once the move took it away, where it went.
module moves {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// Who writes the keys.
  const Writers: Set[str]
  /// The highest key.
  const MaxKey: int

  pure val Keys: Set[int] = 1.to(MaxKey)

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The crash fault tolerant shard's keys and who wrote each.
  var source: int -> str
  /// The Byzantine fault tolerant shard's keys and who wrote each.
  var target: int -> str
  /// The source's version, and the one each key last changed at.
  var version: int
  var changed: int -> int
  /// How far the move got: `idle`, `read`, `frozen` (the transaction is
  /// prepared), `sealed`, `failed` (the import was not), or `done`.
  var stage: str
  /// The version it read at, and what it read.
  var readAt: int
  var parcels: int -> str
  /// Whether the transaction holds its lock: prepared and not decided.
  var locked: bool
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
      outcome' = "frozen",
      latest' = latest,
    }

  /// The target seals the import of what the client read.
  action seal: bool =
    if (stage != "frozen") unchanged("busy")
    else all {
      source' = source,
      target' = parcels,
      version' = version,
      changed' = changed,
      stage' = "sealed",
      readAt' = readAt,
      parcels' = parcels,
      locked' = locked,
      outcome' = "sealed",
      latest' = latest,
    }

  /// The client copies what it read: the target seals the import of it,
  /// with no lock, and the source keeps its keys.
  action copy: bool =
    if (stage != "read") unchanged("busy")
    else all {
      source' = source,
      target' = parcels,
      version' = version,
      changed' = changed,
      stage' = "done",
      readAt' = readAt,
      parcels' = parcels,
      locked' = locked,
      outcome' = "copied",
      latest' = latest,
    }

  /// The target refuses a step of the import, or it is dropped.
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
      outcome' = "failed",
      latest' = latest,
    }

  /// Once the import is sealed, the client commits the transaction: the
  /// keys it read leave the source. One resolved before is not committed.
  action commit: bool =
    if (stage != "sealed") unchanged("busy")
    else if (not(locked)) all {
      source' = source,
      target' = target,
      version' = version,
      changed' = changed,
      stage' = "done",
      readAt' = readAt,
      parcels' = parcels,
      locked' = locked,
      outcome' = "rolledBack",
      latest' = latest,
    }
    else all {
      source' = without(source, parcels.keys()),
      target' = target,
      version' = version + 1,
      changed' = parcels.keys().fold(changed, (c, k) => c.set(k, version + 1)),
      stage' = "done",
      readAt' = readAt,
      parcels' = parcels,
      locked' = false,
      outcome' = "cleared",
      latest' = latest,
    }

  /// Once the import failed, the client aborts the transaction: the keys
  /// stay.
  action abort: bool =
    if (stage != "failed") unchanged("busy")
    else all {
      source' = source,
      target' = target,
      version' = version,
      changed' = changed,
      stage' = "done",
      readAt' = readAt,
      parcels' = parcels,
      locked' = false,
      outcome' = "aborted",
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
    outcome' = "",
    latest' = Map(),
  }

  action step: bool = {
    nondet w = oneOf(Writers)
    nondet k = oneOf(Keys)
    any { write(w, k), erase(k), read, freeze, seal, copy, drop, commit, abort, resolve }
  }

  // ------------------------------------------------------------------
  // Invariants
  // ------------------------------------------------------------------

  /// No write is lost: each key's last value is in the source, or, once
  /// the move took the key away, in the target.
  val kept: bool = latest.keys().forall(k =>
    if (source.keys().contains(k)) source.get(k) == latest.get(k)
    else target.keys().contains(k) and target.get(k) == latest.get(k))

  /// The source holds no key the writers did not leave there.
  val nothingElse: bool = source.keys().forall(k =>
    latest.keys().contains(k) and latest.get(k) == source.get(k))

  /// While the lock holds, the span is as the client read it.
  val still: bool = locked implies source == parcels

  val safety: bool = kept and nothingElse and still
}

/// Two writers, two keys.
module w2k2 {
  import moves(Writers = Set("a", "b"), MaxKey = 2).*

  /// The keys move once the import is sealed, and nothing writes them
  /// while they move.
  run aSpanMovesWholeTest =
    init
      .then(write("a", 1))
      .then(write("b", 2))
      .then(read)
      .then(freeze)
      .then(all { assert(outcome == "frozen"), write("a", 1) })
      .then(all { assert(outcome == "locked"), erase(2) })
      .then(all { assert(outcome == "locked"), commit })
      .then(all { assert(outcome == "busy"), seal })
      .then(all { assert(target == Map(1 -> "a", 2 -> "b")), commit })
      .then(all {
        assert(outcome == "cleared"),
        assert(source == Map()),
        assert(safety),
        write("b", 1),
      })
      .then(all { assert(source == Map(1 -> "b")), assert(safety), resolve })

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

  /// An import that failed leaves the keys where they were, unlocked.
  run aFailedImportLeavesTheKeysTest =
    init
      .then(write("a", 1))
      .then(read)
      .then(freeze)
      .then(drop)
      .then(abort)
      .then(all {
        assert(outcome == "aborted"),
        assert(source == Map(1 -> "a")),
        write("b", 1),
      })
      .then(all { assert(outcome == "written"), assert(safety), resolve })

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

  /// A lock resolved before the commit keeps the keys in the source, and
  /// what was written there after.
  run aResolvedLockKeepsTheKeysTest =
    init
      .then(write("a", 1))
      .then(read)
      .then(freeze)
      .then(seal)
      .then(resolve)
      .then(write("b", 1))
      .then(commit)
      .then(all {
        assert(outcome == "rolledBack"),
        assert(source == Map(1 -> "b")),
        assert(target == Map(1 -> "a")),
        assert(safety),
        resolve,
      })
}
