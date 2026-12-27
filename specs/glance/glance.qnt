// -*- mode: Bluespec; -*-

/// Plain reads of the newest value of a key, a round or two each and no
/// transaction, among transactions across shards whose clients are
/// answered as soon as the primary committed, before the other shards are
/// told.
///
/// A shard told late still holds the old value, with the transaction's
/// part prepared beside it. Two kinds of readers see the new one all the
/// same:
///
/// - One that asks (`glance` in
///   `crates/access/client/src/across/glance.rs`), on a crash fault tolerant
///   shard: the shard's leader answers what the key holds with every
///   transaction prepared there that writes the key (`Reply::Beside`).
///   The reader then asks each one's primary how it stands. What it read
///   counts if none had committed by then, as none had when it looked;
///   otherwise it tells the shard and looks again.
/// - One that waits, on a Byzantine fault tolerant shard, where one member proves the
///   value, which may be a little behind for anybody but the client that
///   wrote it: the client looks only once it told the shard of every
///   transaction it was answered of that writes the key. It notes each
///   shard it has yet to tell, and what changed there, before it answers,
///   and a read of those keys waits (`caught_up` in
///   `crates/access/client/src/across/telling.rs`).
///
/// The model is at the level of the protocol, as `specs/txn` is, whose
/// locks, deadlines and grounds it takes as given:
///
/// - Each transaction writes every key, one to a shard, and is prepared on
///   a shard only while no other is prepared there. Its primary may abort
///   it at any time before it commits.
/// - A value is the transaction that wrote it, and `order` holds the
///   transactions in the order they committed.
/// - A primary forgets a transaction once no shard holds a part of it
///   (`Collect`): it then answers that it may have forgotten.
/// - Each reader reads one key at a time, again and again.
///
/// The property is that a reader that asks never returns a value older
/// than what anybody was told before it started, by the answer to a
/// transaction or to a read that asks: plain reads and transactions are
/// linearizable. A reader that waits sees what its own client was
/// answered of.
module glance {
  /// The shards, each holding one key of its own name.
  const Shards: Set[str]
  const Txns: Set[str]
  /// The shard each transaction decides on.
  const Primary: str -> str
  /// The readers that ask, and those that wait.
  const Asking: Set[str]
  const Waiting: Set[str]
  /// The transactions each reader that waits is the client of.
  const Own: str -> Set[str]

  pure val Readers: Set[str] = Asking.union(Waiting)
  pure val Pairs: Set[(str, str)] = tuples(Txns, Shards)

  type Stage = Idle | Started | Looked

  type Reader = {
    stage: Stage,
    // What it reads.
    key: str,
    // How many commits it must see the effect of: those anybody, or its
    // own client, was told of when it started.
    floor: int,
    // What it found, as the commits it saw, and the transactions prepared
    // beside it.
    saw: int,
    beside: Set[str],
    // Those of them it has not asked about yet.
    left: Set[str],
  }

  /// The transactions that committed, in their order.
  var order: List[str]
  /// Those the primary aborted.
  var aborted: Set[str]
  /// Those the primary forgot.
  var forgotten: Set[str]
  /// The parts prepared and not decided there, and those that were.
  var prepared: Set[(str, str)]
  var decided: Set[(str, str)]
  /// How many commits the value each shard holds is of.
  var holds: str -> int
  /// The transactions whose client was answered.
  var answered: Set[str]
  /// How many commits anybody was told of.
  var known: int
  var readers: str -> Reader
  /// The readers that returned a value too old.
  var stale: Set[str]

  // ------------------------------------------------------------------
  // The transactions
  // ------------------------------------------------------------------

  /// Which commit `t` is, counted from one, or zero.
  def commitOf(t: str): int =
    order.indices().fold(0, (n, i) => if (order[i] == t) i + 1 else n)

  def committed(t: str): bool = commitOf(t) > 0
  def isDecided(t: str): bool = committed(t) or aborted.contains(t)

  pure def max(a: int, b: int): int = if (a > b) a else b

  action init = all {
    order' = List(),
    aborted' = Set(),
    forgotten' = Set(),
    prepared' = Set(),
    decided' = Set(),
    holds' = Shards.mapBy(_ => 0),
    answered' = Set(),
    known' = 0,
    readers' = Readers.mapBy(_ => { stage: Idle, key: "", floor: 0, saw: 0, beside: Set(), left: Set() }),
    stale' = Set(),
  }

  action txnsUnchanged = all {
    order' = order, aborted' = aborted, forgotten' = forgotten,
    prepared' = prepared, decided' = decided, holds' = holds,
  }
  action readersUnchanged = all { answered' = answered, known' = known, readers' = readers, stale' = stale }

  /// `KvState::prepare`.
  action prepare(t: str, s: str): bool = all {
    not(decided.contains((t, s))),
    not(forgotten.contains(t)),
    Txns.forall(u => not(prepared.contains((u, s)))),
    prepared' = prepared.union(Set((t, s))),
    order' = order, aborted' = aborted, forgotten' = forgotten, decided' = decided, holds' = holds,
    readersUnchanged,
  }

  /// The primary commits `t`, every part of which is prepared.
  action commit(t: str): bool = {
    val p = Primary.get(t)
    all {
      not(isDecided(t)),
      Shards.forall(s => prepared.contains((t, s))),
      order' = order.append(t),
      prepared' = prepared.exclude(Set((t, p))),
      decided' = decided.union(Set((t, p))),
      holds' = holds.set(p, order.length() + 1),
      aborted' = aborted, forgotten' = forgotten,
      readersUnchanged,
    }
  }

  /// The primary aborts `t`, for its coordinator or whoever ran into it.
  action abort(t: str): bool = {
    val p = Primary.get(t)
    all {
      not(isDecided(t)),
      aborted' = aborted.union(Set(t)),
      prepared' = prepared.exclude(Set((t, p))),
      decided' = decided.union(Set((t, p))),
      order' = order, forgotten' = forgotten, holds' = holds,
      readersUnchanged,
    }
  }

  /// Someone tells `s` how the primary decided `t`.
  action tell(t: str, s: str): bool = all {
    isDecided(t),
    not(decided.contains((t, s))),
    prepared' = prepared.exclude(Set((t, s))),
    decided' = decided.union(Set((t, s))),
    holds' = if (committed(t)) holds.set(s, commitOf(t)) else holds,
    order' = order, aborted' = aborted, forgotten' = forgotten,
    readersUnchanged,
  }

  /// `Collect`: the primary forgets `t`, which no shard holds a part of.
  action forget(t: str): bool = all {
    isDecided(t),
    Shards.forall(s => not(prepared.contains((t, s)))),
    forgotten' = forgotten.union(Set(t)),
    order' = order, aborted' = aborted, prepared' = prepared, decided' = decided, holds' = holds,
    readersUnchanged,
  }

  /// The client of `t` is answered that it committed, once the primary
  /// did: the other shards may not know yet.
  action answer(t: str): bool = all {
    committed(t),
    not(answered.contains(t)),
    answered' = answered.union(Set(t)),
    known' = max(known, commitOf(t)),
    readers' = readers, stale' = stale,
    txnsUnchanged,
  }

  // ------------------------------------------------------------------
  // The readers
  // ------------------------------------------------------------------

  /// How many commits the client of the reader `r` was answered of last.
  def own(r: str): int =
    Own.get(r).intersect(answered).fold(0, (n, t) => max(n, commitOf(t)))

  action start(r: str, k: str): bool = all {
    readers.get(r).stage == Idle,
    readers' = readers.set(r, {
      stage: Started,
      key: k,
      floor: if (Asking.contains(r)) known else own(r),
      saw: 0,
      beside: Set(),
      left: Set(),
    }),
    answered' = answered, known' = known, stale' = stale,
    txnsUnchanged,
  }

  /// What the shard answers: what the key holds, and what is prepared
  /// beside it.
  action look(r: str): bool = {
    val reader = readers.get(r)
    val beside = Txns.filter(t => prepared.contains((t, reader.key)))
    all {
      reader.stage == Started,
      Waiting.contains(r) implies Own.get(r).intersect(answered).forall(t => decided.contains((t, reader.key))),
      readers' = readers.set(r, { ...reader, stage: Looked, saw: holds.get(reader.key), beside: beside, left: beside }),
      answered' = answered, known' = known, stale' = stale,
      txnsUnchanged,
    }
  }

  /// The reader asks the primary of `t`, prepared beside what it saw, how
  /// `t` stands: it looks again if `t` committed, or may have.
  action ask(r: str, t: str): bool = {
    val reader = readers.get(r)
    val again = forgotten.contains(t) or committed(t)
    all {
      Asking.contains(r),
      reader.stage == Looked,
      reader.left.contains(t),
      readers' = readers.set(r,
        if (again) { ...reader, stage: Started, saw: 0, beside: Set(), left: Set() }
        else { ...reader, left: reader.left.exclude(Set(t)) }),
      answered' = answered, known' = known, stale' = stale,
      txnsUnchanged,
    }
  }

  /// The reader returns what it saw, once it asked about all beside it.
  /// It is too old if a commit it must see the effect of, each writing
  /// every key, is newer.
  action return(r: str): bool = {
    val reader = readers.get(r)
    all {
      reader.stage == Looked,
      Asking.contains(r) implies reader.left == Set(),
      readers' = readers.set(r, { ...reader, stage: Idle }),
      stale' = if (reader.saw < reader.floor) stale.union(Set(r)) else stale,
      known' = if (Asking.contains(r)) max(known, reader.saw) else known,
      answered' = answered,
      txnsUnchanged,
    }
  }

  action step = {
    nondet t = oneOf(Txns)
    nondet s = oneOf(Shards)
    nondet r = oneOf(Readers)
    any {
      prepare(t, s),
      commit(t),
      abort(t),
      tell(t, s),
      forget(t),
      answer(t),
      start(r, s),
      look(r),
      ask(r, t),
      return(r),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// No reader returned a value older than it must.
  val safety: bool = stale == Set()

  /// Witnesses: a reader found something prepared that had committed, one
  /// that had not, and a client was answered before a shard was told.
  val neverMetCommitted: bool = not(Asking.exists(r => readers.get(r).left.exists(t => committed(t))))
  val neverMetOpen: bool = not(Asking.exists(r => readers.get(r).left.exists(t => not(isDecided(t)))))
  val neverEarly: bool = not(answered.exists(t => Shards.exists(s => prepared.contains((t, s)))))
}

/// Two shards, `A` and `B`; `T1` decides on `A` and `T2` on `B`. The
/// readers `P` and `Q` ask; `W`, the client of `T1`, waits.
module g2 {
  import glance(
    Shards = Set("A", "B"),
    Txns = Set("T1", "T2"),
    Primary = Map("T1" -> "A", "T2" -> "B"),
    Asking = Set("P", "Q"),
    Waiting = Set("W"),
    Own = Map("W" -> Set("T1")),
  ).*

  /// `T1` committed on `A`, and `B` does not know.
  action stranded = init
    .then(prepare("T1", "A"))
    .then(prepare("T1", "B"))
    .then(commit("T1"))

  /// `P` reads `B` after `T1`'s client was answered: it finds the old
  /// value with `T1` beside it, learns that it committed, and returns the
  /// new one once `B` was told.
  run aReaderLearnsOfACommitTest =
    stranded
      .then(answer("T1"))
      .then(start("P", "B"))
      .then(look("P"))
      .expect(readers.get("P").saw == 0 and readers.get("P").left == Set("T1"))
      .then(ask("P", "T1"))
      .expect(readers.get("P").stage == Started)
      .then(tell("T1", "B"))
      .then(look("P"))
      .then(return("P"))
      .expect(readers.get("P").saw == 1 and safety)

  /// It returns nothing before it asked.
  run aReaderAsksFirstTest =
    stranded
      .then(answer("T1"))
      .then(start("P", "B"))
      .then(look("P"))
      .then(return("P"))
      .fail()

  /// `P` reads the new value on `A`, and `Q` then reads `B`: not the old
  /// one, though nobody was answered of `T1`.
  run aReadAfterAReadIsNoOlderTest =
    stranded
      .then(start("P", "A"))
      .then(look("P"))
      .then(return("P"))
      .expect(known == 1)
      .then(start("Q", "B"))
      .then(look("Q"))
      .then(return("Q"))
      .fail()

  /// `T1` is still open when `P` asks: the old value counts, although
  /// `T1` commits before `P` returns.
  run theOldValueCountsWhileOpenTest =
    init
      .then(prepare("T1", "A"))
      .then(prepare("T1", "B"))
      .then(start("P", "B"))
      .then(look("P"))
      .then(ask("P", "T1"))
      .then(commit("T1"))
      .then(answer("T1"))
      .then(return("P"))
      .expect(readers.get("P").saw == 0 and safety)

  /// `T1` committed, `B` was told, and `A` forgot it, all after `P`
  /// looked: `P` looks again.
  run aForgottenOneIsLookedAtAgainTest =
    stranded
      .then(answer("T1"))
      .then(start("P", "B"))
      .then(look("P"))
      .then(tell("T1", "B"))
      .then(forget("T1"))
      .then(ask("P", "T1"))
      .expect(readers.get("P").stage == Started)

  /// A transaction that aborted leaves the old value.
  run anAbortedOneLeavesTheOldValueTest =
    init
      .then(prepare("T1", "B"))
      .then(abort("T1"))
      .then(start("P", "B"))
      .then(look("P"))
      .then(ask("P", "T1"))
      .then(return("P"))
      .expect(readers.get("P").saw == 0 and safety)

  /// `W` was answered of `T1`: it does not look before it told `B`.
  run aClientWaitsForItsOwnTest =
    stranded
      .then(answer("T1"))
      .then(start("W", "B"))
      .then(look("W"))
      .fail()
}
