// -*- mode: Bluespec; -*-

/// The fast path of a CFT shard (CURP) as `curp.qnt` has it, with what that
/// leaves out: each replica has a log of its own, a leader that others
/// replaced goes on until it hears of them, and disks lose what they held.
///
/// A replica takes a new `life` whenever its disk loses anything, and tells
/// it with each acknowledgement and each note. Until a leader that knows of
/// this life brings it its log, it is `sick`: it votes in a revival alone,
/// for which every voter votes and half of them must be well.
///
/// The writer counts the note of a witness only if it is of the leader's
/// term and of the life the leader knew of as it answered: a witness that
/// acknowledged the leader's log in that life. A witness that lost its note
/// since is sick until it holds the write in its log, as its leader hears of
/// the new life after it appended the write.
///
/// A leader answers a writer once an entry of its term is committed, so
/// whoever wins a later election holds that. A leader before it may take
/// writes still, but none of these is in the log of a later leader.
///
/// Messages arrive at once or never. `specs/raft` has them late, and has how
/// a replica gets well in detail.
module replicas {
  /// The replicas.
  const Replicas: Set[str]
  /// The writes, by id. They are all of one key.
  const Ids: Set[int]
  /// The longest a log grows.
  const MaxLog: int
  /// The last term a leader takes.
  const MaxTerm: int
  /// How often disks lose what they held.
  const MaxLosses: int

  pure val Size: int = Replicas.size()
  /// How many voters are half of them or more: as many are well in any
  /// election.
  pure val Half: int = (Size + 1) / 2
  /// How many notes make a write done: of any `Half` voters, more hold it
  /// than there are voters that do not.
  pure val Superquorum: int = (Size + Size / 2) / 2 + 1
  /// How many notes make a new leader take a write back.
  pure val Recovered: int = Superquorum + Half - Size

  /// A write, or 0 for a leader's blank.
  type Entry = { id: int, term: int }
  type Note = { id: int, term: int }
  type Replica = {
    term: int,
    leads: bool,
    // The last term in which it committed an entry as the leader.
    began: int,
    log: List[Entry],
    notes: Set[Note],
    life: int,
    sick: bool,
    // As the leader, the life in which each follower acknowledged its log.
    knows: str -> int,
  }

  var replicas: str -> Replica
  /// Each write sent, with the writes done before.
  var sent: int -> Set[int]
  /// What witnesses answered.
  var told: Set[{ id: int, by: str, term: int, life: int }]
  /// What leaders answered: that they appended a write, and whom they know.
  var offers: Set[{ id: int, by: str, term: int, knows: str -> int }]
  /// The writes done, with the term of the leader that said so.
  var done: int -> int
  var losses: int

  pure def ids(l: List[Entry]): Set[int] = l.foldl(Set(), (s, e) => s.union(Set(e.id))).exclude(Set(0))
  pure def lastTerm(l: List[Entry]): int = if (l.length() == 0) 0 else l[l.length() - 1].term
  /// Whether `b` is at least as up to date as `a`.
  pure def upToDate(a: List[Entry], b: List[Entry]): bool =
    lastTerm(a) < lastTerm(b) or (lastTerm(a) == lastTerm(b) and a.length() <= b.length())
  pure def before(l: List[Entry], x: int, y: int): bool =
    l.indices().forall(j => l[j].id != y or l.indices().exists(i => i < j and l[i].id == x))
  pure def holdsUpTo(l: List[Entry], n: int, m: List[Entry]): bool =
    l.length() >= n and l.slice(0, n) == m.slice(0, n)

  action keep: bool = all {
    sent' = sent, told' = told, offers' = offers, done' = done, losses' = losses,
  }

  action send(id: int): bool = all {
    not(sent.keys().contains(id)),
    sent' = sent.put(id, done.keys()),
    replicas' = replicas, told' = told, offers' = offers, done' = done, losses' = losses,
  }

  /// `r` notes the write `id`, if it holds no other, and tells the writer.
  action witness(r: str, id: int): bool = {
    val s = replicas.get(r)
    val held = s.notes.filter(n => n.id == id)
    all {
      sent.keys().contains(id),
      not(s.leads),
      s.notes.forall(n => n.id == id),
      val note = held.fold({ id: id, term: s.term }, (_, n) => n)
      all {
        replicas' = replicas.set(r, { ...s, notes: s.notes.union(Set(note)) }),
        told' = told.union(Set({ id: id, by: r, term: note.term, life: s.life })),
      },
      sent' = sent, offers' = offers, done' = done, losses' = losses,
    }
  }

  /// The leader `r` appends `id` on the fast path, and tells the writer.
  action accept(r: str, id: int): bool = {
    val s = replicas.get(r)
    all {
      sent.keys().contains(id),
      s.leads,
      s.began == s.term,
      not(ids(s.log).contains(id)),
      s.log.length() < MaxLog,
      replicas' = replicas.set(r, { ...s,
        log: s.log.append({ id: id, term: s.term }),
        notes: s.notes.filter(n => n.id != id).union(Set({ id: id, term: s.term })) }),
      offers' = offers.union(Set({ id: id, by: r, term: s.term, knows: s.knows })),
      sent' = sent, told' = told, done' = done, losses' = losses,
    }
  }

  /// The leader `r` appends `id` as any other write.
  action propose(r: str, id: int): bool = {
    val s = replicas.get(r)
    all {
      sent.keys().contains(id),
      s.leads,
      not(ids(s.log).contains(id)),
      s.log.length() < MaxLog,
      replicas' = replicas.set(r, { ...s, log: s.log.append({ id: id, term: s.term }) }),
      keep,
    }
  }

  /// The writer of `id` counts the notes that the leader's answer covers.
  action finish(id: int): bool = {
    nondet o = offers.oneOf()
    all {
      o.id == id,
      not(done.keys().contains(id)),
      1 + o.knows.keys().filter(u =>
        told.contains({ id: id, by: u, term: o.term, life: o.knows.get(u) })
      ).size() >= Superquorum,
      done' = done.put(id, o.term),
      replicas' = replicas, sent' = sent, told' = told, offers' = offers, losses' = losses,
    }
  }

  /// `r` takes the log of the leader `l` and acknowledges it. It is well once
  /// that one knew of its life as it sent the log.
  action follow(l: str, r: str): bool = {
    val s = replicas.get(l)
    val t = replicas.get(r)
    all {
      l != r, s.leads, t.term <= s.term, not(t.leads and t.term == s.term),
      val known = s.knows.keys().contains(r) and s.knows.get(r) == t.life
      replicas' = replicas
        .set(l, { ...s, knows: s.knows.put(r, t.life) })
        .set(r, { ...t, term: s.term, leads: false, log: s.log, sick: t.sick and not(known), knows: Map() }),
      keep,
    }
  }

  /// `r` hears of a later term, that `u` is in.
  action hear(r: str, u: str): bool = {
    val s = replicas.get(r)
    all {
      s.term < replicas.get(u).term,
      replicas' = replicas.set(r, { ...s, term: replicas.get(u).term, leads: false, knows: Map() }),
      keep,
    }
  }

  /// The leader `r` finds that a quorum holds its log up to `n`: the writes
  /// in it are done.
  action commit(r: str, n: int): bool = {
    val s = replicas.get(r)
    all {
      s.leads, 0 < n, n <= s.log.length(), s.log[n - 1].term == s.term,
      2 * Replicas.filter(u => replicas.get(u).term == s.term and holdsUpTo(replicas.get(u).log, n, s.log)).size() > Size,
      done' = ids(s.log.slice(0, n)).fold(done, (d, id) => if (d.keys().contains(id)) d else d.put(id, s.term)),
      // Those that hold it learn so, and forget their notes of it, and with a
      // leader's blank those of the terms before.
      replicas' = replicas.keys().mapBy(u => {
        val t = { ...replicas.get(u), began: if (u == r) s.term else replicas.get(u).began }
        if (t.term == s.term and holdsUpTo(t.log, n, s.log))
          { ...t, notes: t.notes.filter(m => not(ids(s.log.slice(0, n)).contains(m.id)) and m.term == s.term) }
        else t
      }),
      sent' = sent, told' = told, offers' = offers, losses' = losses,
    }
  }

  /// The disk of `r` loses its log and its notes.
  action lose(r: str): bool = {
    val s = replicas.get(r)
    all {
      losses < MaxLosses,
      losses' = losses + 1,
      replicas' = replicas.set(r, { ...s, leads: false, log: List(), notes: Set(), life: s.life + 1, sick: true, knows: Map() }),
      sent' = sent, told' = told, offers' = offers, done' = done,
    }
  }

  /// The voters `group` elect `r`, which takes back the writes that enough of
  /// those that are well noted, and then appends its blank. With a sick one
  /// among them, that takes every voter.
  action elect(r: str, group: Set[str]): bool = {
    val s = replicas.get(r)
    val well = group.filter(u => not(replicas.get(u).sick))
    val term = s.term + 1
    val noted = well.fold(Set(), (held, u) => held.union(replicas.get(u).notes.map(n => n.id)))
    val back = noted.exclude(ids(s.log)).filter(id =>
      well.filter(u => replicas.get(u).notes.exists(n => n.id == id)).size() >= Recovered)
    val log = back.fold(s.log, (l, id) => l.append({ id: id, term: term })).append({ id: 0, term: term })
    all {
      group.contains(r),
      term <= MaxTerm,
      log.length() <= MaxLog,
      if (well == group) 2 * group.size() > Size else group == Replicas and well.size() >= Half,
      group.forall(u => replicas.get(u).term < term and upToDate(replicas.get(u).log, s.log)),
      replicas' = replicas.keys().mapBy(u =>
        if (u == r) { ...s, term: term, leads: true, log: log, knows: Map() }
        else if (group.contains(u)) { ...replicas.get(u), term: term, leads: false, knows: Map() }
        else replicas.get(u)),
      keep,
    }
  }

  action init: bool = all {
    replicas' = Replicas.mapBy(_ => { term: 0, leads: false, began: 0, log: List(), notes: Set(), life: 0, sick: false, knows: Map() }),
    sent' = Map(), told' = Set(), offers' = Set(), done' = Map(), losses' = 0,
  }

  action step: bool = {
    nondet r = Replicas.oneOf()
    nondet u = Replicas.oneOf()
    nondet id = Ids.oneOf()
    nondet n = 1.to(MaxLog).oneOf()
    nondet group = Replicas.powerset().filter(g => 2 * g.size() > Size).oneOf()
    any {
      send(id),
      witness(r, id),
      witness(u, id),
      accept(r, id),
      propose(r, id),
      finish(id),
      follow(r, u),
      hear(r, u),
      commit(r, n),
      lose(r),
      elect(r, group),
    }
  }

  /// The leaders of the term in which `id` was done, or of later ones.
  def since(id: int): Set[str] =
    Replicas.filter(r => replicas.get(r).leads and replicas.get(r).term >= done.get(id))

  //= docs/cluster.md#durability
  //# as safe as `sync`
  /// Every leader holds each write that is done, from the one that said so on.
  val doneStays: bool = done.keys().forall(id =>
    since(id).forall(r => ids(replicas.get(r).log).contains(id)))

  /// And after it, those sent once it was done.
  val doneInOrder: bool = sent.keys().forall(y => sent.get(y).forall(x =>
    since(x).forall(r => before(replicas.get(r).log, x, y))))

  val safety: bool = doneStays and doneInOrder
}

/// Three replicas: every note counts.
module r3 {
  import replicas(Replicas = Set("a", "b", "c"), Ids = Set(1, 2), MaxLog = 6, MaxTerm = 3, MaxLosses = 1).*

  /// c notes a write and tells so, loses its disk and gets well before the
  /// leader hears of the write: its answer does not count.
  run aNoteThatIsGoneDoesNotCountTest =
    init
      .then(elect("a", Set("a", "b", "c")))
      .then(follow("a", "b"))
      .then(follow("a", "c"))
      .then(commit("a", 1))
      .then(send(1))
      .then(witness("c", 1))
      .then(lose("c"))
      .then(follow("a", "c"))
      .then(follow("a", "c"))
      .then(all { assert(not(replicas.get("c").sick)), accept("a", 1) })
      .then(witness("b", 1))
      .then(finish(1))
      .fail()

  /// One that loses it later is well only once its log has the write.
  run aNoteLostLaterIsInTheLogTest =
    init
      .then(elect("a", Set("a", "b", "c")))
      .then(follow("a", "b"))
      .then(follow("a", "c"))
      .then(commit("a", 1))
      .then(send(1))
      .then(witness("c", 1))
      .then(witness("b", 1))
      .then(accept("a", 1))
      .then(finish(1))
      .then(lose("c"))
      .then(follow("a", "c"))
      .then(all { assert(replicas.get("c").sick), follow("a", "c") })
      .then(elect("c", Set("b", "c")))
      .then(all { assert(safety), assert(ids(replicas.get("c").log) == Set(1)), keep, replicas' = replicas })

  /// Until then it votes in a revival alone.
  run aSickOneMakesNoQuorumTest =
    init
      .then(elect("a", Set("a", "b", "c")))
      .then(follow("a", "b"))
      .then(follow("a", "c"))
      .then(lose("c"))
      .then(elect("b", Set("b", "c")))
      .fail()

  /// While it is sick, a revival takes back what the others noted.
  run aRevivalTakesBackWhatTheOthersNotedTest =
    init
      .then(elect("a", Set("a", "b", "c")))
      .then(follow("a", "b"))
      .then(follow("a", "c"))
      .then(commit("a", 1))
      .then(send(1))
      .then(witness("c", 1))
      .then(witness("b", 1))
      .then(accept("a", 1))
      .then(finish(1))
      .then(lose("a"))
      .then(elect("b", Set("a", "b", "c")))
      .then(all { assert(safety), assert(ids(replicas.get("b").log) == Set(1)), keep, replicas' = replicas })
}

/// Four: of an even number, all have to note it.
module r4 {
  import replicas(Replicas = Set("a", "b", "c", "d"), Ids = Set(1, 2), MaxLog = 6, MaxTerm = 3, MaxLosses = 2).*

  /// Three notes are not enough: if two of those lost their disks, one of the
  /// two others alone would tell of the write.
  run threeNotesAreNotEnoughTest =
    init
      .then(elect("a", Set("a", "b", "c", "d")))
      .then(follow("a", "b"))
      .then(follow("a", "c"))
      .then(follow("a", "d"))
      .then(commit("a", 1))
      .then(send(1))
      .then(witness("b", 1))
      .then(witness("c", 1))
      .then(accept("a", 1))
      .then(finish(1))
      .fail()
}

/// Five: a write is done with four notes.
module r5 {
  import replicas(
    Replicas = Set("a", "b", "c", "d", "e"), Ids = Set(1, 2), MaxLog = 6, MaxTerm = 3, MaxLosses = 2
  ).*

  /// a leads on in term 1 while b leads term 2, with votes alone: b answers no
  /// writer yet. If it did, 1 would be done, and then a could take 2, lead
  /// again, and put 1 after it.
  run aLeaderAnswersOnceItCommittedTest =
    init
      .then(elect("a", Set("a", "b", "c", "d")))
      .then(follow("a", "b"))
      .then(follow("a", "c"))
      .then(elect("b", Set("b", "c", "d")))
      .then(send(1))
      .then(accept("b", 1))
      .fail()

  /// Two disks of five are lost: the other three tell enough of the write done,
  /// and of a later one too little.
  run aRevivalTakesBackWhatTwoToldTest =
    init
      .then(elect("a", Set("a", "b", "c", "d", "e")))
      .then(follow("a", "b"))
      .then(follow("a", "c"))
      .then(follow("a", "d"))
      .then(follow("a", "e"))
      .then(commit("a", 1))
      .then(send(1))
      .then(witness("b", 1))
      .then(witness("c", 1))
      .then(witness("d", 1))
      .then(accept("a", 1))
      .then(finish(1))
      .then(send(2))
      .then(witness("e", 2))
      .then(lose("a"))
      .then(lose("b"))
      .then(elect("c", Set("a", "b", "c", "d", "e")))
      .then(all { assert(safety), assert(ids(replicas.get("c").log) == Set(1)), keep, replicas' = replicas })
}
