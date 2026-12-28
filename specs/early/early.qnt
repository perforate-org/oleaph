// -*- mode: Bluespec; -*-

/// The answers a CFT shard's leader gives a write early, under the
/// durability `leader` (`Durability::Leader`): as soon as its own log
/// holds the write, before a quorum does, when the state it applied tells
/// already that the write applies (`Replica::write` in
/// `crates/replication/raft/src/replica/cft.rs`, `Handle::append` and
/// `Handle::fence` in `crates/replication/cft/src/node.rs`).
///
/// A writer checks its write against the state as the leader applied the
/// log up to some index (`ShardStateOn::admits`): the key is in the
/// shard's span and no transaction across shards prepared here locks it.
/// It hands the leader the write with that index. The leader answers it
/// as appended if nothing between that index and the write may change
/// whether it applies: its term began at or before the index, so every
/// entry of an earlier leader is in the state checked, and no fence, an
/// entry that may lock a key or take it out of the span, went to the log
/// in its term after the index. Otherwise the write is answered once it
/// applies, as any other.
///
/// The model is at the level of one shard's log and its leaders:
///
/// - A command writes a key, locks it (a transaction across shards
///   prepares), unlocks it (one is decided) or takes it out of the span
///   (a split). Locks and splits are fences; whoever proposes one says
///   so (`Effect::Reshapes`).
/// - The log commits and applies one entry at a time, in order, and never
///   loses what it committed (`specs/raft` checks that it does not).
/// - A new leader keeps the log up to some index at or past the commit,
///   loses the rest, and appends a blank entry in its term.
/// - Each writer has one write under way at a time, checked against the
///   state as it was then and handed to the leader later.
/// - A read waits until the log committed every write the leader
///   answered early in its term.
///
/// The properties are that a write answered early, once it applies,
/// applies (it may be lost before, as the durability says), and that a
/// read sees every write answered early in the reader's term.
module early {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// Who writes.
  const Writers: Set[str]
  /// The highest key.
  const MaxKey: int
  /// The longest the log grows.
  const MaxLog: int
  /// The last term a leader takes.
  const MaxTerm: int

  pure val Keys: Set[int] = 1.to(MaxKey)

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Command =
    | Blank
    | Write(int)
    | Lock(int)
    | Unlock(int)
    | Shrink(int)

  type Entry = { command: Command, term: int }

  /// An answer given early: the index and term of the entry.
  type Early = { index: int, term: int }

  /// A read: the reader's term, how far the log was applied, and the
  /// writes answered early before it.
  type Read = { term: int, at: int, after: Set[Early] }

  /// Whether `command` may change whether a later write applies.
  pure def fences(command: Command): bool = match command {
    | Lock(_) => true
    | Shrink(_) => true
    | _ => false
  }

  /// The commands that are not writes answered early.
  pure val Proposals: Set[Command] =
    Keys.map(k => Write(k))
      .union(Keys.map(k => Lock(k)))
      .union(Keys.map(k => Unlock(k)))
      .union(Keys.map(k => Shrink(k)))

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The leader's log; the entry at index `i` is `log[i - 1]`.
  var log: List[Entry]
  /// How far the log is committed and applied.
  var commit: int
  /// The leader's term.
  var term: int
  /// The index of the first entry of the leader's term.
  var ledFrom: int
  /// The last fence proposed, with its term, or (0, 0).
  var fence: (int, int)
  /// The last write answered early, with its term, or (0, 0).
  var appended: (int, int)
  /// The keys locked, as applied.
  var locked: Set[int]
  /// The keys in the shard's span, as applied.
  var span: Set[int]
  /// Whether each write applied, by index.
  var applied: int -> bool
  /// Each writer's write under way: the key, or 0, and the index of the
  /// state it was checked against.
  var pending: str -> (int, int)
  /// The writes answered early.
  var early: Set[Early]
  /// The reads: the reader's term, how far the log was applied, and the
  /// writes answered early before.
  var reads: Set[Read]

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  /// Whether a write checked against the state applied up to `checked`
  /// is answered once the leader appended it.
  def settled(checked: int): bool = and {
    ledFrom <= checked,
    not(fence._1 == term and fence._2 > checked),
  }

  /// `w` checks a write of `k` against the state as applied.
  action check(w: str, k: int): bool = all {
    pending.get(w)._1 == 0,
    span.contains(k),
    not(locked.contains(k)),
    pending' = pending.put(w, (k, commit)),
    log' = log,
    commit' = commit,
    term' = term,
    ledFrom' = ledFrom,
    fence' = fence,
    appended' = appended,
    locked' = locked,
    span' = span,
    applied' = applied,
    early' = early,
    reads' = reads,
  }

  /// The leader appends `w`'s write, and answers it early if it may.
  action hand(w: str): bool = {
    val k = pending.get(w)._1
    val checked = pending.get(w)._2
    val index = log.length() + 1
    all {
      k != 0,
      log.length() < MaxLog,
      log' = log.append({ command: Write(k), term: term }),
      pending' = pending.put(w, (0, 0)),
      if (settled(checked)) all {
        early' = early.union(Set({ index: index, term: term })),
        appended' = (term, index),
      } else all {
        early' = early,
        appended' = appended,
      },
      commit' = commit,
      term' = term,
      ledFrom' = ledFrom,
      fence' = fence,
      locked' = locked,
      span' = span,
      applied' = applied,
      reads' = reads,
    }
  }

  /// The leader appends `command`, answered once it applies.
  action propose(command: Command): bool = all {
    log.length() < MaxLog,
    log' = log.append({ command: command, term: term }),
    fence' = if (fences(command)) (term, log.length() + 1) else fence,
    commit' = commit,
    term' = term,
    ledFrom' = ledFrom,
    appended' = appended,
    locked' = locked,
    span' = span,
    applied' = applied,
    pending' = pending,
    early' = early,
    reads' = reads,
  }

  /// The log commits its next entry, and the shard applies it.
  action apply: bool = all {
    commit < log.length(),
    val command = log[commit].command
    all {
      commit' = commit + 1,
      match command {
        | Write(k) => all {
          applied' = applied.put(commit + 1, span.contains(k) and not(locked.contains(k))),
          locked' = locked,
          span' = span,
        }
        | Lock(k) => all { applied' = applied, locked' = locked.union(Set(k)), span' = span }
        | Unlock(k) => all { applied' = applied, locked' = locked.exclude(Set(k)), span' = span }
        | Shrink(k) => all { applied' = applied, locked' = locked, span' = span.exclude(Set(k)) }
        | Blank => all { applied' = applied, locked' = locked, span' = span }
      },
    },
    log' = log,
    term' = term,
    ledFrom' = ledFrom,
    fence' = fence,
    appended' = appended,
    pending' = pending,
    early' = early,
    reads' = reads,
  }

  /// A new leader keeps the log up to `kept`, at or past the commit, and
  /// appends a blank entry in its term.
  action elect(kept: int): bool = all {
    term < MaxTerm,
    commit <= kept,
    kept <= log.length(),
    kept < MaxLog,
    log' = log.slice(0, kept).append({ command: Blank, term: term + 1 }),
    term' = term + 1,
    ledFrom' = kept + 1,
    commit' = commit,
    fence' = fence,
    appended' = appended,
    locked' = locked,
    span' = span,
    applied' = applied,
    pending' = pending,
    early' = early,
    reads' = reads,
  }

  /// How far a read waits for the log to commit: up to the last write
  /// answered early in the leader's term.
  def floor: int = if (appended._1 == term) appended._2 else 0

  /// The leader reads its state, once it applied every write it
  /// answered early in its term.
  action read: bool = all {
    commit >= floor,
    reads' = reads.union(Set({ term: term, at: commit, after: early })),
    log' = log,
    commit' = commit,
    term' = term,
    ledFrom' = ledFrom,
    fence' = fence,
    appended' = appended,
    locked' = locked,
    span' = span,
    applied' = applied,
    pending' = pending,
    early' = early,
  }

  action init: bool = all {
    log' = [{ command: Blank, term: 1 }],
    commit' = 0,
    term' = 1,
    ledFrom' = 1,
    fence' = (0, 0),
    appended' = (0, 0),
    locked' = Set(),
    span' = Keys,
    applied' = Map(),
    pending' = Writers.mapBy(_ => (0, 0)),
    early' = Set(),
    reads' = Set(),
  }

  action step: bool = {
    nondet w = Writers.oneOf()
    nondet k = Keys.oneOf()
    nondet command = Proposals.oneOf()
    nondet kept = 0.to(MaxLog).oneOf()
    any {
      check(w, k),
      hand(w),
      propose(command),
      apply,
      elect(kept),
      read,
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/cluster.md#durability
  //# the leader's log holds it
  /// A write answered early that applied, at the entry it was answered
  /// for, applied.
  val earlyApplies: bool =
    early.forall(e =>
      (e.index <= commit and log[e.index - 1].term == e.term) implies applied.get(e.index)
    )

  //= docs/cluster.md#durability
  //# the leader's log holds it
  /// A read sees every write answered early in its term before it.
  val readsSeeEarly: bool =
    reads.forall(r => r.after.forall(e => e.term == r.term implies e.index <= r.at))

  val safety: bool = earlyApplies and readsSeeEarly

  // Witnesses: a simulation finds a state where each is false.
  val answeredEarly: bool = early == Set()
  val readAfterEarly: bool = not(reads.exists(r => r.after.exists(e => e.term == r.term)))
}

/// Two writers, one key.
module w2k1 {
  import early(Writers = Set("a", "b"), MaxKey = 1, MaxLog = 5, MaxTerm = 2).*

  /// A write checked once the blank applied is answered early, and a read
  /// waits until it applies.
  run aWriteIsAnsweredEarlyTest =
    init
      .then(apply)
      .then(check("a", 1))
      .then(hand("a"))
      .then(all { assert(early == Set({ index: 2, term: 1 })), apply })
      .then(all { assert(applied.get(2)), read })
      .then(all { assert(reads.map(r => (r.term, r.at)) == Set((1, 2))), assert(safety), apply.fail() })

  /// A read waits for the write answered early to apply.
  run aReadWaitsForTheWriteAnsweredEarlyTest =
    init
      .then(apply)
      .then(check("a", 1))
      .then(hand("a"))
      .then(read)
      .fail()

  /// A write checked before the leader's blank applied waits.
  run aWriteBeforeTheTermBeganWaitsTest =
    init
      .then(check("a", 1))
      .then(hand("a"))
      .then(all { assert(early == Set()), assert(safety), read })

  /// A lock proposed after the write was checked makes it wait: it
  /// applies first, and the write aborts.
  run aWriteAfterALockWaitsTest =
    init
      .then(apply)
      .then(check("a", 1))
      .then(propose(Lock(1)))
      .then(hand("a"))
      .then(apply)
      .then(apply)
      .then(all {
        assert(early == Set()),
        assert(applied.get(3) == false),
        assert(safety),
        read,
      })

  /// So does a split that takes the key out of the span.
  run aWriteAfterASplitWaitsTest =
    init
      .then(apply)
      .then(check("a", 1))
      .then(propose(Shrink(1)))
      .then(hand("a"))
      .then(apply)
      .then(apply)
      .then(all { assert(early == Set()), assert(applied.get(3) == false), assert(safety), read })

  /// A write checked after the lock applied is not answered early: the
  /// state tells it does not apply.
  run aLockedKeyIsNotCheckedTest =
    init
      .then(apply)
      .then(propose(Lock(1)))
      .then(apply)
      .then(all { assert(locked.contains(1)), assert(safety), read })

  /// An unlock is no fence: a write after it is answered early.
  run anUnlockIsNoFenceTest =
    init
      .then(apply)
      .then(check("a", 1))
      .then(propose(Unlock(1)))
      .then(hand("a"))
      .then(all { assert(early == Set({ index: 3, term: 1 })), apply })
      .then(apply)
      .then(all { assert(applied.get(3)), assert(safety), read })

  /// A lock an earlier leader appended and did not commit is not in the
  /// new leader's state: a write it answers early must wait for its
  /// term's blank, which comes after the lock.
  run aLockOfTheLastLeaderMakesTheWriteWaitTest =
    init
      .then(apply)
      .then(propose(Lock(1)))
      .then(elect(2))
      .then(check("a", 1))
      .then(hand("a"))
      .then(all { assert(early == Set()), apply })
      .then(apply)
      .then(apply)
      .then(all { assert(applied.get(4) == false), assert(safety), read })

  /// A write answered early that the next leader lost is gone; a read in
  /// the new term does not wait for it.
  run aWriteAnsweredEarlyMayBeLostTest =
    init
      .then(apply)
      .then(check("a", 1))
      .then(hand("a"))
      .then(elect(1))
      .then(all {
        assert(early == Set({ index: 2, term: 1 })),
        assert(log.length() == 2),
        read,
      })
      .then(all { assert(reads.map(r => (r.term, r.at)) == Set((2, 1))), assert(safety), apply })
      .then(all { assert(safety), propose(Write(1)) })
      .then(all { assert(safety), apply })
      .then(all { assert(applied.get(3)), assert(safety), read })
}
