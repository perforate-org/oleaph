// -*- mode: Bluespec; -*-

/// The fast path of a CFT shard (CURP): a write that conflicts with
/// nothing pending is done in one round trip, once the leader appended it
/// and a superquorum of replicas, its witnesses, recorded it, before the
/// log commits it. A new leader takes back every such write from the
/// records of the quorum that elected it.
///
/// A writer sends its write to the leader and to every replica at once.
/// A replica records it if no write it holds touches the same key, and
/// says so. The leader appends it to its log if no write it holds does,
/// and records it too. The writer counts the records: with the leader's
/// and a superquorum's, f + ⌈f/2⌉ + 1 of n = 2f + 1, the write is done.
/// Short of that, it waits for the log to commit the write, as any other.
/// A replica forgets a record once the log committed its write. A new
/// leader gathers the records of the quorum that voted for it, and
/// appends each write that ⌈f/2⌉ + 1 of them hold and its log lacks, and
/// then a blank entry: once the blank commits, every write done before
/// its term has, and a replica forgets the records of earlier terms.
///
/// A writer may give up on a write it did not hear was done: it may or
/// may not apply. Each write names those its writer gave up on before it
/// sent it, and the state applies none of them after it applied that
/// write, though a new leader may take one back from the records.
///
/// The leader may drop a write its log does not hold, such as one whose
/// writer reached the witnesses but not the leader: it appends a drop
/// entry, and turns the write down from then on. The state applies no
/// write after a drop of it, and once the drop commits, the replicas
/// forget their records of it, so a write that was never done does not
/// linger until the next leader takes it back.
///
/// The model is at the level of one shard's log, its leaders and the
/// records of its replicas, as `specs/early` is:
///
/// - The log commits one entry at a time, in order, and never loses what
///   it committed (`specs/raft` checks that it does not).
/// - A new leader keeps the log up to some index at or past the commit
///   and loses the rest; the quorum that voted for it is any one.
/// - A write touches one key and has an id; it is sent once. The slow
///   path is the leader appending it as any proposal.
/// - A read at the leader waits until the log committed every write of
///   its key the log holds.
///
/// The properties are that a write done stays in the log, that two
/// writes of a key are in the order they were done in, that a read sees
/// every write of its key done before it, that the state applies every
/// write done, and none given up on after a write sent after that.
module curp {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The replicas, n = 2f + 1 of them.
  const Replicas: Set[str]
  /// The writes, by id.
  const Ids: Set[int]
  /// The highest key.
  const MaxKey: int
  /// The longest the log grows.
  const MaxLog: int
  /// The last term a leader takes.
  const MaxTerm: int

  pure val Keys: Set[int] = 1.to(MaxKey)
  /// f, the replicas that may fail.
  pure val Faults: int = (Replicas.size() - 1) / 2
  /// How many replicas elect a leader: f + 1.
  pure val Quorum: int = Faults + 1
  /// How many records make a write done: f + ⌈f/2⌉ + 1.
  pure val Superquorum: int = Faults + (Faults + 1) / 2 + 1
  /// How many of a quorum's records make a new leader take a write back:
  /// ⌈f/2⌉ + 1.
  pure val Recovered: int = (Faults + 1) / 2 + 1

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// An entry: a write's id and key, 0 and 0 for a leader's blank, and
  /// -id and 0 for the drop of a write.
  type Entry = { id: int, key: int, term: int }

  /// A read: its key, how far the log was committed, and the writes done
  /// before it.
  type Read = { key: int, at: int, after: Set[int] }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The leader's log; the entry at index `i` is `log[i - 1]`.
  var log: List[Entry]
  /// How far the log is committed.
  var commit: int
  /// The leader's term.
  var term: int
  /// The leader.
  var leader: str
  /// Each write sent: its key, the writes done before it was sent, and
  /// those its writer had given up on.
  var sent: int -> { key: int, after: Set[int], givenUp: Set[int] }
  /// The writes their writer gave up on.
  var given: Set[int]
  /// Each replica's records: the writes it witnessed, by id, each with
  /// the term it was in when it did.
  var records: str -> (int -> int)
  /// The term each replica is in: the last it voted in.
  var seen: str -> int
  /// The writes a leader appended on the fast path, with its term.
  var fast: int -> int
  /// The writes done.
  var done: Set[int]
  /// The reads.
  var reads: Set[Read]

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  /// The ids in `entries`.
  pure def ids(entries: List[Entry]): Set[int] =
    entries.foldl(Set(), (s, e) => if (e.id > 0) s.union(Set(e.id)) else s)

  /// The ids `entries` drop.
  pure def drops(entries: List[Entry]): Set[int] =
    entries.foldl(Set(), (s, e) => if (e.id < 0) s.union(Set(-e.id)) else s)

  /// The index of the write `id` in `entries`, or 0.
  pure def indexOf(entries: List[Entry], id: int): int =
    entries.indices().fold(0, (found, i) => if (entries[i].id == id) i + 1 else found)

  /// The ids the log committed.
  def committed: Set[int] = ids(log.slice(0, commit))

  /// The writes the state applies of `entries`, in order: each once,
  /// unless a write applied before named it as given up on, or a drop
  /// before dropped it.
  pure def appliedOf(entries: List[Entry], sentNow: int -> { key: int, after: Set[int], givenUp: Set[int] }): List[int] =
    entries.foldl({ applied: List(), held: Set() }, (acc, e) =>
      if (e.id == 0) acc
      else if (e.id < 0) acc.with("held", acc.held.union(Set(-e.id)))
      else {
        val held = acc.held.union(sentNow.get(e.id).givenUp)
        if (held.contains(e.id)) acc.with("held", held)
        else { applied: acc.applied.append(e.id), held: held.union(Set(e.id)) }
      }
    ).applied

  /// The writes the state applied, in order.
  def applied: List[int] = appliedOf(log.slice(0, commit), sent)

  /// The writes the log committed a drop of.
  def dropped: Set[int] = drops(log.slice(0, commit))

  /// The term of the last blank entry the log committed, or 0.
  def settledTerm: int =
    log.slice(0, commit).foldl(0, (t, e) => if (e.id == 0) e.term else t)

  /// Whether `id`'s key is that of a write in `held`.
  def clashes(id: int, held: Set[int]): bool =
    held.exists(other => other != id and sent.get(other).key == sent.get(id).key)

  /// Whether the log holds a write of `key` it has not committed.
  def pending(key: int): bool =
    log.indices().exists(i => i >= commit and log[i].key == key)

  /// How many replicas of `group` hold a record of `id`.
  def holders(group: Set[str], id: int): int =
    group.filter(r => records.get(r).keys().contains(id)).size()

  /// How many replicas recorded `id` in term `t`.
  def recordedIn(id: int, t: int): int =
    Replicas.filter(r => records.get(r).keys().contains(id) and records.get(r).get(id) == t).size()

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  /// A writer sends the write `id` of `k`.
  action send(id: int, k: int): bool = all {
    not(sent.keys().contains(id)),
    sent' = sent.put(id, { key: k, after: done, givenUp: given }),
    log' = log,
    commit' = commit,
    term' = term,
    leader' = leader,
    records' = records,
    seen' = seen,
    fast' = fast,
    done' = done,
    reads' = reads,
    given' = given,
  }

  /// Replica `r` records the write `id` in its term, if it holds no other
  /// of its key.
  action witness(r: str, id: int): bool = all {
    sent.keys().contains(id),
    r != leader,
    not(records.get(r).keys().contains(id)),
    not(clashes(id, records.get(r).keys())),
    records' = records.setBy(r, held => held.put(id, seen.get(r))),
    seen' = seen,
    log' = log,
    commit' = commit,
    term' = term,
    leader' = leader,
    sent' = sent,
    fast' = fast,
    done' = done,
    reads' = reads,
    given' = given,
  }

  /// The leader appends the write `id` on the fast path, and records it.
  /// It need not turn down a write of a key it holds another of: the
  /// witnesses that hold the other do.
  action accept(id: int): bool = all {
    sent.keys().contains(id),
    not(ids(log).contains(id)),
    not(drops(log).contains(id)),
    log.length() < MaxLog,
    log' = log.append({ id: id, key: sent.get(id).key, term: term }),
    records' = records.setBy(leader, held => held.put(id, term)),
    seen' = seen,
    fast' = fast.put(id, term),
    commit' = commit,
    term' = term,
    leader' = leader,
    sent' = sent,
    done' = done,
    reads' = reads,
    given' = given,
  }

  /// The leader appends the write `id` on the slow path.
  action propose(id: int): bool = all {
    sent.keys().contains(id),
    not(ids(log).contains(id)),
    log.length() < MaxLog,
    log' = log.append({ id: id, key: sent.get(id).key, term: term }),
    records' = records,
    seen' = seen,
    fast' = fast,
    commit' = commit,
    term' = term,
    leader' = leader,
    sent' = sent,
    done' = done,
    reads' = reads,
    given' = given,
  }

  /// The write `id` a leader appended on the fast path is done: a
  /// superquorum, that leader among it, recorded it in that leader's term.
  action finish(id: int): bool = all {
    fast.keys().contains(id),
    recordedIn(id, fast.get(id)) >= Superquorum,
    not(done.contains(id)),
    not(given.contains(id)),
    done' = done.union(Set(id)),
    log' = log,
    commit' = commit,
    term' = term,
    leader' = leader,
    sent' = sent,
    records' = records,
    seen' = seen,
    fast' = fast,
    reads' = reads,
    given' = given,
  }

  /// The log commits its next entry; a write it holds is done.
  action advance: bool = all {
    commit < log.length(),
    commit' = commit + 1,
    done' = if (log[commit].id <= 0 or given.contains(log[commit].id)
                or appliedOf(log.slice(0, commit + 1), sent).length() == applied.length()) done
            else done.union(Set(log[commit].id)),
    log' = log,
    term' = term,
    leader' = leader,
    sent' = sent,
    records' = records,
    seen' = seen,
    fast' = fast,
    reads' = reads,
    given' = given,
  }

  /// Replica `r` forgets its record of `id`, which the log committed, or
  /// committed a drop of.
  action forget(r: str, id: int): bool = all {
    records.get(r).keys().contains(id),
    committed.union(dropped).contains(id),
    records' = records.setBy(r, held => held.keys().exclude(Set(id)).mapBy(k => held.get(k))),
    seen' = seen,
    log' = log,
    commit' = commit,
    term' = term,
    leader' = leader,
    sent' = sent,
    fast' = fast,
    done' = done,
    reads' = reads,
    given' = given,
  }

  /// Replica `r` forgets its record of `id`, made in a term before that of
  /// a blank entry the log committed: every write done before that term
  /// committed before the blank.
  action sweep(r: str, id: int): bool = all {
    records.get(r).keys().contains(id),
    records.get(r).get(id) < settledTerm,
    records' = records.setBy(r, held => held.keys().exclude(Set(id)).mapBy(k => held.get(k))),
    seen' = seen,
    log' = log,
    commit' = commit,
    term' = term,
    leader' = leader,
    sent' = sent,
    fast' = fast,
    done' = done,
    reads' = reads,
    given' = given,
  }

  /// The leader drops the write `id`, which its log does not hold.
  action drop(id: int): bool = all {
    sent.keys().contains(id),
    not(ids(log).contains(id)),
    not(drops(log).contains(id)),
    log.length() < MaxLog,
    log' = log.append({ id: -id, key: 0, term: term }),
    records' = records,
    seen' = seen,
    fast' = fast,
    commit' = commit,
    term' = term,
    leader' = leader,
    sent' = sent,
    done' = done,
    reads' = reads,
    given' = given,
  }

  /// The writer of `id` gives up on it, not having heard it was done.
  action giveUp(id: int): bool = all {
    sent.keys().contains(id),
    not(done.contains(id)),
    not(given.contains(id)),
    given' = given.union(Set(id)),
    records' = records,
    seen' = seen,
    log' = log,
    commit' = commit,
    term' = term,
    leader' = leader,
    sent' = sent,
    fast' = fast,
    done' = done,
    reads' = reads,
  }

  /// The writes `quorum`'s records give back to a leader that kept
  /// `kept` of the log.
  def recovered(quorum: Set[str], kept: List[Entry]): Set[int] =
    quorum
      .fold(Set(), (heard, r) => heard.union(records.get(r).keys()))
      .filter(id => holders(quorum, id) >= Recovered and not(ids(kept).contains(id)))
      .exclude(drops(kept))

  /// `chosen`, voted for by `quorum`, leads: it keeps the log up to `kept`,
  /// at or past the commit, appends the writes the quorum's records give
  /// back, and then a blank entry in its term.
  action elect(chosen: str, quorum: Set[str], kept: int): bool = {
    val prefix = log.slice(0, kept)
    val back = recovered(quorum, prefix)
    all {
      term < MaxTerm,
      quorum.size() == Quorum,
      quorum.contains(chosen),
      commit <= kept,
      kept <= log.length(),
      kept + 1 + back.size() <= MaxLog,
      log' = back.fold(
        prefix,
        (l, id) => l.append({ id: id, key: sent.get(id).key, term: term + 1 })
      ).append({ id: 0, key: 0, term: term + 1 }),
      term' = term + 1,
      leader' = chosen,
      seen' = seen.keys().mapBy(r => if (quorum.contains(r)) term + 1 else seen.get(r)),
      commit' = commit,
      sent' = sent,
      records' = records,
      fast' = fast,
      done' = done,
      reads' = reads,
      given' = given,
    }
  }

  /// The leader reads `k`, once the log committed every write of `k` it
  /// holds.
  action read(k: int): bool = all {
    not(pending(k)),
    reads' = reads.union(Set({ key: k, at: commit, after: done })),
    given' = given,
    log' = log,
    commit' = commit,
    term' = term,
    leader' = leader,
    sent' = sent,
    records' = records,
    seen' = seen,
    fast' = fast,
    done' = done,
  }

  /// The shard starts with `first` leading.
  action start(first: str): bool = all {
    log' = [{ id: 0, key: 0, term: 1 }],
    commit' = 0,
    term' = 1,
    leader' = first,
    sent' = Map(),
    records' = Replicas.mapBy(_ => Map()),
    seen' = Replicas.mapBy(_ => 1),
    fast' = Map(),
    done' = Set(),
    reads' = Set(),
    given' = Set(),
  }

  action init: bool = {
    nondet first = Replicas.oneOf()
    start(first)
  }

  action step: bool = {
    nondet r = Replicas.oneOf()
    nondet id = Ids.oneOf()
    nondet k = Keys.oneOf()
    nondet quorum = Replicas.powerset().filter(q => q.size() == Quorum).oneOf()
    nondet chosen = quorum.oneOf()
    nondet kept = 0.to(MaxLog).oneOf()
    any {
      send(id, k),
      witness(r, id),
      accept(id),
      propose(id),
      finish(id),
      advance,
      forget(r, id),
      sweep(r, id),
      drop(id),
      giveUp(id),
      elect(chosen, quorum, kept),
      read(k),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/cluster.md#durability
  //# as safe as `sync`
  /// A write done is in the log.
  val doneStays: bool = done.subseteq(ids(log))

  /// Of two writes of a key, the one sent after the other was done comes
  /// after it in the log.
  val doneInOrder: bool =
    sent.keys().forall(later => {
      val i = indexOf(log, later)
      i == 0 or sent.get(later).after.forall(earlier =>
        sent.get(earlier).key != sent.get(later).key
          or (indexOf(log, earlier) > 0 and indexOf(log, earlier) < i)
      )
    })

  /// A read sees every write of its key done before it.
  val readsSeeDone: bool =
    reads.forall(r => r.after.forall(id =>
      sent.get(id).key != r.key or (indexOf(log, id) > 0 and indexOf(log, id) <= r.at)
    ))

  /// The log holds each write once.
  val once: bool = log.indices().forall(i =>
    log.indices().forall(j => i == j or log[i].id == 0 or log[i].id != log[j].id)
  )

  /// The state applies every write done that the log committed.
  val doneApplies: bool = done.forall(id =>
    not(committed.contains(id)) or applied.indices().exists(i => applied[i] == id)
  )

  /// The state applies no write after one sent once its writer had given
  /// up on it.
  val givenUpStaysBehind: bool = applied.indices().forall(i =>
    applied.indices().forall(j => j <= i or not(sent.get(applied[i]).givenUp.contains(applied[j])))
  )

  /// No write is done once the log committed a drop of it.
  val droppedNotDone: bool = dropped.forall(id => not(done.contains(id)))

  val safety: bool =
    doneStays and doneInOrder and readsSeeDone and once and doneApplies and givenUpStaysBehind
      and droppedNotDone

  // Witnesses: a simulation finds a state where each is false.
  /// A write done on the fast path before the log committed it.
  val doneFast: bool = not(done.exists(id => not(committed.contains(id))))
  /// A write given up on that the log committed after a later write that
  /// named it, which the state does not apply.
  val givenUpHeld: bool = not(log.slice(0, commit).indices().exists(i =>
    log[i].id > 0 and log.slice(0, i).indices().exists(j =>
      log[j].id > 0 and sent.get(log[j].id).givenUp.contains(log[i].id)
    )
  ))
  /// A write the witnesses recorded that the log committed a drop of.
  val droppedRecorded: bool = not(dropped.exists(id => holders(Replicas, id) > 0))
  /// A write done on the fast path, taken back by a new leader.
  val takenBack: bool = not(done.exists(id =>
    fast.keys().contains(id) and log.indices().exists(i => log[i].id == id and log[i].term > fast.get(id))
  ))
}

/// Three replicas (f = 1, a superquorum of all three), two writes, one key.
module n3 {
  import curp(
    Replicas = Set("a", "b", "c"), Ids = Set(1, 2), MaxKey = 1, MaxLog = 5, MaxTerm = 3
  ).*

  /// A write the leader and both others recorded is done before it commits,
  /// and a read waits for the commit.
  run aWriteIsDoneInOneRoundTripTest =
    start("a")
      .then(send(1, 1))
      .then(accept(1))
      .then(witness("b", 1))
      .then(witness("c", 1))
      .then(finish(1))
      .then(all { assert(done == Set(1)), assert(committed == Set()), assert(safety), send(2, 1) })

  /// A read of a write done on the fast path waits for the log to commit it.
  run aReadWaitsForTheWriteDoneTest =
    start("a")
      .then(send(1, 1))
      .then(accept(1))
      .then(witness("b", 1))
      .then(witness("c", 1))
      .then(finish(1))
      .then(read(1))
      .fail()

  /// One replica short, it is not done until the log commits it.
  run aWriteShortOfTheSuperquorumWaitsTest =
    start("a")
      .then(send(1, 1))
      .then(accept(1))
      .then(witness("b", 1))
      .then(finish(1))
      .fail()

  /// A new leader takes back a write done on the fast path that the log
  /// lost.
  run aNewLeaderTakesBackTheWriteDoneTest =
    start("a")
      .then(send(1, 1))
      .then(accept(1))
      .then(witness("b", 1))
      .then(witness("c", 1))
      .then(finish(1))
      .then(elect("b", Set("b", "c"), 0))
      .then(all { assert(ids(log) == Set(1)), assert(safety), advance })
      .then(advance)
      .then(all { assert(committed == Set(1)), read(1) })
      .then(all { assert(safety), assert(reads.size() == 1), send(2, 1) })

  /// A write given up on, which a new leader takes back after a later
  /// write that named it committed, changes nothing.
  run aWriteGivenUpOnDoesNotApplyAfterALaterOneTest =
    start("a")
      .then(send(1, 1))
      .then(witness("b", 1))
      .then(witness("c", 1))
      .then(giveUp(1))
      .then(send(2, 1))
      .then(propose(2))
      .then(advance)
      .then(advance)
      .then(elect("b", Set("b", "c"), 2))
      .then(all { assert(ids(log) == Set(1, 2)), assert(log[log.length() - 1].id == 0), advance })
      .then(advance)
      .then(all { assert(committed == Set(1, 2)), assert(applied == [2]), assert(safety), read(1) })

  /// A writer does not count a write it gave up on as done.
  run aWriteGivenUpOnIsNotDoneTest =
    start("a")
      .then(send(1, 1))
      .then(accept(1))
      .then(witness("b", 1))
      .then(witness("c", 1))
      .then(giveUp(1))
      .then(finish(1))
      .fail()

  /// Once a new leader's blank entry commits, a replica forgets its
  /// records of earlier terms.
  run aRecordOfAnEarlierTermGoesOnceTheBlankCommitsTest =
    start("a")
      .then(send(1, 1))
      .then(witness("b", 1))
      .then(advance)
      .then(elect("c", Set("c", "a"), 1))
      .then(advance)
      .then(all { assert(settledTerm == 2), sweep("b", 1) })
      .then(all { assert(records.get("b") == Map()), assert(safety), read(1) })

  /// Not before.
  run aRecordStaysUntilABlankOfALaterTermCommitsTest =
    start("a")
      .then(send(1, 1))
      .then(witness("b", 1))
      .then(advance)
      .then(elect("c", Set("c", "a"), 1))
      .then(sweep("b", 1))
      .fail()

  /// Nor a record of the blank's own term.
  run aRecordOfTheBlanksTermStaysTest =
    start("a")
      .then(send(1, 1))
      .then(advance)
      .then(elect("c", Set("c", "b"), 1))
      .then(witness("b", 1))
      .then(advance)
      .then(sweep("b", 1))
      .fail()

  /// A write the leader did not hear of, dropped, never applies: not even
  /// when a new leader that kept the drop hears of it on the slow path.
  run aDroppedWriteNeverAppliesTest =
    start("a")
      .then(send(1, 1))
      .then(witness("b", 1))
      .then(witness("c", 1))
      .then(drop(1))
      .then(advance)
      .then(advance)
      .then(all { assert(dropped == Set(1)), forget("b", 1) })
      .then(elect("c", Set("c", "a"), 2))
      .then(all { assert(ids(log) == Set()), propose(1) })
      .then(advance)
      .then(advance)
      .then(all { assert(committed == Set(1)), assert(applied == []), assert(done == Set()), assert(safety), read(1) })

  /// The leader turns down a write it dropped on the fast path.
  run aDroppedWriteIsNotAcceptedTest =
    start("a")
      .then(send(1, 1))
      .then(drop(1))
      .then(accept(1))
      .fail()

  /// A replica keeps its record until the drop commits.
  run aRecordOfADroppedWriteStaysUntilTheDropCommitsTest =
    start("a")
      .then(send(1, 1))
      .then(witness("b", 1))
      .then(drop(1))
      .then(forget("b", 1))
      .fail()

  /// The leader does not drop a write its log holds.
  run aWriteTheLogHoldsIsNotDroppedTest =
    start("a")
      .then(send(1, 1))
      .then(accept(1))
      .then(drop(1))
      .fail()

  /// A replica that holds a write of the key turns down another.
  run aClashIsNotRecordedTest =
    start("a")
      .then(send(1, 1))
      .then(send(2, 1))
      .then(witness("b", 1))
      .then(witness("b", 2))
      .fail()
}

/// Five replicas (f = 2, a superquorum of four, two records of a quorum
/// of three take a write back), three writes, two keys.
module n5 {
  import curp(
    Replicas = Set("a", "b", "c", "d", "e"), Ids = Set(1, 2, 3), MaxKey = 2, MaxLog = 6, MaxTerm = 3
  ).*

  /// Four records make a write done; any quorum of three holds two of them.
  run aQuorumHoldsTwoRecordsOfAWriteDoneTest =
    start("a")
      .then(send(1, 1))
      .then(accept(1))
      .then(witness("b", 1))
      .then(witness("c", 1))
      .then(witness("d", 1))
      .then(finish(1))
      .then(elect("e", Set("e", "c", "b"), 0))
      .then(all { assert(ids(log) == Set(1)), assert(safety), advance })

  /// A write a replica holds blocks another of its key there; the one the
  /// others turned down is not taken back, and is done in the order sent.
  run aWriteTurnedDownByOneIsNotTakenBackTest =
    start("a")
      .then(send(1, 1))
      .then(accept(1))
      .then(witness("b", 1))
      .then(witness("c", 1))
      .then(witness("d", 1))
      .then(finish(1))
      .then(send(2, 1))
      .then(witness("e", 2))
      .then(elect("e", Set("e", "c", "d"), 0))
      .then(all { assert(ids(log) == Set(1)), assert(safety), advance })

  /// A replica that voted for a new leader records a write of the last
  /// one in its new term: it does not count, as the new leader did not
  /// take the write back.
  run aRecordAfterTheVoteDoesNotCountTest =
    start("a")
      .then(send(1, 1))
      .then(accept(1))
      .then(witness("b", 1))
      .then(elect("e", Set("e", "c", "d"), 0))
      .then(all { assert(ids(log) == Set()), witness("c", 1) })
      .then(witness("d", 1))
      .then(finish(1))
      .fail()

  /// A replica keeps its record until the log commits the write.
  run aRecordStaysUntilTheCommitTest =
    start("a")
      .then(send(1, 1))
      .then(accept(1))
      .then(forget("a", 1))
      .fail()

  /// A new leader does not append again a write its log holds.
  run aWriteTheLogHoldsIsNotTakenBackAgainTest =
    start("a")
      .then(send(1, 1))
      .then(accept(1))
      .then(witness("b", 1))
      .then(witness("c", 1))
      .then(witness("d", 1))
      .then(finish(1))
      .then(advance)
      .then(advance)
      .then(elect("e", Set("e", "c", "d"), 2))
      .then(all { assert(log.length() == 3), assert(safety), advance })
}
