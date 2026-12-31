// -*- mode: Bluespec; -*-

/// Reads of a past moment across shards, with no lock and no check at the
/// end: the closed clock of the handover specification (5.4).
///
/// `specs/txn` checks that two-phase commit is atomic and serializable;
/// this spec adds the moment each transaction commits at, and what a read
/// at a moment sees. It takes the rest of the protocol as given: a part
/// locks what it touches, a coordinator tells the truth, and a decision
/// reaches a shard at any later time, or never.
///
/// - Each shard has a clock that never goes back (`Clock` in
///   `crates/storage/src/state/clock.rs`), and applies commands one at a
///   time at its clock's moment.
/// - A shard notes the moment it prepared a part at. The primary commits
///   the transaction at the later of its own clock and the moment just
///   past every part's: the commit's moment. Every shard that is told of
///   the commit moves its clock up to that moment, and records the writes
///   as of it, however late it is told.
/// - The closed clock of a shard is the last moment nothing can still
///   commit at: before its clock's, since more commands may apply at that,
///   and no later than the moment of any part it holds prepared, since
///   that part commits past it.
/// - A read at a moment is answered by a shard whose closed clock reached
///   it, with what was committed at or before it. It never waits for a
///   lock and never fails later.
/// - A shard's leader also answers past its clock, up to its ceiling, a
///   moment that its log holds: it remembers the last moment it answered
///   at, and has every command after apply past that. What it remembers is
///   lost with it, so the next leader takes the ceiling for it. Only one
///   leader answers at a time, by its lease (`specs/raft`).
/// - A split makes a shard of some of another's keys, where the split is in
///   that one's log. Its leader stamps the split past the last moment it
///   answered at, and answers nothing more until it applied it: the new shard
///   starts there, and need not take the ceiling for what was answered.
/// - A Byzantine fault tolerant shard has no such leader: its members wait
///   for the shard's clock, which the time of each height they decide moves
///   on (`tick`), and make heights for it while a reader waits.
///
/// - A cluster restored to a moment holds, of each shard, what it applied
///   until its clock went past that moment, with the parts it held prepared
///   then settled as any shard's decision by then says (`Rewind` in
///   `crates/replication/raft/src/backup/rewind.rs`).
///
/// The properties are that the order of the commits' moments is a serial
/// order of the transactions, and that what a reader saw, on whichever
/// shards and however far apart in time it asked them, is the state of
/// that order at its moment, for ever after; and that so is what a cluster
/// restored to a moment holds.
module snapshot {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The shard each key lives on, once every split is done.
  const ShardOf: str -> str
  /// The shards that a split makes, and which one it splits.
  const From: str -> str
  /// What each transaction reads and writes.
  const Reads: str -> Set[str]
  const Writes: str -> Set[str]
  /// The shard each transaction is decided on: the only one, for a
  /// transaction on one shard, which one command commits.
  const Primary: str -> str
  /// The readers of past moments.
  const Readers: Set[str]
  /// The last moment a clock ticks to.
  const Latest: int

  pure val Keys: Set[str] = ShardOf.keys()
  pure val Shards: Set[str] = Keys.map(k => ShardOf.get(k))
  pure val Txns: Set[str] = Primary.keys()
  pure val Initial: str = "init"
  /// A key not read yet.
  pure val Unread: str = ""
  /// No moment.
  pure val Never: int = -1

  pure def touches(t: str): Set[str] = Reads.get(t).union(Writes.get(t))
  pure def later(a: int, b: int): int = if (a > b) a else b

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// A transaction's writes on a shard, as of moment `at`, and what the
  /// shard's clock showed once it applied them (a ghost: its log tells).
  type Applied = { by: str, at: int, then: int }

  type Shard = {
    // Whether it is there: a split that is to make it did.
    there: bool,
    clock: int,
    // How far past its clock a leader may answer: in its log.
    ceiling: int,
    // The last moment its leader may have answered at: in the leader's
    // memory.
    answered: int,
    // The parts it holds prepared, each with the moment it prepared at.
    prepared: str -> int,
    // What it applied, in the order it did.
    applied: List[Applied],
  }

  /// A commit, in the order of the commit points.
  type Commit = { txn: str, at: int }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  var shards: str -> Shard
  /// The moment each part prepared at, as its coordinator heard, by
  /// transaction and shard.
  var heard: (str, str) -> int
  /// What each transaction read.
  var seen: (str, str) -> str
  /// The commits (a ghost, but for a transaction's own moment, which its
  /// primary keeps and tells).
  var commits: List[Commit]
  /// The moment each reader reads at, and what it saw.
  var readsAt: str -> int
  var saw: (str, str) -> str

  // ------------------------------------------------------------------
  // A shard, read
  // ------------------------------------------------------------------

  /// Where `s` is: on the shard it is split from until it is.
  def standing(s: str): str = if (shards.get(s).there) s else From.get(s)
  /// The shard that holds `k`.
  def holder(k: str): str = standing(ShardOf.get(k))
  /// The shard `t` is decided on.
  def primary(t: str): str = standing(Primary.get(t))
  def shardsOf(t: str): Set[str] = touches(t).map(k => holder(k))
  def on(ks: Set[str], s: str): Set[str] = ks.filter(k => holder(k) == s)

  /// What `k` holds as of moment `at`.
  def valueAt(k: str, at: int): str =
    shards.get(holder(k)).applied.foldl(Initial, (held, a) =>
      if (a.at <= at and Writes.get(a.by).contains(k)) a.by else held)

  /// What `k` holds.
  def value(k: str): str =
    shards.get(holder(k)).applied.foldl(Initial, (held, a) =>
      if (Writes.get(a.by).contains(k)) a.by else held)

  /// The last moment nothing can still commit at on `s`.
  def closed(s: str): int = {
    val held = shards.get(s)
    held.prepared.keys().fold(held.clock - 1, (least, t) =>
      if (held.prepared.get(t) < least) held.prepared.get(t) else least)
  }

  /// The moment a command applies at on a shard: its clock's, or the first
  /// that its leader did not answer at.
  pure def present(held: Shard): int = later(held.clock, held.answered + 1)

  /// The last moment the leader of `s` answers a read at.
  def answerable(s: str): int = {
    val held = shards.get(s)
    val ahead = held.prepared.keys().fold(held.ceiling, (least, t) =>
      if (held.prepared.get(t) < least) held.prepared.get(t) else least)
    later(closed(s), ahead)
  }

  /// Whether a part prepared on `s` holds a key `t` touches in its way.
  def locked(s: str, t: str): bool =
    shards.get(s).prepared.keys().exists(u => or {
      on(Writes.get(t), s).exists(k => touches(u).contains(k)),
      on(Reads.get(t), s).exists(k => Writes.get(u).contains(k)),
    })

  def isCommitted(t: str): bool = commits.indices().exists(i => commits[i].txn == t)
  def momentOf(t: str): int =
    commits.foldl(Never, (at, c) => if (c.txn == t) c.at else at)

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action init = all {
    shards' = Shards.mapBy(s => { there: not(From.keys().contains(s)), clock: 1, ceiling: 0, answered: 0, prepared: Map(), applied: List() }),
    heard' = tuples(Txns, Shards).mapBy(_ => Never),
    seen' = tuples(Txns, Keys).mapBy(_ => Unread),
    commits' = List(),
    readsAt' = Readers.mapBy(_ => Never),
    saw' = tuples(Readers, Keys).mapBy(_ => Unread),
  }

  /// Time passes on `s`: a command moves its clock on.
  action tick(s: str): bool = all {
    shards.get(s).there,
    shards.get(s).clock < Latest,
    shards' = shards.setBy(s, held => { ...held, clock: held.clock + 1 }),
    heard' = heard, seen' = seen, commits' = commits, readsAt' = readsAt, saw' = saw,
  }

  /// The leader of `s` has its log hold a ceiling of `at`.
  action raise(s: str, at: int): bool = all {
    shards.get(s).there,
    shards.get(s).ceiling < at,
    shards' = shards.setBy(s, held => { ...held, ceiling: at }),
    heard' = heard, seen' = seen, commits' = commits, readsAt' = readsAt, saw' = saw,
  }

  /// Another replica leads `s`, which knows of the log alone.
  action lead(s: str): bool = all {
    shards.get(s).there,
    shards' = shards.setBy(s, held => { ...held, answered: held.ceiling }),
    heard' = heard, seen' = seen, commits' = commits, readsAt' = readsAt, saw' = saw,
  }

  /// The shard `s` is split from splits, which holds no part prepared: `s`
  /// starts as that shard is, but its clock shows the moment the split
  /// applies at, past what the leader answered, and it has no ceiling yet.
  action split(s: str): bool = all {
    not(shards.get(s).there),
    val from = shards.get(From.get(s))
    all {
      from.prepared.keys() == Set(),
      shards' = shards.set(s, { ...from, clock: present(from), ceiling: 0, answered: 0 }),
    },
    heard' = heard, seen' = seen, commits' = commits, readsAt' = readsAt, saw' = saw,
  }

  /// What `t` has read once it reads its keys on `s` as they are.
  def reading(t: str, s: str): (str, str) -> str =
    seen.keys().mapBy(tk =>
      if (tk._1 == t and on(Reads.get(t), s).contains(tk._2)) value(tk._2) else seen.get(tk))

  /// `s` prepares its part of `t`, whose reads still stand.
  action prepare(t: str, s: str): bool = all {
    shardsOf(t).size() > 1,
    shardsOf(t).contains(s),
    heard.get((t, s)) == Never,
    // One that a single shard committed before it split is done.
    not(isCommitted(t)),
    not(locked(s, t)),
    val at = present(shards.get(s))
    all {
      shards' = shards.setBy(s, held =>
        { ...held, clock: at, prepared: held.prepared.put(t, at) }),
      heard' = heard.set((t, s), at),
    },
    seen' = reading(t, s),
    commits' = commits, readsAt' = readsAt, saw' = saw,
  }

  /// `held` once it applies `t`, committed at `at`.
  pure def applying(held: Shard, t: str, at: int): Shard = {
    ...held,
    clock: later(present(held), at),
    prepared: held.prepared.keys().exclude(Set(t)).mapBy(u => held.prepared.get(u)),
    applied: held.applied.append({ by: t, at: at, then: later(present(held), at) }),
  }

  /// The primary commits `t`, every part of it prepared.
  action commit(t: str): bool = {
    val p = primary(t)
    val past = shardsOf(t).fold(0, (at, s) => later(at, heard.get((t, s)) + 1))
    val at = later(present(shards.get(p)), past)
    all {
      shardsOf(t).size() > 1,
      not(isCommitted(t)),
      shardsOf(t).forall(s => heard.get((t, s)) != Never),
      shards' = shards.setBy(p, held => applying(held, t, at)),
      commits' = commits.append({ txn: t, at: at }),
      heard' = heard, seen' = seen, readsAt' = readsAt, saw' = saw,
    }
  }

  /// `s` is told that `t` committed, and when.
  action tell(t: str, s: str): bool = all {
    isCommitted(t),
    shards.get(s).prepared.keys().contains(t),
    shards' = shards.setBy(s, held => applying(held, t, momentOf(t))),
    heard' = heard, seen' = seen, commits' = commits, readsAt' = readsAt, saw' = saw,
  }

  /// `t`, on one shard, commits as the shard applies it.
  action commitOne(t: str): bool = {
    val s = primary(t)
    val at = present(shards.get(s))
    all {
      shardsOf(t).size() == 1,
      not(isCommitted(t)),
      not(locked(s, t)),
      shards' = shards.setBy(s, held => applying(held, t, at)),
      seen' = reading(t, s),
      commits' = commits.append({ txn: t, at: at }),
      heard' = heard, readsAt' = readsAt, saw' = saw,
    }
  }

  /// Reader `r` picks the moment it reads at: any, however little the
  /// shards closed.
  action pick(r: str, at: int): bool = all {
    readsAt.get(r) == Never,
    readsAt' = readsAt.set(r, at),
    shards' = shards, heard' = heard, seen' = seen, commits' = commits, saw' = saw,
  }

  /// `r` reads `k` at its moment, from a shard that closed it or whose
  /// leader answers past its clock.
  action look(r: str, k: str): bool = all {
    readsAt.get(r) != Never,
    saw.get((r, k)) == Unread,
    readsAt.get(r) <= answerable(holder(k)),
    saw' = saw.set((r, k), valueAt(k, readsAt.get(r))),
    shards' = shards.setBy(holder(k), held =>
      { ...held, answered: later(held.answered, readsAt.get(r)) }),
    heard' = heard, seen' = seen, commits' = commits, readsAt' = readsAt,
  }

  action step = {
    nondet t = oneOf(Txns)
    nondet s = oneOf(Shards)
    nondet k = oneOf(Keys)
    nondet r = oneOf(Readers)
    nondet at = 1.to(Latest).oneOf()
    any {
      tick(s),
      raise(s, at),
      lead(s),
      split(s),
      prepare(t, s),
      commit(t),
      tell(t, s),
      commitOne(t),
      pick(r, at),
      look(r, k),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// What `k` holds once the commits `kept` holds of applied in the order
  /// of their moments, those of one moment in the order they committed.
  def ordered(k: str, kept: (int, Commit) => bool): str =
    commits.indices().fold({ at: Never, index: Never, by: Initial }, (last, i) => {
      val c = commits[i]
      val after = c.at > last.at or (c.at == last.at and i > last.index)
      if (kept(i, c) and Writes.get(c.txn).contains(k) and after) { at: c.at, index: i, by: c.txn }
      else last
    }).by

  /// The order of the commits' moments is a serial order: each
  /// transaction read what the ones before it in that order wrote.
  val serialByMoment: bool = commits.indices().forall(i => {
    val c = commits[i]
    Reads.get(c.txn).forall(k =>
      seen.get((c.txn, k)) == ordered(k, (j, d) => d.at < c.at or (d.at == c.at and j < i)))
  })

  /// What a reader saw is that order's state at its moment, whatever
  /// committed since.
  val snapshots: bool = tuples(Readers, Keys).forall(rk =>
    saw.get(rk) != Unread implies
      saw.get(rk) == ordered(rk._2, (_, c) => c.at <= readsAt.get(rk._1)))

  /// What `s` applied until its clock went past `asked`.
  def cut(s: str, asked: int): List[Applied] =
    shards.get(s).applied.select(a => a.then <= asked)

  /// The transactions some shard decided to commit until its clock went
  /// past `asked`.
  def known(asked: int): Set[str] =
    Shards.map(s => cut(s, asked).foldl(Set(), (ts, a) => ts.union(Set(a.by)))).flatten()

  /// What `k` holds in a cluster restored to `asked`, where the shards know
  /// that `committed` did: what its shard applied by then, and then the part
  /// it held prepared, if it is one of them. Its lock let nothing else write
  /// `k` since it prepared.
  def restoredWith(k: str, asked: int, committed: Set[str]): str = {
    val s = holder(k)
    val end = cut(s, asked).foldl({ by: Initial, every: Set() }, (last, a) => {
      by: if (Writes.get(a.by).contains(k)) a.by else last.by,
      every: last.every.union(Set(a.by)),
    })
    val settled = committed.exclude(end.every).filter(t =>
      Writes.get(t).contains(k) and heard.get((t, s)) <= asked)
    settled.fold(end.by, (_, t) => t)
  }
  def restored(k: str, asked: int): str = restoredWith(k, asked, known(asked))

  /// The moments every shard's clock went past.
  val passed: Set[int] =
    0.to(Latest).filter(at => Shards.forall(s => shards.get(s).clock > at or not(shards.get(s).there)))

  //= docs/backup.md#backup-and-restore
  //# you can start a new cluster as things were at any moment it covers
  /// A cluster restored to a moment every shard's clock went past holds
  /// the state of that order at the moment.
  val restores: bool = passed.forall(asked => {
    val committed = known(asked)
    Keys.forall(k =>
      restoredWith(k, asked, committed) == ordered(k, (_, c) => c.at <= asked))
  })

  val safety: bool = serialByMoment and snapshots and restores

  // Witnesses: a simulation finds a state where each is false.

  /// No reader sees a commit its shard was told of later than its moment.
  val sawALateCommit: bool = not(tuples(Readers, Keys).exists(rk => {
    val by = saw.get(rk)
    and {
      by != Unread,
      by != Initial,
      holder(rk._2) != primary(by),
      Keys.exists(k => holder(k) == primary(by) and saw.get((rk._1, k)) == by),
    }
  }))
  /// No restored cluster settles a part its shard was not told of yet.
  val settledAPart: bool = not(passed.exists(asked =>
    Keys.exists(k => restored(k, asked) != restoredWith(k, asked, Set()))))
  /// No leader answers at a moment its shard's clock is short of.
  val answeredAhead: bool = not(Shards.exists(s =>
    shards.get(s).answered >= shards.get(s).clock and shards.get(s).answered < shards.get(s).ceiling))
  /// No shard that a split made commits at or before its parent's ceiling.
  val startedBelowTheCeiling: bool = not(From.keys().exists(s => and {
    shards.get(s).there,
    shards.get(s).clock <= shards.get(From.get(s)).ceiling,
    shards.get(s).applied.length() > shards.get(From.get(s)).applied.length(),
  }))
  /// No reader sees a past state: a key written since.
  val sawThePast: bool = not(tuples(Readers, Keys).exists(rk =>
    saw.get(rk) != Unread and saw.get(rk) != value(rk._2)))
}

/// Two shards: `x` on A, `y` and `z` on B.
///
/// - T1 writes `x` and `y`, decided on A; T2 reads `x` and writes `z`,
///   decided on B.
/// - W writes `x` on A alone, V reads `z` and writes `y` on B alone.
/// - R and Q read past moments.
module two {
  import snapshot(
    ShardOf = Map("x" -> "A", "y" -> "B", "z" -> "B"),
    From = Map(),
    Reads = Map("T1" -> Set(), "T2" -> Set("x"), "W" -> Set(), "V" -> Set("z")),
    Writes = Map("T1" -> Set("x", "y"), "T2" -> Set("z"), "W" -> Set("x"), "V" -> Set("y")),
    Primary = Map("T1" -> "A", "T2" -> "B", "W" -> "A", "V" -> "B"),
    Readers = Set("R", "Q"),
    Latest = 5,
  ).*

  /// B is told of T1 long after it committed: a read of the moment it
  /// committed at sees both its writes.
  run aLateCommitIsReadAsOfItsMomentTest =
    init
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(commit("T1"))
      .then(all { assert(momentOf("T1") == 2), tick("A") })
      .then(tick("B"))
      .then(tick("B"))
      .then(tick("B"))
      .then(tell("T1", "B"))
      .then(pick("R", 2))
      .then(look("R", "x"))
      .then(look("R", "y"))
      .expect(saw.get(("R", "x")) == "T1" and saw.get(("R", "y")) == "T1" and safety)

  /// While B holds T1's part, it answers up to the moment it prepared at,
  /// and no further.
  run aPreparedPartHoldsTheClockTest =
    init
      .then(tick("B"))
      .then(prepare("T1", "B"))
      .then(tick("B"))
      .then(tick("B"))
      .then(all { assert(closed("B") == 2), pick("R", 2) })
      .then(look("R", "y"))
      .then(all { assert(saw.get(("R", "y")) == "init"), pick("Q", 3) })
      .then(look("Q", "y"))
      .fail()

  /// The part a shard far behind the primary holds still commits past
  /// what that shard answered.
  run aCommitIsPastEveryPartTest =
    init
      .then(tick("B"))
      .then(tick("B"))
      .then(prepare("T1", "B"))
      .then(prepare("T1", "A"))
      .then(tick("B"))
      .then(pick("R", 3))
      .then(look("R", "y"))
      .then(commit("T1"))
      .then(tick("A"))
      .then(look("R", "x"))
      .expect(momentOf("T1") == 4 and saw.get(("R", "x")) == "init" and safety)

  /// A shard told of a commit past its clock moves up to it: what applies
  /// there later is later.
  run aCommitMovesTheClockTest =
    init
      .then(tick("A"))
      .then(tick("A"))
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(commit("T1"))
      .then(tell("T1", "B"))
      .then(commitOne("V"))
      .expect(momentOf("T1") == 4 and momentOf("V") == 4 and safety)

  /// B is told of T1 past the moment asked for: a cluster restored to it
  /// holds both its writes, or neither.
  run aRestoredClusterSettlesAPartTest =
    init
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(commit("T1"))
      .then(tick("A"))
      .then(tick("B"))
      .then(tick("B"))
      .then(tell("T1", "B"))
      .expect(and {
        momentOf("T1") == 2,
        restored("x", 2) == "T1" and restored("y", 2) == "T1",
        restored("x", 1) == "init" and restored("y", 1) == "init",
        safety,
      })

  /// A leader answers at its clock's moment, and what applies after is past
  /// it, on the next leader too.
  run aLeaderAnswersUpToItsCeilingTest =
    init
      .then(commitOne("W"))
      .then(raise("A", 2))
      .then(pick("R", 1))
      .then(look("R", "x"))
      .then(all { assert(saw.get(("R", "x")) == "W"), lead("A") })
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(commit("T1"))
      .expect(heard.get(("T1", "A")) == 3 and momentOf("T1") == 4 and safety)

  /// A part it holds prepared holds a leader's answers back too.
  run aPreparedPartHoldsALeaderBackTest =
    init
      .then(raise("A", 4))
      .then(prepare("T1", "A"))
      .then(pick("R", 2))
      .then(look("R", "x"))
      .fail()

  /// Commands may still apply at the clock's moment, so it is not closed.
  run theClocksMomentIsOpenTest =
    init
      .then(commitOne("W"))
      .then(pick("R", 1))
      .then(look("R", "x"))
      .fail()
}

/// One shard that splits: `x` stays on A, `u` goes to C.
///
/// - T writes both, on one shard before the split and across two after it.
/// - W writes `x` alone, U writes `u` alone, V reads `x` and writes `u`.
/// - R and Q read past moments.
module halves {
  import snapshot(
    ShardOf = Map("x" -> "A", "u" -> "C"),
    From = Map("C" -> "A"),
    Reads = Map("T" -> Set(), "W" -> Set(), "U" -> Set(), "V" -> Set("x")),
    Writes = Map("T" -> Set("x", "u"), "W" -> Set("x"), "U" -> Set("u"), "V" -> Set("u")),
    Primary = Map("T" -> "A", "W" -> "A", "U" -> "C", "V" -> "C"),
    Readers = Set("R", "Q"),
    Latest = 5,
  ).*

  /// The new half commits just past what was answered, however far A's
  /// leader may answer, and what was read of its keys stands.
  run aHalfStartsPastWhatWasAnsweredTest =
    init
      .then(raise("A", 5))
      .then(pick("R", 2))
      .then(look("R", "u"))
      .then(split("C"))
      .then(commitOne("U"))
      .then(pick("Q", 3))
      .then(raise("C", 3))
      .then(look("Q", "u"))
      .expect(and {
        momentOf("U") == 3,
        saw.get(("R", "u")) == "init" and saw.get(("Q", "u")) == "U",
        safety,
      })

  /// A later leader of A knows less, and so does the half made then.
  run aHalfOfALaterLeadersShardTest =
    init
      .then(raise("A", 3))
      .then(pick("R", 2))
      .then(look("R", "u"))
      .then(lead("A"))
      .then(split("C"))
      .then(commitOne("U"))
      .expect(momentOf("U") == 4 and safety)

  /// No shard splits while it holds a part prepared, nor twice.
  run aShardSplitsOnceTest =
    init
      .then(split("C"))
      .then(prepare("T", "A"))
      .then(prepare("T", "C"))
      .then(commit("T"))
      .then(tell("T", "C"))
      .then(all { assert(value("x") == "T" and value("u") == "T" and safety), split("C") })
      .fail()
}
