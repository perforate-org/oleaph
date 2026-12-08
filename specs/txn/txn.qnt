// -*- mode: Bluespec; -*-

/// Transactions across shards: the two-phase commit of
/// `crates/storage/src/command/two_phase.rs` (what a shard does with `Prepare` and
/// `Decide`, `KvState::apply`) driven by the coordinator of
/// `crates/client/src/across.rs` (`Across::commit`) and resolved by
/// `crates/client/src/resolve.rs`, together with transactions on one
/// shard that only read (`KvState::confirm`, used by `Txn::commit` in
/// `crates/raft/src/replica.rs` and `crates/bft/src/replica.rs`), those on
/// one shard that write as one command in its log (`Command::Txn`, sent
/// by `Direct::change` in `crates/client/src/direct.rs`), scripts that
/// read and write as their shard applies them (`Command::Script`, run by
/// `Script::run` in `crates/storage/src/command/script.rs` and sent by
/// `Direct::run`), and the
/// grounds a BFT shard needs before it decides a part
/// (`crates/bft/src/replica/grounds.rs`).
///
/// The model is at the level of the protocol:
///
/// - A shard is one replicated state: its log orders every command it
///   applies, and the model applies each at once. Replication, leaders and
///   crashes of replicas are the consensus specs' business.
/// - A transaction's keys, what it reads and writes, are fixed up front; a
///   value is the transaction that wrote it, so a read names its writer.
/// - A coordinator may stop after any step, forever: nothing makes it go
///   on. Anyone may then tell a shard how the primary decided, and anyone
///   may resolve a lock, at any time: the model has no clock, so every
///   deadline may have passed (a resolve that comes early only aborts).
/// - Commit points are recorded on a ghost: `serial` holds each key's
///   value in the order the transactions committed, and a transaction's
///   reads must equal it at its commit point.
/// - A part is named by its shard, so an outline (`Outline`) is a set of
///   shards. The coordinator of an untrusted transaction may prepare a
///   part with any outline and tell any shard any decision; a BFT shard
///   then decides a part it holds only on grounds, a proof of some
///   standing of the transaction that a shard held at some time
///   (`proved`): a proof stays true once made, however old.
module txn {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The shard each key lives on.
  const ShardOf: str -> str
  /// What each transaction reads and writes.
  const Reads: str -> Set[str]
  const Writes: str -> Set[str]
  /// The shard each transaction across shards decides on.
  const Primary: str -> str
  /// Transactions run by a coordinator in two phases.
  const Across: Set[str]
  /// Transactions on one shard that only read: they log nothing.
  const Local: Set[str]
  /// Transactions on one shard that write: one command in its log.
  const One: Set[str]
  /// Scripts on one shard: one command in its log, which reads as the
  /// shard applies it.
  const Scripts: Set[str]
  /// The shards whose committees decide a part only on grounds.
  const Bft: Set[str]
  /// The transactions whose coordinator cannot be trusted.
  const Untrusted: Set[str]

  pure val Keys: Set[str] = ShardOf.keys()
  pure val Shards: Set[str] = Keys.map(k => ShardOf.get(k))
  pure val Txns: Set[str] = Across.union(Local).union(One).union(Scripts)
  /// The value of a key nobody wrote.
  pure val Initial: str = "init"
  /// A key not read yet.
  pure val Unread: str = ""
  /// A shard not begun yet.
  pure val NotBegun: int = -1

  pure def shardsOf(t: str): Set[str] = Reads.get(t).union(Writes.get(t)).map(k => ShardOf.get(k))
  pure def on(ks: Set[str], s: str): Set[str] = ks.filter(k => ShardOf.get(k) == s)

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Decision = Undecided | Commit | Abort

  /// What a shard holds about transactions across shards (`Locks`).
  type ShardState = {
    version: int,
    // The parts it prepared and has not been told about.
    locks: Set[str],
    // The outline each part it prepared was prepared with, empty for none:
    // kept once it is decided, as `Record::outline` is.
    outline: str -> Set[str],
    // How it decided each transaction it was told about.
    decided: str -> Decision,
  }

  /// Where a transaction stands on a shard, as a proof of the shard's
  /// state shows it (`Standing`).
  type Shown = { shard: str, txn: str, locked: bool, outline: Set[str], decided: Decision }

  /// A write of a key: at which version of its shard, by whom.
  type Write = { at: int, by: str }

  /// How far a transaction got, as its client sees it.
  type Phase = Running | Refusing | Committed | Aborted

  type Coordinator = {
    // The version each shard read at, `NotBegun` until it begins there.
    readAt: str -> int,
    // What each key read, `Unread` until it is.
    seen: str -> str,
    // The shards that locked its part.
    prepared: Set[str],
    phase: Phase,
  }

  type Ghost = {
    // Each key's value, the transactions applied in commit order.
    serial: str -> str,
    // The committed transactions whose reads were not current at their
    // commit point.
    stale: Set[str],
  }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  var shards: str -> ShardState
  var kv: str -> List[Write]
  var coords: str -> Coordinator
  var ghost: Ghost
  /// Every standing a shard ever held: what a proof can show.
  var proved: Set[Shown]
  /// The prepares a coordinator sent, as (transaction, shard, outline):
  /// any of them may be applied again.
  var sent: Set[(str, str, Set[str])]

  // ------------------------------------------------------------------
  // A shard's state, read
  // ------------------------------------------------------------------

  /// The value of `k` at version `v` of its shard (`View::get`).
  def valueAt(k: str, v: int): str =
    kv.get(k).foldl(Initial, (value, w) => if (w.at <= v) w.by else value)

  /// The version of the newest write of `k`.
  def newest(k: str): int = kv.get(k).foldl(0, (_, w) => w.at)

  /// `KvState::check` on shard `s` for `t`'s part there: something it read
  /// was written after its read version, or another prepared transaction
  /// holds a key it touches (`Locks::conflict`).
  def conflict(s: str, t: str): bool = {
    val reads = on(Reads.get(t), s)
    val changed = reads.exists(k => newest(k) > coords.get(t).readAt.get(s))
    val locked = lockedOn(s, t)
    changed or locked
  }

  /// Whether a prepared transaction other than `t` holds a key `t`
  /// touches on shard `s`: one `t` writes, which it reads or writes, or
  /// one `t` reads, which it writes (`Locks::conflict`).
  def lockedOn(s: str, t: str): bool = {
    val reads = on(Reads.get(t), s)
    val writes = on(Writes.get(t), s)
    shards.get(s).locks.exists(u => u != t and or {
      writes.exists(k => Reads.get(u).contains(k) or Writes.get(u).contains(k)),
      reads.exists(k => Writes.get(u).contains(k)),
    })
  }

  /// Whether every key `t` reads was read.
  def readAll(t: str): bool = Reads.get(t).forall(k => coords.get(t).seen.get(k) != Unread)

  // ------------------------------------------------------------------
  // A shard's steps
  // ------------------------------------------------------------------

  /// What `decideIn` leaves: the shard, the keys, and how `t` came out.
  type Decided = { shard: ShardState, store: str -> List[Write], result: Decision }

  /// `KvState::decide` on shard `s`, which holds `held`, with keys `store`:
  /// what it holds after being told `d` for `t`, and how `t` came out
  /// there. A decision is made once; a commit of a part it does not hold
  /// aborts.
  pure def decideIn(held: ShardState, store: str -> List[Write], s: str, t: str, d: Decision): Decided = {
    val known = held.decided.get(t)
    if (known != Undecided) { shard: held, store: store, result: known }
    else {
      val v = held.version + 1
      val commits = d == Commit and held.locks.contains(t)
      val result = if (commits) Commit else Abort
      val written = on(Writes.get(t), s)
      {
        shard: { ...held, version: v, locks: held.locks.exclude(Set(t)), decided: held.decided.set(t, result) },
        store: if (commits) store.keys().mapBy(k => if (written.contains(k)) store.get(k).append({ at: v, by: t }) else store.get(k)) else store,
        result: result,
      }
    }
  }

  /// `decideIn` on shard `s` as it is now.
  def decideOn(s: str, t: str, d: Decision): Decided = decideIn(shards.get(s), kv, s, t, d)

  /// The ghost after the parts of `t` on the shards of `o` commit: its
  /// reads there checked against the serial order, its writes there
  /// applied to it.
  def commitPoint(t: str, o: Set[str]): Ghost = commitPointSeeing(t, o, coords.get(t).seen)

  /// `commitPoint`, for `t` having read `seen`.
  def commitPointSeeing(t: str, o: Set[str], seen: str -> str): Ghost = {
    val reads = Reads.get(t).filter(k => o.contains(ShardOf.get(k)))
    val writes = Writes.get(t).filter(k => o.contains(ShardOf.get(k)))
    val current = reads.forall(k => seen.get(k) == ghost.serial.get(k))
    {
      serial: ghost.serial.keys().mapBy(k => if (writes.contains(k)) t else ghost.serial.get(k)),
      stale: if (current) ghost.stale else ghost.stale.union(Set(t)),
    }
  }

  // ------------------------------------------------------------------
  // Grounds
  // ------------------------------------------------------------------

  /// Where `t` stands on `s`, which holds `held`.
  pure def shownOf(held: ShardState, s: str, t: str): Shown =
    { shard: s, txn: t, locked: held.locks.contains(t), outline: held.outline.get(t), decided: held.decided.get(t) }

  /// `proved`, and where `t` stands on each of `changed` in `after`: an
  /// action changes how `t` stands on the shards it acts on alone.
  def proving(after: str -> ShardState, changed: Set[str], t: str): Set[Shown] =
    proved.union(changed.map(s => shownOf(after.get(s), s, t)))

  /// `grounds::decides`: how a part prepared with outline `o` is decided
  /// by `h`, a standing at the primary. A part prepared with another
  /// outline is not a part of the transaction there.
  pure def decides(h: Shown, o: Set[str]): Decision =
    if (h.decided == Commit and h.outline == o) Commit
    else if (h.decided != Undecided or (h.locked and h.outline != o)) Abort
    else Undecided

  /// `grounds::check`: whether `s` may decide its part of `t` as `d` on
  /// what some proof shows. The primary aborts on no grounds, and commits
  /// once every other part of its outline is shown prepared with it;
  /// another shard decides as a standing at the primary decides its part.
  /// A shard that holds no part prepared needs none, and one whose
  /// primary is on a CFT shard takes the coordinator's word: its terms
  /// let its namespace mix with the primary's (`Terms::taking`).
  def grounded(t: str, s: str, d: Decision): bool = {
    val held = shards.get(s)
    val o = held.outline.get(t)
    val p = Primary.get(t)
    if (not(Bft.contains(s)) or not(Bft.contains(p)) or not(held.locks.contains(t))) true
    else if (s == p) d == Abort or o.forall(q => q == s or proved.exists(h => h.shard == q and h.txn == t and h.locked and h.outline == o))
    else proved.exists(h => h.shard == p and h.txn == t and decides(h, o) == d)
  }

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action init = all {
    shards' = Shards.mapBy(_ => { version: 0, locks: Set(), outline: Txns.mapBy(_ => Set()), decided: Txns.mapBy(_ => Undecided) }),
    kv' = Keys.mapBy(_ => List()),
    coords' = Txns.mapBy(_ => {
      readAt: Shards.mapBy(_ => NotBegun),
      seen: Keys.mapBy(_ => Unread),
      prepared: Set(),
      phase: Running,
    }),
    ghost' = { serial: Keys.mapBy(_ => Initial), stale: Set() },
    proved' = tuples(Shards, Txns).map(st => { shard: st._1, txn: st._2, locked: false, outline: Set(), decided: Undecided }),
    sent' = Set(),
  }

  /// `Call::Begin`: `t` takes the version `s` applied last.
  action begin(t: str, s: str): bool = all {
    shardsOf(t).contains(s),
    coords.get(t).phase == Running,
    coords.get(t).readAt.get(s) == NotBegun,
    coords' = coords.setBy(t, c => { ...c, readAt: c.readAt.set(s, shards.get(s).version) }),
    shards' = shards, kv' = kv, ghost' = ghost, proved' = proved, sent' = sent,
  }

  /// `Call::Get`: `t` reads `k` at its read version of `k`'s shard.
  action read(t: str, k: str): bool = {
    val at = coords.get(t).readAt.get(ShardOf.get(k))
    all {
      Reads.get(t).contains(k),
      coords.get(t).phase == Running,
      at != NotBegun,
      coords.get(t).seen.get(k) == Unread,
      coords' = coords.setBy(t, c => { ...c, seen: c.seen.set(k, valueAt(k, at)) }),
      shards' = shards, kv' = kv, ghost' = ghost, proved' = proved, sent' = sent,
    }
  }

  /// `KvState::prepare` of `t`'s part on shard `s` with outline `o`, as
  /// the shard is now: what it holds after, and whether it refused. A
  /// shard that decided `t` already, whose part `o` does not name
  /// (`Abort::Unlisted`), or that finds a conflict, locks nothing; one
  /// that holds `t`'s lock already keeps it, and says it prepared.
  def prepareOn(s: str, t: str, o: Set[str]): { shard: ShardState, refused: bool } = {
    val held = shards.get(s)
    if (held.decided.get(t) != Undecided) { shard: held, refused: true }
    else if (held.locks.contains(t)) { shard: held, refused: false }
    else if (not(o.contains(s)) or conflict(s, t)) { shard: held, refused: true }
    else {
      shard: { ...held, version: held.version + 1, locks: held.locks.union(Set(t)), outline: held.outline.set(t, o) },
      refused: false,
    }
  }

  /// `Command::Prepare` of `t`'s part on `s`, with outline `o`. A shard
  /// that decided `t` already, whose part `o` does not name
  /// (`Abort::Unlisted`), or that finds a conflict, locks nothing, and the
  /// coordinator will abort.
  action prepareWith(t: str, s: str, o: Set[str]): bool = {
    val prepared = prepareOn(s, t, o)
    val after = shards.set(s, prepared.shard)
    all {
      Across.contains(t),
      shardsOf(t).contains(s),
      coords.get(t).phase == Running,
      coords.get(t).readAt.get(s) != NotBegun,
      readAll(t),
      not(coords.get(t).prepared.contains(s)),
      not(sent.contains((t, s, o))),
      if (prepared.refused) coords' = coords.setBy(t, c => { ...c, phase: Refusing })
      else coords' = coords.setBy(t, c => { ...c, prepared: c.prepared.union(Set(s)) }),
      shards' = after,
      proved' = proving(after, Set(s), t),
      sent' = sent.union(Set((t, s, o))),
      kv' = kv, ghost' = ghost,
    }
  }

  /// A copy of a prepare sent before reaches its shard again, at any
  /// later time, and its answer is lost.
  action redeliver(t: str, s: str, o: Set[str]): bool = {
    val after = shards.set(s, prepareOn(s, t, o).shard)
    all {
      sent.contains((t, s, o)),
      shards' = after,
      proved' = proving(after, Set(s), t),
      coords' = coords, kv' = kv, ghost' = ghost, sent' = sent,
    }
  }

  /// The coordinator prepares `t`'s part on `s` with the outline of the
  /// whole transaction.
  action prepare(t: str, s: str): bool = prepareWith(t, s, shardsOf(t))

  /// The coordinator of an untrusted transaction prepares its part on
  /// `s` with any outline of some of its parts.
  action prepareLying(t: str, s: str, o: Set[str]): bool = all {
    Untrusted.contains(t),
    o.subseteq(shardsOf(t)),
    prepareWith(t, s, o),
  }

  /// The coordinator decides `t` on its primary: commit once every shard
  /// locked its part, abort once one refused. The primary's decision is
  /// the commit point, and the client learns it.
  action decidePrimary(t: str): bool = {
    val c = coords.get(t)
    val p = Primary.get(t)
    val proposed = if (c.phase == Refusing) Abort else Commit
    val decided = decideOn(p, t, proposed)
    val fresh = shards.get(p).decided.get(t) == Undecided
    val after = shards.set(p, decided.shard)
    all {
      Across.contains(t),
      c.phase == Refusing or (c.phase == Running and c.prepared == shardsOf(t)),
      grounded(t, p, proposed),
      shards' = after,
      proved' = proving(after, Set(p), t),
      sent' = sent,
      kv' = decided.store,
      coords' = coords.set(t, { ...c, phase: if (decided.result == Commit) Committed else Aborted }),
      ghost' = if (fresh and decided.result == Commit) commitPoint(t, shards.get(p).outline.get(t)) else ghost,
    }
  }

  /// Someone, the coordinator or a resolver, tells `s` how the primary
  /// decided its part of `t`.
  action tell(t: str, s: str): bool = {
    val p = Primary.get(t)
    val d = decides(shownOf(shards.get(p), p, t), shards.get(s).outline.get(t))
    val decided = decideOn(s, t, d)
    val after = shards.set(s, decided.shard)
    all {
      Across.contains(t),
      shardsOf(t).contains(s),
      s != p,
      d != Undecided,
      grounded(t, s, d),
      shards' = after,
      proved' = proving(after, Set(s), t),
      sent' = sent,
      kv' = decided.store,
      coords' = coords, ghost' = ghost,
    }
  }

  /// The coordinator of an untrusted transaction tells `s` to decide its
  /// part of `t` as `d`, whatever happened: only grounds stop it.
  action tellLying(t: str, s: str, d: Decision): bool = {
    val decided = decideOn(s, t, d)
    val fresh = shards.get(s).decided.get(t) == Undecided
    val after = shards.set(s, decided.shard)
    all {
      Untrusted.contains(t),
      shardsOf(t).contains(s),
      d != Undecided,
      grounded(t, s, d),
      shards' = after,
      proved' = proving(after, Set(s), t),
      sent' = sent,
      kv' = decided.store,
      ghost' = if (s == Primary.get(t) and fresh and decided.result == Commit) commitPoint(t, shards.get(s).outline.get(t)) else ghost,
      coords' = coords,
    }
  }

  /// `Lock::resolve`: whoever runs into `t`'s lock on `s` asks the primary,
  /// which aborts `t` when it has not decided it, and decides `s` the
  /// way the primary did. The lock may be on the primary itself.
  action resolve(t: str, s: str): bool = {
    val p = Primary.get(t)
    val atPrimary = decideOn(p, t, Abort)
    val verdict = decides(shownOf(atPrimary.shard, p, t), shards.get(s).outline.get(t))
    val here = decideIn(shards.get(s), atPrimary.store, s, t, verdict)
    val after = if (s == p) shards.set(p, atPrimary.shard) else shards.set(p, atPrimary.shard).set(s, here.shard)
    all {
      Across.contains(t),
      shards.get(s).locks.contains(t),
      shards' = after,
      proved' = proving(after, Set(p, s), t),
      sent' = sent,
      kv' = if (s == p) atPrimary.store else here.store,
      coords' = coords, ghost' = ghost,
    }
  }

  /// `KvState::confirm`: a transaction on one shard that only read commits,
  /// with no log entry, unless what it read changed since or a prepared
  /// transaction holds a key it read.
  action confirm(t: str): bool = {
    val c = coords.get(t)
    val s = ShardOf.get(Reads.get(t).fold("", (_, k) => k))
    val confirmed = not(conflict(s, t))
    all {
      Local.contains(t),
      c.phase == Running,
      c.readAt.get(s) != NotBegun,
      readAll(t),
      coords' = coords.set(t, { ...c, phase: if (confirmed) Committed else Aborted }),
      ghost' = if (confirmed) commitPoint(t, Shards) else ghost,
      shards' = shards, kv' = kv, proved' = proved, sent' = sent,
    }
  }

  /// `Command::Txn`: a transaction on one shard that writes is one
  /// command in the shard's log (`Direct::change`). It commits at once,
  /// unless what it read changed since or a prepared transaction holds a
  /// key it touches; then it writes nothing. `Command::Kv`, a batch that
  /// read nothing, is the same with no reads.
  action commitOne(t: str): bool = {
    val c = coords.get(t)
    val s = ShardOf.get(Writes.get(t).fold("", (_, k) => k))
    val v = shards.get(s).version + 1
    val commits = not(conflict(s, t))
    all {
      One.contains(t),
      c.phase == Running,
      c.readAt.get(s) != NotBegun,
      readAll(t),
      shards' = if (commits) shards.setBy(s, held => { ...held, version: v }) else shards,
      kv' = if (commits) kv.keys().mapBy(k => if (Writes.get(t).contains(k)) kv.get(k).append({ at: v, by: t }) else kv.get(k)) else kv,
      coords' = coords.set(t, { ...c, phase: if (commits) Committed else Aborted }),
      ghost' = if (commits) commitPoint(t, Shards) else ghost,
      proved' = proved, sent' = sent,
    }
  }

  /// `Command::Script`: a script on one shard reads and writes as the
  /// shard applies it, on the newest values (`Script::run`), so nothing
  /// it read can have changed since. It runs unless a prepared
  /// transaction holds a key it touches; then it writes nothing, and its
  /// client tries again later. It needs no `begin` or `read` first.
  action runScript(t: str): bool = {
    val c = coords.get(t)
    val s = ShardOf.get(Reads.get(t).union(Writes.get(t)).fold("", (_, k) => k))
    val v = shards.get(s).version + 1
    val runs = not(lockedOn(s, t))
    val now = Keys.mapBy(k => if (Reads.get(t).contains(k)) valueAt(k, shards.get(s).version) else Unread)
    all {
      Scripts.contains(t),
      c.phase == Running,
      shards' = if (runs) shards.setBy(s, held => { ...held, version: v }) else shards,
      kv' = if (runs) kv.keys().mapBy(k => if (Writes.get(t).contains(k)) kv.get(k).append({ at: v, by: t }) else kv.get(k)) else kv,
      coords' = coords.set(t, if (runs) { ...c, seen: now, phase: Committed } else { ...c, phase: Aborted }),
      ghost' = if (runs) commitPointSeeing(t, Shards, now) else ghost,
      proved' = proved, sent' = sent,
    }
  }

  /// Some lie of the coordinator of `t` to `s`, if it cannot be trusted.
  action lie(t: str, s: str): bool = all {
    Untrusted.contains(t),
    {
      nondet o = oneOf(shardsOf(t).powerset())
      nondet d = oneOf(Set(Commit, Abort))
      any { prepareLying(t, s, o), tellLying(t, s, d) }
    },
  }

  action step = any {
    nondet t = oneOf(Txns)
    nondet s = oneOf(Shards)
    nondet k = oneOf(Keys)
    any {
      begin(t, s),
      read(t, k),
      prepare(t, s),
      nondet o = oneOf(shardsOf(t).powerset())
      redeliver(t, s, o),
      decidePrimary(t),
      tell(t, s),
      resolve(t, s),
      confirm(t),
      commitOne(t),
      runScript(t),
      lie(t, s),
    },
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Every committed transaction read, on every shard, what the serial
  /// order of commit points says it should: committed transactions are
  /// serializable, each at its commit point.
  val serializable: bool = ghost.stale == Set()

  /// No shard commits a transaction that another aborts, unless an
  /// untrusted coordinator prepared the two parts with other outlines:
  /// then they are parts of two transactions.
  val atomic: bool = Txns.forall(t => Shards.forall(a => Shards.forall(b => and {
    shards.get(a).decided.get(t) == Commit,
    shards.get(b).decided.get(t) == Abort,
  } implies and {
    Untrusted.contains(t),
    shards.get(a).outline.get(t) != shards.get(b).outline.get(t),
  })))

  /// A shard commits only what the primary committed, with the same
  /// outline, and a client hears of a commit only once the primary made
  /// it.
  val primaryDecides: bool = Across.forall(t => {
    val p = Primary.get(t)
    and {
      Shards.forall(s => shards.get(s).decided.get(t) == Commit implies and {
        shards.get(p).decided.get(t) == Commit,
        shards.get(s).outline.get(t) == shards.get(p).outline.get(t),
      }),
      coords.get(t).phase == Committed implies shards.get(p).decided.get(t) == Commit,
    }
  })

  /// Once the primary commits, every part of its outline is prepared with
  /// it or committed: none is left out, none aborts.
  val whole: bool = Across.forall(t => {
    val p = Primary.get(t)
    val o = shards.get(p).outline.get(t)
    shards.get(p).decided.get(t) == Commit implies o.forall(q => and {
      shards.get(q).outline.get(t) == o,
      shards.get(q).locks.contains(t) or shards.get(q).decided.get(t) == Commit,
    })
  })

  val safety: bool = serializable and atomic and primaryDecides and whole
}

/// Two shards: `x` on A, `y` and `z` on B.
///
/// - T1 writes `x` and `z`, deciding on A.
/// - T2 reads `x` and writes `y`, deciding on B.
/// - T3 and T4 both read `x` and write it, deciding on A.
/// - R reads `y` and `z` on B alone, and writes nothing.
module two {
  import txn(
    ShardOf = Map("x" -> "A", "y" -> "B", "z" -> "B"),
    Reads = Map("T1" -> Set(), "T2" -> Set("x"), "T3" -> Set("x"), "T4" -> Set("x"), "R" -> Set("y", "z")),
    Writes = Map("T1" -> Set("x", "z"), "T2" -> Set("y"), "T3" -> Set("x"), "T4" -> Set("x"), "R" -> Set()),
    Primary = Map("T1" -> "A", "T2" -> "B", "T3" -> "A", "T4" -> "A", "R" -> "B"),
    Across = Set("T1", "T2", "T3", "T4"),
    Local = Set("R"),
    One = Set(),
    Scripts = Set(),
    Bft = Set(),
    Untrusted = Set(),
  ).*

  /// T1 prepares on both shards and commits on A, and its coordinator
  /// stops there. T2 reads T1's `x` and commits `y` on B, where T1's part
  /// is still locked. R then reads `y` and `z` on B: it would see T2's
  /// write but not T1's, so it must not commit.
  run strandedCommitTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(decidePrimary("T1"))
      .then(begin("T2", "A"))
      .then(read("T2", "x"))
      .then(begin("T2", "B"))
      .then(prepare("T2", "A"))
      .then(prepare("T2", "B"))
      .then(decidePrimary("T2"))
      .expect(coords.get("T2").phase == Committed and coords.get("T2").seen.get("x") == "T1")
      .then(begin("R", "B"))
      .then(read("R", "y"))
      .then(read("R", "z"))
      .expect(coords.get("R").seen == Map("x" -> "", "y" -> "T2", "z" -> "init"))
      .then(confirm("R"))
      .expect(coords.get("R").phase == Aborted and safety)

  /// Once someone tells B, the same read commits and sees both.
  run strandedThenToldTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(decidePrimary("T1"))
      .then(tell("T1", "B"))
      .then(begin("R", "B"))
      .then(read("R", "y"))
      .then(read("R", "z"))
      .then(confirm("R"))
      .expect(coords.get("R").phase == Committed and coords.get("R").seen.get("z") == "T1" and safety)

  /// T4 read `x` before T3 committed a new one: its prepare finds the
  /// read changed, and it aborts.
  run lostUpdateTest =
    init
      .then(begin("T3", "A"))
      .then(begin("T4", "A"))
      .then(read("T3", "x"))
      .then(read("T4", "x"))
      .then(prepare("T3", "A"))
      .then(decidePrimary("T3"))
      .then(prepare("T4", "A"))
      .then(decidePrimary("T4"))
      .expect(coords.get("T3").phase == Committed and coords.get("T4").phase == Aborted and safety)

  /// T3 and T4 prepare at once: T3's lock refuses T4.
  run lockRefusesTest =
    init
      .then(begin("T3", "A"))
      .then(begin("T4", "A"))
      .then(read("T3", "x"))
      .then(read("T4", "x"))
      .then(prepare("T3", "A"))
      .then(prepare("T4", "A"))
      .then(decidePrimary("T3"))
      .then(decidePrimary("T4"))
      .expect(coords.get("T3").phase == Committed and coords.get("T4").phase == Aborted and safety)

  /// T1's coordinator stops after the commit point; whoever runs into its
  /// lock on B commits the part there, as the primary did.
  run resolvedAfterCommitTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(decidePrimary("T1"))
      .then(resolve("T1", "B"))
      .expect(shards.get("B").decided.get("T1") == Commit and kv.get("z") == List({ at: 2, by: "T1" }) and safety)

  /// T1's coordinator stops before the commit point; a resolver aborts
  /// it at the primary, and the coordinator, if it comes back, learns so.
  run resolvedBeforeCommitTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(resolve("T1", "B"))
      .then(decidePrimary("T1"))
      .expect(coords.get("T1").phase == Aborted and Shards.forall(s => shards.get(s).decided.get("T1") == Abort) and safety)

  /// A copy of T1's prepare reaches B again after B was told T1
  /// committed: B takes no new lock, and nothing changes.
  run aLatePrepareAfterTheDecisionLocksNothingTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(decidePrimary("T1"))
      .then(tell("T1", "B"))
      .then(redeliver("T1", "B", Set("A", "B")))
      .expect(shards.get("B").locks == Set() and shards.get("B").decided.get("T1") == Commit and safety)

  /// A copy of T1's prepare reaches B again while B holds T1's lock: B
  /// keeps the one lock, and T1 commits once.
  run aDuplicatePrepareKeepsOneLockTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(redeliver("T1", "B", Set("A", "B")))
      .expect(shards.get("B").locks == Set("T1") and shards.get("B").version == 1)
      .then(decidePrimary("T1"))
      .then(tell("T1", "B"))
      .expect(kv.get("z") == List({ at: 2, by: "T1" }) and safety)

  /// T4's prepare is refused by T3's lock, which a resolver then aborts.
  /// A late copy of T4's prepare finds no conflict any more and locks,
  /// but T4's coordinator heard the refusal: it aborts T4 at the
  /// primary, which drops the lock.
  run aLatePrepareAfterARefusalIsUndoneTest =
    init
      .then(begin("T3", "A"))
      .then(begin("T4", "A"))
      .then(read("T3", "x"))
      .then(read("T4", "x"))
      .then(prepare("T3", "A"))
      .then(prepare("T4", "A"))
      .expect(coords.get("T4").phase == Refusing)
      .then(resolve("T3", "A"))
      .then(redeliver("T4", "A", Set("A")))
      .expect(shards.get("A").locks == Set("T4"))
      .then(decidePrimary("T4"))
      .expect(coords.get("T4").phase == Aborted and shards.get("A").locks == Set() and safety)

  /// The primary does not commit before every shard locked its part.
  run noCommitBeforeEveryPrepareTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(decidePrimary("T1"))
      .fail()
}

/// Two BFT shards: `x` on A, `z` on B.
///
/// - T1 writes `x` and `z`, deciding on A; its coordinator cannot be
///   trusted.
/// - T2 reads `x` and writes `z`, deciding on B.
/// - R reads `z` on B alone, and writes nothing.
module byzantine {
  import txn(
    ShardOf = Map("x" -> "A", "z" -> "B"),
    Reads = Map("T1" -> Set(), "T2" -> Set("x"), "R" -> Set("z")),
    Writes = Map("T1" -> Set("x", "z"), "T2" -> Set("z"), "R" -> Set()),
    Primary = Map("T1" -> "A", "T2" -> "B", "R" -> "B"),
    Across = Set("T1", "T2"),
    Local = Set("R"),
    One = Set(),
    Scripts = Set(),
    Bft = Set("A", "B"),
    Untrusted = Set("T1"),
  ).*

  /// Both parts of T1 prepared with the whole outline.
  action preparedT1 = init
    .then(begin("T1", "A"))
    .then(begin("T1", "B"))
    .then(prepare("T1", "A"))
    .then(prepare("T1", "B"))

  /// An honest run commits on both shards on grounds.
  run groundedCommitTest =
    preparedT1
      .then(decidePrimary("T1"))
      .then(tell("T1", "B"))
      .expect(Shards.forall(s => shards.get(s).decided.get("T1") == Commit) and safety)

  /// The primary does not commit before the other part is shown
  /// prepared.
  run noCommitBeforeEveryPartTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(tellLying("T1", "A", Commit))
      .fail()

  /// Nor does another shard commit before the primary did.
  run noCommitBeforeThePrimaryTest =
    preparedT1
      .then(tellLying("T1", "B", Commit))
      .fail()

  /// Nor abort once the primary committed.
  run noAbortAfterTheCommitTest =
    preparedT1
      .then(decidePrimary("T1"))
      .then(tellLying("T1", "B", Abort))
      .fail()

  /// A part its outline does not name locks nothing.
  run unlistedPartTest =
    init
      .then(begin("T1", "B"))
      .then(prepareLying("T1", "B", Set("A")))
      .expect(not(shards.get("B").locks.contains("T1")) and coords.get("T1").phase == Refusing)

  /// The coordinator leaves B's part out of the outline it prepares A's
  /// with, and commits A alone: B's part, prepared with the whole
  /// outline, is not a part of what A committed, so it aborts.
  run anotherOutlineTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepareLying("T1", "A", Set("A")))
      .then(prepare("T1", "B"))
      .then(tellLying("T1", "A", Commit))
      .expect(shards.get("A").decided.get("T1") == Commit and safety)
      .then(tellLying("T1", "B", Abort))
      .expect(shards.get("B").decided.get("T1") == Abort and safety)

  /// A part shown prepared with another outline is not shown prepared.
  run noCommitOnAnotherOutlineTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(prepareLying("T1", "B", Set("B")))
      .then(tellLying("T1", "A", Commit))
      .fail()

  /// ... and it may not commit there.
  run notCommittedWithAnotherOutlineTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepareLying("T1", "A", Set("A")))
      .then(prepare("T1", "B"))
      .then(tellLying("T1", "A", Commit))
      .then(tellLying("T1", "B", Commit))
      .fail()
}

/// A CFT shard A, holding `x`, and a BFT shard B, holding `z`, whose
/// terms let their namespaces mix.
///
/// - T1 writes `x` and `z`, deciding on A; its coordinator cannot be
///   trusted.
/// - R reads `z` on B alone, and writes nothing.
///
/// B takes the word of T1's coordinator, as its operators agreed to when
/// they let the namespaces mix: `safety` is not checked here, and the
/// scenario shows what that agreement gives up.
module mixed {
  import txn(
    ShardOf = Map("x" -> "A", "z" -> "B"),
    Reads = Map("T1" -> Set(), "R" -> Set("z")),
    Writes = Map("T1" -> Set("x", "z"), "R" -> Set()),
    Primary = Map("T1" -> "A", "R" -> "B"),
    Across = Set("T1"),
    Local = Set("R"),
    One = Set(),
    Scripts = Set(),
    Bft = Set("B"),
    Untrusted = Set("T1"),
  ).*

  /// B commits its part on the coordinator's word alone, before the
  /// primary decided.
  run onWordTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(tellLying("T1", "B", Commit))
      .expect(shards.get("B").decided.get("T1") == Commit and shards.get("A").decided.get("T1") == Undecided)
}

/// Transactions on one shard that write, as `Direct` sends them, among
/// transactions across shards: `x` on A, `z` on B.
///
/// - T1 writes `x` and `z`, deciding on A.
/// - T2 reads `x` and writes it, on A alone but in two phases.
/// - D reads `x` and writes it on A, as one command: a change.
/// - W writes `z` on B, reading nothing, as one command: a `SET`.
/// - S reads `x` and writes it on A, as a script: an `INCR`.
module one {
  import txn(
    ShardOf = Map("x" -> "A", "z" -> "B"),
    Reads = Map("T1" -> Set(), "T2" -> Set("x"), "D" -> Set("x"), "W" -> Set(), "S" -> Set("x")),
    Writes = Map("T1" -> Set("x", "z"), "T2" -> Set("x"), "D" -> Set("x"), "W" -> Set("z"), "S" -> Set("x")),
    Primary = Map("T1" -> "A", "T2" -> "A", "D" -> "A", "W" -> "B", "S" -> "A"),
    Across = Set("T1", "T2"),
    Local = Set(),
    One = Set("D", "W"),
    Scripts = Set("S"),
    Bft = Set(),
    Untrusted = Set(),
  ).*

  /// D reads `x` and writes it back as one command on A: it commits.
  run oneShardCommitTest =
    init
      .then(begin("D", "A"))
      .then(read("D", "x"))
      .then(commitOne("D"))
      .expect(coords.get("D").phase == Committed and kv.get("x") == List({ at: 1, by: "D" }) and safety)

  /// T2 commits `x` after D read it: D's command finds the read changed,
  /// and writes nothing.
  run oneShardLostUpdateTest =
    init
      .then(begin("D", "A"))
      .then(read("D", "x"))
      .then(begin("T2", "A"))
      .then(read("T2", "x"))
      .then(prepare("T2", "A"))
      .then(decidePrimary("T2"))
      .then(commitOne("D"))
      .expect(coords.get("D").phase == Aborted and kv.get("x") == List({ at: 2, by: "T2" }) and safety)

  /// T1 holds `x` locked on A, prepared but not decided: D's command
  /// waits for it by writing nothing.
  run oneShardMeetsALockTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(begin("D", "A"))
      .then(read("D", "x"))
      .then(commitOne("D"))
      .expect(coords.get("D").phase == Aborted and kv.get("x") == List() and safety)

  /// T1 holds `z` locked on B: W's blind write waits for it too, and
  /// once T1 is decided it goes through after T1's write.
  run aBlindWriteMeetsALockTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(begin("W", "B"))
      .then(commitOne("W"))
      .expect(coords.get("W").phase == Aborted and safety)
      .then(decidePrimary("T1"))
      .then(tell("T1", "B"))
      .expect(kv.get("z") == List({ at: 2, by: "T1" }) and safety)

  /// T2 commits `x` first: S, a script, reads T2's `x` as it applies,
  /// where D's change, which read before, would write nothing.
  run aScriptReadsAsItAppliesTest =
    init
      .then(begin("T2", "A"))
      .then(read("T2", "x"))
      .then(prepare("T2", "A"))
      .then(decidePrimary("T2"))
      .then(runScript("S"))
      .expect(coords.get("S").phase == Committed and coords.get("S").seen.get("x") == "T2" and kv.get("x") == List({ at: 2, by: "T2" }, { at: 3, by: "S" }) and safety)

  /// T1 holds `x` locked on A: S writes nothing, even though it would
  /// read nothing stale.
  run aScriptMeetsALockTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(runScript("S"))
      .expect(coords.get("S").phase == Aborted and kv.get("x") == List() and safety)
}
