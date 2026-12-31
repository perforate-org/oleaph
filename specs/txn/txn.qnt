// -*- mode: Bluespec; -*-

/// Transactions across shards: the two-phase commit of
/// `crates/storage/src/command/two_phase.rs` (what a shard does with `Prepare` and
/// `Decide`, `KvState::apply`) driven by the coordinator of
/// `crates/access/client/src/across.rs` (`Across::commit`) and resolved by
/// `crates/access/client/src/resolve.rs`, together with transactions on one
/// shard that only read (`KvState::confirm`, used by `Txn::commit` in
/// `crates/replication/raft/src/replica.rs` and `crates/replication/bft/src/replica.rs`), those on
/// one shard that write as one command in its log (`Command::Txn`, sent
/// by `Direct::change` in `crates/access/client/src/direct.rs`), scripts that
/// read and write as their shard applies them (`Command::Script`, run by
/// `Script::run` in `crates/storage/src/command/script.rs` and sent by
/// `Direct::run`), scripts that run only while the keys they watch read
/// as they did (`Script::watching`, checked by `KvState::run`: Redis
/// `WATCH` and `EXEC`), the
/// grounds a BFT shard needs before it decides a part
/// (`crates/replication/bft/src/replica/rules/grounds.rs`), and values with deadlines
/// (`crates/storage/src/lifetime.rs`, `crates/storage/src/state/clock.rs`).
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
/// - A transaction's writes live until a deadline, a moment on its
///   shard's clock, or for ever. The clock moves on only with a command
///   its leader stamps later (`tick`), or with a commit across shards at
///   a later moment, which makes a version; each version
///   reads at the moment it was made at, and a value past its deadline
///   then reads as nothing (`View::get`). The leader reaps a value past
///   its deadline (`Op::Reap`). A transaction reads a value as of the
///   moment it commits at, and the ghost checks that those that touch a
///   key commit in the order of their moments: so one that read a value
///   before its deadline comes before any that found it gone, though the
///   key's shard was past the deadline as it committed.
module lifetimes {
  /// The deadline of a value that lasts.
  pure val Forever: int = 1000
}

module txn {
  import lifetimes.*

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
  /// The scripts among `Scripts` that watch the keys they read: they read
  /// them first, at a version they begin at, and write only while those
  /// keys still read so when the shard applies them.
  const Watched: Set[str]
  /// The deadline each transaction's writes live until, or `Forever`.
  const Lasts: str -> int
  /// The shards whose committees decide a part only on grounds.
  const Bft: Set[str]
  /// Those of them that believe no other's proofs: their terms name no
  /// peer.
  const Deaf: Set[str]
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
  /// The last moment a shard's clock reaches.
  pure val Latest: int = 3
  /// What a key holds before anyone writes it.
  pure val Unwritten: Write = { at: 0, by: Initial, until: Forever }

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
    // The moment it prepared its part of each transaction at, then the one
    // the transaction committed at (`Stamp`).
    at: str -> int,
    // The moment from which a value its part of each transaction read alive
    // has expired: the transaction commits before it, or not at all
    // (`Moments`).
    until: str -> int,
    // Its clock's moment, and each version it moved on at, with the
    // moment (`Clock`): a version reads at the moment of the last mark
    // at or before it.
    moment: int,
    marks: List[{ at: int, moment: int }],
  }

  /// Where a transaction stands on a shard, as a proof of the shard's
  /// state shows it (`Standing`).
  type Shown = { shard: str, txn: str, locked: bool, outline: Set[str], decided: Decision }

  /// A write of a key: at which version of its shard, by whom, and until
  /// which moment it lives. A removal is a write by `Initial`.
  type Write = { at: int, by: str, until: int }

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
    // Each key's write, the transactions applied in commit order, `at` the
    // moment its transaction committed at.
    serial: str -> Write,
    // The latest moment a transaction that read each key committed at.
    read: str -> int,
    // The committed transactions whose reads were not current at their
    // commit point, or that committed at a moment before another they come
    // after.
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

  /// The write `k` holds at version `v` of its shard.
  def writeAt(k: str, v: int): Write =
    kv.get(k).foldl(Unwritten, (held, w) => if (w.at <= v) w else held)

  /// The moment version `v` of shard `s` reads at (`Clock::at`).
  def momentAt(s: str, v: int): int =
    shards.get(s).marks.foldl(0, (m, mark) => if (mark.at <= v) mark.moment else m)

  /// What `w` reads as at moment `m`: nothing past its deadline.
  pure def visible(w: Write, m: int): str = if (w.until > m) w.by else Initial

  /// The value of `k` at version `v` of its shard, at the moment of the
  /// version (`View::get`).
  def valueAt(k: str, v: int): str = visible(writeAt(k, v), momentAt(ShardOf.get(k), v))

  /// The version of the newest write of `k`.
  def newest(k: str): int = kv.get(k).foldl(0, (_, w) => w.at)

  /// `KvState::check` on shard `s` for `t`'s part there: something it read
  /// was written after its read version, or expired since, alive at the
  /// moment of the read version and gone at the clock's
  /// (`KvState::validate`), or another prepared transaction holds a key
  /// it touches (`Locks::conflict`).
  def conflict(s: str, t: str): bool = {
    val reads = on(Reads.get(t), s)
    val at = coords.get(t).readAt.get(s)
    val changed = reads.exists(k => newest(k) > at)
    val expired = reads.exists(k => {
      val w = writeAt(k, at)
      w.until > momentAt(s, at) and w.until <= shards.get(s).moment
    })
    val locked = lockedOn(s, t)
    changed or expired or locked
  }

  /// `KvState::expires`: the first moment at which a value `t` read on `s`,
  /// alive now, has expired, or `Forever`.
  def expiresOn(s: str, t: str): int =
    on(Reads.get(t), s).fold(Forever, (m, k) => {
      val w = writeAt(k, shards.get(s).version)
      if (w.until > shards.get(s).moment and w.until < m) w.until else m
    })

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
  /// aborts. A commit moves its clock up to `m`, the moment it is at
  /// (`Clock::commit`).
  pure def decideIn(held: ShardState, store: str -> List[Write], s: str, t: str, d: Decision, m: int): Decided = {
    val known = held.decided.get(t)
    if (known != Undecided) { shard: held, store: store, result: known }
    else {
      val v = held.version + 1
      val commits = d == Commit and held.locks.contains(t)
      val result = if (commits) Commit else Abort
      val written = on(Writes.get(t), s)
      val moves = commits and m > held.moment
      {
        shard: {
          ...held,
          version: v,
          locks: held.locks.exclude(Set(t)),
          decided: held.decided.set(t, result),
          at: if (commits) held.at.set(t, m) else held.at,
          moment: if (moves) m else held.moment,
          marks: if (moves) held.marks.append({ at: v, moment: m }) else held.marks,
        },
        store: if (commits) store.keys().mapBy(k => if (written.contains(k)) store.get(k).append({ at: v, by: t, until: Lasts.get(t) }) else store.get(k)) else store,
        result: result,
      }
    }
  }

  /// The moment `t` commits at on its primary, once every part is
  /// prepared: its clock's, or that of the latest part. The code commits
  /// just past that part; a moment here is long enough for any number of
  /// commits, each past the one before. `specs/snapshot` checks what the
  /// exact moments are for.
  def commitMoment(t: str): int =
    shardsOf(t).fold(shards.get(Primary.get(t)).moment, (m, s) =>
      if (shards.get(s).at.get(t) > m) shards.get(s).at.get(t) else m)

  /// The moment `t` has to commit before: a value some part of it read
  /// alive has expired then.
  def commitsBefore(t: str): int =
    shardsOf(t).fold(Forever, (m, s) =>
      if (shards.get(s).until.get(t) < m) shards.get(s).until.get(t) else m)

  /// `decideIn` on shard `s` as it is now: the primary picks the moment,
  /// and aborts when that is too late for what `t` read, as a BFT one is shown
  /// (`Ungrounded::Untimely`); another shard is told the primary's.
  def decideOn(s: str, t: str, d: Decision): Decided =
    decideIn(shards.get(s), kv, s, t,
      if (s == Primary.get(t) and d == Commit and commitMoment(t) >= commitsBefore(t)) Abort else d,
      if (s == Primary.get(t)) commitMoment(t) else shards.get(Primary.get(t)).at.get(t))

  /// The ghost after the parts of `t` on the shards of `o` commit at moment
  /// `m`: its reads there checked against the serial order, its writes there
  /// applied to it.
  def commitPoint(t: str, o: Set[str], m: int): Ghost = commitPointSeeing(t, o, m, coords.get(t).seen)

  /// `commitPoint`, for `t` having read `seen`.
  def commitPointSeeing(t: str, o: Set[str], m: int, seen: str -> str): Ghost = {
    val reads = Reads.get(t).filter(k => o.contains(ShardOf.get(k)))
    val writes = Writes.get(t).filter(k => o.contains(ShardOf.get(k)))
    val current = reads.forall(k => seen.get(k) == visible(ghost.serial.get(k), m))
    val ordered = reads.union(writes).forall(k => ghost.serial.get(k).at <= m) and writes.forall(k => ghost.read.get(k) <= m)
    {
      serial: ghost.serial.keys().mapBy(k => if (writes.contains(k)) { at: m, by: t, until: Lasts.get(t) } else ghost.serial.get(k)),
      read: ghost.read.keys().mapBy(k => if (reads.contains(k) and ghost.read.get(k) < m) m else ghost.read.get(k)),
      stale: if (current and ordered) ghost.stale else ghost.stale.union(Set(t)),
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
  /// let its space mix with the primary's (`Terms::taking`).
  def grounded(t: str, s: str, d: Decision): bool = {
    val held = shards.get(s)
    val believed = if (Deaf.contains(s)) Set() else proved
    val o = held.outline.get(t)
    val p = Primary.get(t)
    if (not(Bft.contains(s)) or not(Bft.contains(p)) or not(held.locks.contains(t))) true
    else if (s == p) d == Abort or o.forall(q => q == s or believed.exists(h => h.shard == q and h.txn == t and h.locked and h.outline == o))
    else believed.exists(h => h.shard == p and h.txn == t and decides(h, o) == d)
  }

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action init = all {
    shards' = Shards.mapBy(_ => { version: 0, locks: Set(), outline: Txns.mapBy(_ => Set()), decided: Txns.mapBy(_ => Undecided), at: Txns.mapBy(_ => 0), until: Txns.mapBy(_ => Forever), moment: 0, marks: List() }),
    kv' = Keys.mapBy(_ => List()),
    coords' = Txns.mapBy(_ => {
      readAt: Shards.mapBy(_ => NotBegun),
      seen: Keys.mapBy(_ => Unread),
      prepared: Set(),
      phase: Running,
    }),
    ghost' = { serial: Keys.mapBy(_ => Unwritten), read: Keys.mapBy(_ => 0), stale: Set() },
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

  /// Whether `s` can come to know how `t` ends: it decides `t`, or takes
  /// the coordinator's word, or believes the primary's proofs.
  pure def hears(s: str, t: str): bool = {
    val p = Primary.get(t)
    s == p or not(Bft.contains(s)) or not(Bft.contains(p)) or not(Deaf.contains(s))
  }

  /// `KvState::prepare` of `t`'s part on shard `s` with outline `o`, as
  /// the shard is now: what it holds after, and whether it refused. A
  /// shard that decided `t` already, whose part `o` does not name
  /// (`Abort::Unlisted`), or that finds a conflict, locks nothing; one
  /// that holds `t`'s lock already keeps it, and says it prepared. One that
  /// could never be shown how `t` ends locks nothing either
  /// (`grounds::hears`).
  def prepareOn(s: str, t: str, o: Set[str]): { shard: ShardState, refused: bool } = {
    val held = shards.get(s)
    if (held.decided.get(t) != Undecided) { shard: held, refused: true }
    else if (held.locks.contains(t)) { shard: held, refused: false }
    else if (not(hears(s, t))) { shard: held, refused: true }
    else if (not(o.contains(s)) or conflict(s, t)) { shard: held, refused: true }
    else {
      shard: { ...held, version: held.version + 1, locks: held.locks.union(Set(t)), outline: held.outline.set(t, o), at: held.at.set(t, held.moment), until: held.until.set(t, expiresOn(s, t)) },
      refused: false,
    }
  }

  /// `Command::Prepare` of `t`'s part on `s`, with outline `o`. A shard
  /// that decided `t` already, whose part `o` does not name
  /// (`Abort::Unlisted`), or that finds a conflict, locks nothing, and the
  /// coordinator will abort. It prepares every part at once, so a part may
  /// reach its shard after another was refused, or, when the coordinator
  /// stopped waiting for it, after it aborted.
  action prepareWith(t: str, s: str, o: Set[str]): bool = {
    val prepared = prepareOn(s, t, o)
    val after = shards.set(s, prepared.shard)
    all {
      Across.contains(t),
      shardsOf(t).contains(s),
      coords.get(t).readAt.get(s) != NotBegun,
      readAll(t),
      not(coords.get(t).prepared.contains(s)),
      not(sent.contains((t, s, o))),
      if (prepared.refused) coords' = coords.setBy(t, c => { ...c, phase: if (c.phase == Running) Refusing else c.phase })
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
      ghost' = if (fresh and decided.result == Commit) commitPoint(t, shards.get(p).outline.get(t), commitMoment(t)) else ghost,
    }
  }

  /// `KvState::settle` of `t`, which lies on the shard `s` whole: what it
  /// holds after (`Command::Whole`). One decided already, or prepared, stays
  /// so. Otherwise the shard decides it: it commits unless the shard finds a
  /// conflict, and is as one prepared with an outline of its own.
  def settleOn(s: str, t: str): Decided = {
    val held = shards.get(s)
    if (held.locks.contains(t)) { shard: held, store: kv, result: Undecided }
    else if (held.decided.get(t) != Undecided) { shard: held, store: kv, result: held.decided.get(t) }
    else {
      val known = { ...held, outline: held.outline.set(t, Set(s)) }
      if (conflict(s, t)) decideIn(known, kv, s, t, Abort, held.moment)
      else decideIn({ ...known, locks: held.locks.union(Set(t)) }, kv, s, t, Commit, held.moment)
    }
  }

  /// `t`, all of it on its primary, is sent there as one command, which
  /// changes the shard, and `phase` is how it leaves its client.
  action whole(t: str, phase: (Decision) => Phase): bool = {
    val p = Primary.get(t)
    val decided = settleOn(p, t)
    val fresh = shards.get(p).decided.get(t) == Undecided
    val after = shards.set(p, decided.shard)
    all {
      Across.contains(t),
      shardsOf(t) == Set(p),
      coords.get(t).readAt.get(p) != NotBegun,
      readAll(t),
      shards' = after,
      proved' = proving(after, Set(p), t),
      sent' = sent,
      kv' = decided.store,
      coords' = coords.setBy(t, c => { ...c, phase: phase(decided.result) }),
      ghost' = if (fresh and decided.result == Commit) commitPoint(t, Set(p), shards.get(p).moment) else ghost,
    }
  }

  /// `Command::Whole`, which its client hears of
  /// (`Coordinator::carry_out_whole`): it sends one, in place of the two
  /// phases. Of one the shard holds prepared it hears nothing certain.
  action commitWhole(t: str): bool = all {
    coords.get(t).phase == Running,
    whole(t, d => match d {
      | Commit => Committed
      | Abort => Aborted
      | Undecided => Running
    }),
  }

  /// The same, whose answer is lost, or a copy of it that comes at any later
  /// time.
  action loseWhole(t: str): bool = whole(t, _ => coords.get(t).phase)

  /// The client, not told how `t` came out on its only shard, has it
  /// aborted there, and learns how it did.
  action settleLost(t: str): bool = {
    val p = Primary.get(t)
    val decided = decideOn(p, t, Abort)
    val after = shards.set(p, decided.shard)
    all {
      Across.contains(t),
      shardsOf(t) == Set(p),
      coords.get(t).phase == Running,
      shards' = after,
      proved' = proving(after, Set(p), t),
      sent' = sent,
      kv' = decided.store,
      coords' = coords.setBy(t, c => { ...c, phase: if (decided.result == Commit) Committed else Aborted }),
      ghost' = ghost,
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
      ghost' = if (s == Primary.get(t) and fresh and decided.result == Commit) commitPoint(t, shards.get(s).outline.get(t), commitMoment(t)) else ghost,
      coords' = coords,
    }
  }

  /// `resolve`: whoever runs into `t`'s lock on `s` asks the primary,
  /// which aborts `t` when it has not decided it, and decides `s` the
  /// way the primary did. The lock may be on the primary itself.
  action resolve(t: str, s: str): bool = {
    val p = Primary.get(t)
    val atPrimary = decideOn(p, t, Abort)
    val verdict = decides(shownOf(atPrimary.shard, p, t), shards.get(s).outline.get(t))
    val here = decideIn(shards.get(s), atPrimary.store, s, t, verdict, atPrimary.shard.at.get(t))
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
      ghost' = if (confirmed) commitPoint(t, Shards, shards.get(s).moment) else ghost,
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
      kv' = if (commits) kv.keys().mapBy(k => if (Writes.get(t).contains(k)) kv.get(k).append({ at: v, by: t, until: Lasts.get(t) }) else kv.get(k)) else kv,
      coords' = coords.set(t, { ...c, phase: if (commits) Committed else Aborted }),
      ghost' = if (commits) commitPoint(t, Shards, shards.get(s).moment) else ghost,
      proved' = proved, sent' = sent,
    }
  }

  /// `Command::Script`: a script on one shard reads and writes as the
  /// shard applies it, on the newest values (`Script::run`), so nothing
  /// it read can have changed since. It runs unless a prepared
  /// transaction holds a key it touches; then it writes nothing, and its
  /// client tries again later. It needs no `begin` or `read` first.
  ///
  /// A script of another language (`Command::Call`, run by
  /// `KvStateOn::call` in `crates/storage/src/state/holding.rs`) is an
  /// unwatched script here: it reads and writes the keys of the names it
  /// declares as the shard applies it, and a prepared transaction that
  /// holds any of them holds it back.
  ///
  /// A watched script read its keys before, at the version it began at,
  /// and reads nothing as it applies: it runs only if what it read still
  /// stands, as `KvState::validate` checks for a transaction.
  action runScript(t: str): bool = {
    val c = coords.get(t)
    val s = ShardOf.get(Reads.get(t).union(Writes.get(t)).fold("", (_, k) => k))
    val v = shards.get(s).version + 1
    val watches = Watched.contains(t)
    val runs = if (watches) not(conflict(s, t)) else not(lockedOn(s, t))
    val now = Keys.mapBy(k => if (Reads.get(t).contains(k)) valueAt(k, shards.get(s).version) else Unread)
    val seen = if (watches) c.seen else now
    all {
      Scripts.contains(t),
      c.phase == Running,
      not(watches) or (c.readAt.get(s) != NotBegun and readAll(t)),
      shards' = if (runs) shards.setBy(s, held => { ...held, version: v }) else shards,
      kv' = if (runs) kv.keys().mapBy(k => if (Writes.get(t).contains(k)) kv.get(k).append({ at: v, by: t, until: Lasts.get(t) }) else kv.get(k)) else kv,
      coords' = coords.set(t, if (runs) { ...c, seen: seen, phase: Committed } else { ...c, phase: Aborted }),
      ghost' = if (runs) commitPointSeeing(t, Shards, shards.get(s).moment, seen) else ghost,
      proved' = proved, sent' = sent,
    }
  }

  /// The leader of `s` stamps a command with a later moment: its clock
  /// moves on, which makes a version (`Clock::stamp`). Only where some
  /// value has a deadline, and only so far, to keep runs short.
  action tick(s: str): bool = {
    val held = shards.get(s)
    val v = held.version + 1
    all {
      Txns.exists(t => Lasts.get(t) < Forever),
      held.moment < Latest,
      shards' = shards.set(s, { ...held, version: v, moment: held.moment + 1, marks: held.marks.append({ at: v, moment: held.moment + 1 }) }),
      kv' = kv, coords' = coords, ghost' = ghost, proved' = proved, sent' = sent,
    }
  }

  /// `Op::Reap`: the leader of `k`'s shard removes its value, past its
  /// deadline, unless a prepared transaction holds `k`; what reads see
  /// does not change.
  action reap(k: str): bool = {
    val s = ShardOf.get(k)
    val held = shards.get(s)
    val w = writeAt(k, held.version)
    val v = held.version + 1
    val free = not(held.locks.exists(u => Reads.get(u).contains(k) or Writes.get(u).contains(k)))
    all {
      w.by != Initial,
      w.until <= held.moment,
      free,
      shards' = shards.set(s, { ...held, version: v }),
      kv' = kv.setBy(k, ws => ws.append({ at: v, by: Initial, until: Forever })),
      coords' = coords, ghost' = ghost, proved' = proved, sent' = sent,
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
      commitWhole(t),
      loseWhole(t),
      settleLost(t),
      tell(t, s),
      resolve(t, s),
      confirm(t),
      commitOne(t),
      runScript(t),
      lie(t, s),
      tick(s),
      reap(k),
    },
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/architecture.md#isolation
  //# Committed transactions are **serializable**.
  /// Every committed transaction read, on every shard, what the serial
  /// order of commit points says it should: committed transactions are
  /// serializable, each at its commit point.
  val serializable: bool = ghost.stale == Set()

  //= docs/architecture.md#transactions
  //# It cannot make shards decide differently.
  //= docs/redis.md#what-differs-from-redis
  //# An `MSET` over several shards commits all of its keys or none.
  //= docs/queries.md#where-to-ask-from
  //# A change commits on all of its shards or on none.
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

  //= docs/architecture.md#transactions
  //# This is the moment the transaction commits.
  //= docs/cluster.md#clients
  //# `committed at <version>` means that the writes are final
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
  val wholeOrNone: bool = Across.forall(t => {
    val p = Primary.get(t)
    val o = shards.get(p).outline.get(t)
    shards.get(p).decided.get(t) == Commit implies o.forall(q => and {
      shards.get(q).outline.get(t) == o,
      shards.get(q).locks.contains(t) or shards.get(q).decided.get(t) == Commit,
    })
  })

  //= docs/cluster.md#clients
  //# `committed at <version>` means that the writes are final
  /// A client told that a transaction did not commit is told the truth, for
  /// good: it may run it again.
  val final: bool = Across.forall(t =>
    coords.get(t).phase == Aborted implies shards.get(Primary.get(t)).decided.get(t) == Abort)

  /// No shard holds a part prepared whose end it could never be shown: it
  /// would hold the locks for good.
  val endable: bool = Shards.forall(s => shards.get(s).locks.forall(t => hears(s, t)))

  val safety: bool = serializable and atomic and primaryDecides and wholeOrNone and final and endable
}

/// Two shards: `x` on A, `y` and `z` on B.
///
/// - T1 writes `x` and `z`, deciding on A.
/// - T2 reads `x` and writes `y`, deciding on B.
/// - T3 and T4 both read `x` and write it, deciding on A.
/// - R reads `y` and `z` on B alone, and writes nothing.
module two {
  import lifetimes.*
  import txn(
    ShardOf = Map("x" -> "A", "y" -> "B", "z" -> "B"),
    Reads = Map("T1" -> Set(), "T2" -> Set("x"), "T3" -> Set("x"), "T4" -> Set("x"), "R" -> Set("y", "z")),
    Writes = Map("T1" -> Set("x", "z"), "T2" -> Set("y"), "T3" -> Set("x"), "T4" -> Set("x"), "R" -> Set()),
    Primary = Map("T1" -> "A", "T2" -> "B", "T3" -> "A", "T4" -> "A", "R" -> "B"),
    Lasts = Map("T1" -> Forever, "T2" -> Forever, "T3" -> Forever, "T4" -> Forever, "R" -> Forever),
    Across = Set("T1", "T2", "T3", "T4"),
    Local = Set("R"),
    One = Set(),
    Scripts = Set(),
    Watched = Set(),
    Bft = Set(),
    Deaf = Set(),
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
      .expect(shards.get("B").decided.get("T1") == Commit and kv.get("z") == List({ at: 2, by: "T1", until: Forever }) and safety)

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

  /// T1 prepares both parts at once: A refuses its part, as T3 holds its
  /// lock, and B locks the other after that. T1 aborts, and B is told so.
  run aPartPreparedBesideARefusedOneAbortsTest =
    init
      .then(begin("T3", "A"))
      .then(read("T3", "x"))
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T3", "A"))
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .expect(coords.get("T1").phase == Refusing and shards.get("B").locks == Set("T1"))
      .then(decidePrimary("T1"))
      .then(tell("T1", "B"))
      .expect(coords.get("T1").phase == Aborted and shards.get("B").locks == Set() and safety)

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
      .expect(kv.get("z") == List({ at: 2, by: "T1", until: Forever }) and safety)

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
  import lifetimes.*
  import txn(
    ShardOf = Map("x" -> "A", "z" -> "B"),
    Reads = Map("T1" -> Set(), "T2" -> Set("x"), "R" -> Set("z")),
    Writes = Map("T1" -> Set("x", "z"), "T2" -> Set("z"), "R" -> Set()),
    Primary = Map("T1" -> "A", "T2" -> "B", "R" -> "B"),
    Lasts = Map("T1" -> Forever, "T2" -> Forever, "R" -> Forever),
    Across = Set("T1", "T2"),
    Local = Set("R"),
    One = Set(),
    Scripts = Set(),
    Watched = Set(),
    Bft = Set("A", "B"),
    Deaf = Set(),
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

/// Two BFT shards, `x` on A and `z` on B, that were not introduced to each
/// other: neither believes the other's proofs.
///
/// - T1 writes `x` and `z`, deciding on A.
/// - T2 writes `z` alone, on B.
module strangers {
  import lifetimes.*
  import txn(
    ShardOf = Map("x" -> "A", "z" -> "B"),
    Reads = Map("T1" -> Set(), "T2" -> Set()),
    Writes = Map("T1" -> Set("x", "z"), "T2" -> Set("z")),
    Primary = Map("T1" -> "A", "T2" -> "B"),
    Lasts = Map("T1" -> Forever, "T2" -> Forever),
    Across = Set("T1", "T2"),
    Local = Set(),
    One = Set(),
    Scripts = Set(),
    Watched = Set(),
    Bft = Set("A", "B"),
    Deaf = Set("A", "B"),
    Untrusted = Set("T1"),
  ).*

  /// B prepares no part that A decides, and A frees its own: nothing
  /// stands in the way of another transaction on B.
  run nothingStaysLockedTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .expect(shards.get("A").locks == Set("T1") and shards.get("B").locks == Set())
      .then(tellLying("T1", "A", Abort))
      .then(begin("T2", "B"))
      .then(prepare("T2", "B"))
      .then(decidePrimary("T2"))
      .expect(shards.get("A").locks == Set() and shards.get("B").decided.get("T2") == Commit and safety)
}

/// A CFT shard A, holding `x`, and a BFT shard B, holding `z`, whose
/// terms let their spaces mix.
///
/// - T1 writes `x` and `z`, deciding on A; its coordinator cannot be
///   trusted.
/// - R reads `z` on B alone, and writes nothing.
///
/// B takes the word of T1's coordinator, as its operators agreed to when
/// they let the spaces mix: `safety` is not checked here, and the
/// scenario shows what that agreement gives up.
module mixed {
  import lifetimes.*
  import txn(
    ShardOf = Map("x" -> "A", "z" -> "B"),
    Reads = Map("T1" -> Set(), "R" -> Set("z")),
    Writes = Map("T1" -> Set("x", "z"), "R" -> Set()),
    Primary = Map("T1" -> "A", "R" -> "B"),
    Lasts = Map("T1" -> Forever, "R" -> Forever),
    Across = Set("T1"),
    Local = Set("R"),
    One = Set(),
    Scripts = Set(),
    Watched = Set(),
    Bft = Set("B"),
    Deaf = Set(),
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
/// - SW reads `x`, then writes it on A as a script that watches it:
///   `WATCH`, `GET`, then `MULTI`, `SET` and `EXEC`.
module one {
  import lifetimes.*
  import txn(
    ShardOf = Map("x" -> "A", "z" -> "B"),
    Reads = Map("T1" -> Set(), "T2" -> Set("x"), "D" -> Set("x"), "W" -> Set(), "S" -> Set("x"), "SW" -> Set("x")),
    Writes = Map("T1" -> Set("x", "z"), "T2" -> Set("x"), "D" -> Set("x"), "W" -> Set("z"), "S" -> Set("x"), "SW" -> Set("x")),
    Primary = Map("T1" -> "A", "T2" -> "A", "D" -> "A", "W" -> "B", "S" -> "A", "SW" -> "A"),
    Lasts = Map("T1" -> Forever, "T2" -> Forever, "D" -> Forever, "W" -> Forever, "S" -> Forever, "SW" -> Forever),
    Across = Set("T1", "T2"),
    Local = Set(),
    One = Set("D", "W"),
    Scripts = Set("S", "SW"),
    Watched = Set("SW"),
    Bft = Set(),
    Deaf = Set(),
    Untrusted = Set(),
  ).*

  /// D reads `x` and writes it back as one command on A: it commits.
  run oneShardCommitTest =
    init
      .then(begin("D", "A"))
      .then(read("D", "x"))
      .then(commitOne("D"))
      .expect(coords.get("D").phase == Committed and kv.get("x") == List({ at: 1, by: "D", until: Forever }) and safety)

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
      .expect(coords.get("D").phase == Aborted and kv.get("x") == List({ at: 2, by: "T2", until: Forever }) and safety)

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

  /// T2, all on A, commits in one command: a copy of it that comes later
  /// changes nothing.
  run aWholeTransactionCommitsOnceTest =
    init
      .then(begin("T2", "A"))
      .then(read("T2", "x"))
      .then(commitWhole("T2"))
      .expect(coords.get("T2").phase == Committed and kv.get("x") == List({ at: 1, by: "T2", until: Forever }) and safety)
      .then(loseWhole("T2"))
      .expect(kv.get("x").length() == 1 and safety)

  /// T2 meets T1's lock and aborts: a copy of it that comes once T1 let go
  /// must not commit, as its client may run it again.
  run aWholeTransactionRefusedStaysSoTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(begin("T2", "A"))
      .then(read("T2", "x"))
      .then(prepare("T1", "A"))
      .then(commitWhole("T2"))
      .expect(coords.get("T2").phase == Aborted and safety)
      .then(resolve("T1", "A"))
      .then(loseWhole("T2"))
      .expect(kv.get("x") == List() and safety)

  /// T2's client does not hear how it came out, and settles it: that it
  /// committed, it did.
  run aLostAnswerIsSettledTest =
    init
      .then(begin("T2", "A"))
      .then(read("T2", "x"))
      .then(loseWhole("T2"))
      .then(settleLost("T2"))
      .expect(coords.get("T2").phase == Committed and safety)

  /// The other way round: settled before the command comes, T2 aborts.
  run aCommandAfterItsAbortWritesNothingTest =
    init
      .then(begin("T2", "A"))
      .then(read("T2", "x"))
      .then(settleLost("T2"))
      .then(loseWhole("T2"))
      .expect(coords.get("T2").phase == Aborted and kv.get("x") == List() and safety)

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
      .expect(kv.get("z") == List({ at: 2, by: "T1", until: Forever }) and safety)

  /// T2 commits `x` first: S, a script, reads T2's `x` as it applies,
  /// where D's change, which read before, would write nothing.
  run aScriptReadsAsItAppliesTest =
    init
      .then(begin("T2", "A"))
      .then(read("T2", "x"))
      .then(prepare("T2", "A"))
      .then(decidePrimary("T2"))
      .then(runScript("S"))
      .expect(coords.get("S").phase == Committed and coords.get("S").seen.get("x") == "T2" and kv.get("x") == List({ at: 2, by: "T2", until: Forever }, { at: 3, by: "S", until: Forever }) and safety)

  /// T1 holds `x` locked on A: S writes nothing, even though it would
  /// read nothing stale.
  run aScriptMeetsALockTest =
    init
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(prepare("T1", "A"))
      .then(runScript("S"))
      .expect(coords.get("S").phase == Aborted and kv.get("x") == List() and safety)

  /// SW read `x` and nothing wrote it since: its script runs.
  run aWatchedScriptRunsWhileWhatItReadStandsTest =
    init
      .then(begin("SW", "A"))
      .then(read("SW", "x"))
      .then(runScript("SW"))
      .expect(coords.get("SW").phase == Committed and kv.get("x") == List({ at: 1, by: "SW", until: Forever }) and safety)

  /// S wrote `x` after SW read it: SW's script writes nothing, where an
  /// unwatched one would run.
  run aWatchedScriptAbortsOnceWhatItReadChangedTest =
    init
      .then(begin("SW", "A"))
      .then(read("SW", "x"))
      .then(runScript("S"))
      .then(runScript("SW"))
      .expect(coords.get("SW").phase == Aborted and kv.get("x") == List({ at: 1, by: "S", until: Forever }) and safety)

  /// A watched script runs only once it read what it watches.
  run aWatchedScriptReadsFirstTest =
    init
      .then(runScript("SW"))
      .fail()
}

/// Values with deadlines: `x` on A, `y` on B.
///
/// - V writes `x` on A as one command, living until moment 2: a `SET` with
///   an expiry.
/// - T1 reads `x` and writes `y`, deciding on B.
/// - S reads `x` and writes it on A, as a script, for ever.
/// - R reads `x` on A alone, and writes nothing.
module expiry {
  import lifetimes.*
  import txn(
    ShardOf = Map("x" -> "A", "y" -> "B"),
    Reads = Map("V" -> Set(), "T1" -> Set("x"), "S" -> Set("x"), "R" -> Set("x")),
    Writes = Map("V" -> Set("x"), "T1" -> Set("y"), "S" -> Set("x"), "R" -> Set()),
    Primary = Map("V" -> "A", "T1" -> "B", "S" -> "A", "R" -> "A"),
    Lasts = Map("V" -> 2, "T1" -> Forever, "S" -> Forever, "R" -> Forever),
    Across = Set("T1"),
    Local = Set("R"),
    One = Set("V"),
    Scripts = Set("S"),
    Watched = Set(),
    Bft = Set(),
    Deaf = Set(),
    Untrusted = Set(),
  ).*

  /// V's `x` at moment 0.
  action written = init
    .then(begin("V", "A"))
    .then(commitOne("V"))

  /// R reads V's `x`, which expires before R commits: R's read would
  /// differ at the newest version, so it aborts.
  run anExpiredReadAbortsTest =
    written
      .then(begin("R", "A"))
      .then(read("R", "x"))
      .expect(coords.get("R").seen.get("x") == "V")
      .then(tick("A"))
      .then(tick("A"))
      .then(confirm("R"))
      .expect(coords.get("R").phase == Aborted and safety)

  /// Read once it expired, `x` holds nothing, and the read commits.
  run anExpiredValueReadsAsNothingTest =
    written
      .then(tick("A"))
      .then(begin("R", "A"))
      .then(read("R", "x"))
      .expect(coords.get("R").seen.get("x") == "V")
      .then(tick("A"))
      .then(begin("S", "A"))
      .then(runScript("S"))
      .expect(coords.get("S").seen.get("x") == "init" and safety)

  /// The steps by which T1 reads V's `x` and is decided, the clocks going on since:
  /// random runs of all the steps seldom get there.
  action stepOfT1 = any {
    nondet t = oneOf(Set("V", "T1"))
    nondet s = oneOf(Shards)
    nondet k = oneOf(Keys)
    any {
      begin(t, s),
      read(t, k),
      prepare(t, s),
      decidePrimary(t),
      tell(t, s),
      commitOne(t),
      all { coords.get("T1").seen.get("x") == "V", tick(s) },
    }
  }

  /// T1 read V's `x` at moment 0, and both its parts are prepared.
  action held = written
    .then(begin("T1", "A"))
    .then(begin("T1", "B"))
    .then(read("T1", "x"))
    .then(prepare("T1", "A"))
    .then(prepare("T1", "B"))

  /// T1 commits at moment 0, while `x` lives, though A's clock is past the
  /// deadline by then and R found `x` gone: T1 comes before R.
  run aTransactionCommitsBeforeWhatItReadExpiresTest =
    held
      .then(tick("A"))
      .then(tick("A"))
      .then(begin("R", "A"))
      .then(read("R", "x"))
      .then(confirm("R"))
      .expect(coords.get("R").phase == Committed and coords.get("R").seen.get("x") == "init")
      .then(decidePrimary("T1"))
      .then(tell("T1", "A"))
      .expect(coords.get("T1").phase == Committed and coords.get("T1").seen.get("x") == "V" and safety)

  /// Decided at the deadline, T1 aborts: R may have found `x` gone, and
  /// commit no later.
  run aTransactionAbortsOnceWhatItReadExpiredTest =
    held
      .then(tick("B"))
      .then(tick("B"))
      .then(decidePrimary("T1"))
      .expect(coords.get("T1").phase == Aborted and safety)

  /// Once `x` expired, T1 reads nothing there, prepares, and commits.
  run aPartHoldsAnExpiredValueTest =
    written
      .then(tick("A"))
      .then(tick("A"))
      .then(begin("T1", "A"))
      .then(begin("T1", "B"))
      .then(read("T1", "x"))
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(decidePrimary("T1"))
      .expect(coords.get("T1").phase == Committed and coords.get("T1").seen.get("x") == "init" and safety)

  /// The leader reaps `x` once it expired, and not before.
  run theLeaderReapsTest =
    written
      .then(tick("A"))
      .then(tick("A"))
      .then(reap("x"))
      .expect(writeAt("x", shards.get("A").version).by == Initial and safety)

  run noReapBeforeTheDeadlineTest =
    written
      .then(tick("A"))
      .then(reap("x"))
      .fail()

  /// Nor while a prepared transaction holds `x`.
  run noReapUnderALockTest =
    written
      .then(tick("A"))
      .then(tick("A"))
      .then(begin("T1", "A"))
      .then(read("T1", "x"))
      .then(prepare("T1", "A"))
      .expect(shards.get("A").locks == Set("T1"))
      .then(reap("x"))
      .fail()
}
