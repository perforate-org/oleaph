// -*- mode: Bluespec; -*-

/// Answers that follow the data: a node keeps what a query answered, watches
/// what it read, and answers again once that changed.
///
/// `specs/snapshot` checks that a read of a moment sees one state across
/// shards; this spec takes that as given, and asks whether an answer that is
/// kept and watched is still the one that a read would give.
///
/// - A node reads a query's keys as of one moment, on every shard that has
///   some of them, and remembers which it read. Which they are depends on
///   what they hold: the grants first, then a key that says which is next.
/// - It asks the leader of each of these shards to watch what it read there,
///   since the moment up to which it knows that it stands. A leader that
///   applied a write past that moment, or no longer has the versions to tell,
///   says so at once. Else it watches, and says so.
/// - The leader tells of the first write to what it watches, with the moment
///   the write committed at, and forgets the watch: there is one notice for
///   each watch, however many writes follow. It may give a watch up for any
///   other reason (a split, a lack of memory) by telling of a change that
///   there was not.
/// - Now and then a leader tells the node its closed clock: whatever it
///   watches for the node, of what the node heard before, stands up to it.
///   What a leader tells arrives in order, or their connection is broken.
/// - Watches are in the memory of a leader. The next one has none, and the
///   node, once connected to it, asks for each of them again.
/// - A node reads a query again at any moment from that of the change on.
/// - It shows its client the answers of all its queries together, at a
///   moment at which each is known to stand.
module live {
  // ------------------------------------------------------------------
  // The keys, the transactions and the queries
  // ------------------------------------------------------------------

  /// `g` is what the grants are kept under, `x` and `y` are data.
  pure val ShardOf: str -> str = Map("g" -> "A", "x" -> "A", "y" -> "B")
  pure val Keys: Set[str] = ShardOf.keys()
  pure val Shards: Set[str] = Set("A", "B")
  /// What each transaction writes: `T` on both shards, `D` revokes.
  pure val Writes: str -> Set[str] =
    Map("T" -> Set("x", "y"), "W" -> Set("x"), "V" -> Set("y"), "D" -> Set("g"))
  pure val Txns: Set[str] = Writes.keys()
  pure val Queries: Set[str] = Set("Q", "R")
  /// The last moment a clock ticks to.
  pure val Latest: int = 6
  pure val Moments: Set[int] = 1.to(Latest)
  /// How often a query is read, and a shard changes its leader.
  pure val Turns: int = 4
  pure val Reigns: int = 2

  pure val Initial: str = "init"
  pure val Never: int = 0

  pure def shardsOf(t: str): Set[str] = Writes.get(t).map(k => ShardOf.get(k))
  pure def on(ks: Set[str], s: str): Set[str] = ks.filter(k => ShardOf.get(k) == s)
  pure def later(a: int, b: int): int = if (a > b) a else b

  /// What a query answers, and what it read for it.
  type Answer = { says: List[str], read: Set[str] }

  /// Query `q` where the keys hold `held`. `Q` reads `y` only while nobody
  /// wrote `x`; whoever may not read is answered with nothing.
  pure def answer(q: str, held: str -> str): Answer =
    if (held.get("g") != Initial) { says: List(), read: Set("g") }
    else if (q == "R") { says: List(held.get("y")), read: Set("g", "y") }
    else if (held.get("x") != Initial) { says: List(held.get("x")), read: Set("g", "x") }
    else { says: List(held.get("x"), held.get("y")), read: Set("g", "x", "y") }

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// What a leader watches: the keys that turn `turn` of a query read here,
  /// which stand since `since`.
  type Watch = { query: str, turn: int, since: int, keys: Set[str] }

  /// What a leader tells.
  type Word =
      // It watches for this turn of the query.
      Watching({ query: str, turn: int })
      // What this turn read changed, at this moment.
    | Changed({ query: str, turn: int, at: int })
      // Whatever it said it watches stands up to this moment.
    | Quiet(int)

  type Shard = {
    clock: int,
    prepared: str -> int,
    applied: List[{ by: str, at: int }],
    // The versions as of moments before it are forgotten.
    floor: int,
    // How many leaders it had, and what the leader has in memory.
    reign: int,
    watches: Set[Watch],
    // What the leader told that the node did not hear yet.
    told: List[Word],
  }

  /// What the node has of a query.
  type Held = {
    turn: int,
    // The moment it was read at.
    at: int,
    answer: Answer,
    // Up to when what it read on each shard is known to stand.
    until: str -> int,
    // The shards whose leaders said that they watch.
    watched: Set[str],
    // No earlier than when to read it next, if it changed.
    changed: int,
  }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  var shards: str -> Shard
  /// The commits, in the order they were decided (a ghost, but for a
  /// transaction's own moment).
  var commits: List[{ by: str, at: int }]
  /// The leader the node is connected to, of each shard.
  var linked: str -> int
  var held: str -> Held
  /// What the node asked leaders to watch, and has not reached them.
  var asked: Set[{ shard: str, reign: int, watch: Watch }]
  /// What the client was shown last.
  var shown: { at: int, says: str -> List[str] }

  // ------------------------------------------------------------------
  // The state as of a moment
  // ------------------------------------------------------------------

  /// What `k` holds as of `at`: what the last commit by then wrote.
  def valueAt(k: str, at: int): str =
    commits.foldl({ at: Never, by: Initial }, (last, c) =>
      if (c.at <= at and c.at >= last.at and Writes.get(c.by).contains(k)) c else last).by
  /// What `q` answers as of `at`.
  def truth(q: str, at: int): Answer = answer(q, Keys.mapBy(k => valueAt(k, at)))

  /// The last moment nothing can still commit at on a shard.
  pure def closed(sh: Shard): int =
    sh.prepared.keys().fold(sh.clock - 1, (least, t) =>
      if (sh.prepared.get(t) < least) sh.prepared.get(t) else least)

  def isCommitted(t: str): bool = commits.indices().exists(i => commits[i].by == t)

  /// What `k` holds on its own shard as of `at`: what the node reads.
  def readAt(k: str, at: int): str =
    shards.get(ShardOf.get(k)).applied.foldl({ at: Never, by: Initial }, (last, c) =>
      if (c.at <= at and c.at >= last.at and Writes.get(c.by).contains(k)) c else last).by

  // ------------------------------------------------------------------
  // A leader
  // ------------------------------------------------------------------

  /// `sh` once it applied `t`, committed at `at`: it tells of whatever it
  /// watched that `t` wrote.
  pure def applying(sh: Shard, t: str, at: int): Shard = {
    val hit = sh.watches.filter(w => w.keys.intersect(Writes.get(t)) != Set())
    {
      ...sh,
      clock: later(sh.clock, at),
      prepared: sh.prepared.keys().exclude(Set(t)).mapBy(u => sh.prepared.get(u)),
      applied: sh.applied.append({ by: t, at: at }),
      watches: sh.watches.exclude(hit),
      told: hit.fold(sh.told, (l, w) => l.append(Changed({ query: w.query, turn: w.turn, at: at }))),
    }
  }

  /// `sh` once its leader was asked for watch `w`.
  pure def watching(sh: Shard, w: Watch): Shard = {
    val past = sh.applied.foldl(Never, (at, c) =>
      if (c.at > w.since and w.keys.intersect(Writes.get(c.by)) != Set()) later(at, c.at) else at)
    if (past != Never)
      { ...sh, told: sh.told.append(Changed({ query: w.query, turn: w.turn, at: past })) }
    else if (w.since < sh.floor)
      { ...sh, told: sh.told.append(Changed({ query: w.query, turn: w.turn, at: sh.floor })) }
    else {
      ...sh,
      watches: sh.watches.union(Set(w)),
      told: sh.told.append(Watching({ query: w.query, turn: w.turn })),
    }
  }

  // ------------------------------------------------------------------
  // Actions: the shards
  // ------------------------------------------------------------------

  pure val unread: Held = {
    turn: 0, at: Never, answer: { says: List(), read: Set() },
    until: Shards.mapBy(_ => Never), watched: Set(), changed: 1,
  }

  action init = all {
    shards' = Shards.mapBy(_ => {
      clock: 1, prepared: Map(), applied: List(), floor: 0,
      reign: 0, watches: Set(), told: List(),
    }),
    commits' = List(),
    linked' = Shards.mapBy(_ => 0),
    held' = Queries.mapBy(_ => unread),
    asked' = Set(),
    shown' = { at: Never, says: Queries.mapBy(_ => List()) },
  }

  action keepNode = all { linked' = linked, held' = held, asked' = asked, shown' = shown }

  action tick(s: str): bool = all {
    shards.get(s).clock < Latest,
    shards' = shards.setBy(s, sh => { ...sh, clock: sh.clock + 1 }),
    commits' = commits,
    keepNode,
  }

  /// `s` prepares its part of `t`. Its lock keeps the others that write the
  /// same keys away.
  action prepare(t: str, s: str): bool = all {
    shardsOf(t).size() > 1,
    shardsOf(t).contains(s),
    not(isCommitted(t)),
    not(shards.get(s).prepared.keys().contains(t)),
    shards' = shards.setBy(s, sh => { ...sh, prepared: sh.prepared.put(t, sh.clock) }),
    commits' = commits,
    keepNode,
  }

  def locked(t: str): bool = shardsOf(t).exists(s =>
    shards.get(s).prepared.keys().exists(u =>
      u != t and Writes.get(u).intersect(Writes.get(t)) != Set()))

  /// `t` is decided on A, or on the only shard it writes to, which applies it.
  action commit(t: str): bool = {
    val s = if (shardsOf(t).contains("A")) "A" else "B"
    val at = shards.get(s).clock
    val moment = shardsOf(t).fold(at, (m, o) =>
      if (shards.get(o).prepared.keys().contains(t)) later(m, shards.get(o).prepared.get(t) + 1) else m)
    all {
      not(isCommitted(t)),
      not(locked(t)),
      moment <= Latest,
      shardsOf(t).size() == 1 or shardsOf(t).forall(o => shards.get(o).prepared.keys().contains(t)),
      shards' = shards.setBy(s, sh => applying(sh, t, moment)),
      commits' = commits.append({ by: t, at: moment }),
      keepNode,
    }
  }

  /// `s` is told, however late, that `t` committed.
  action tell(t: str, s: str): bool = all {
    isCommitted(t),
    shards.get(s).prepared.keys().contains(t),
    shards' = shards.setBy(s, sh =>
      applying(sh, t, commits.select(c => c.by == t).head().at)),
    commits' = commits,
    keepNode,
  }

  /// `s` forgets the versions of before its closed clock.
  action forget(s: str): bool = all {
    shards' = shards.setBy(s, sh => { ...sh, floor: later(sh.floor, closed(sh)) }),
    commits' = commits,
    keepNode,
  }

  // ------------------------------------------------------------------
  // Actions: what a leader says
  // ------------------------------------------------------------------

  /// Another replica leads `s`: it watches nothing, and what the one before
  /// told that the node has not heard is lost.
  action lead(s: str): bool = all {
    shards.get(s).reign < Reigns,
    shards' = shards.setBy(s, sh =>
      { ...sh, reign: sh.reign + 1, watches: Set(), told: List() }),
    commits' = commits,
    keepNode,
  }

  /// A request to watch reaches the leader it was sent to.
  action place(a: { shard: str, reign: int, watch: Watch }): bool = all {
    asked' = asked.exclude(Set(a)),
    shards' = if (shards.get(a.shard).reign == a.reign)
        shards.setBy(a.shard, sh => watching(sh, a.watch))
      else shards,
    commits' = commits, linked' = linked, held' = held, shown' = shown,
  }

  /// The leader of `s` tells how far nothing changed.
  action quiet(s: str): bool = all {
    shards.get(s).told.length() < 4,
    shards' = shards.setBy(s, sh => { ...sh, told: sh.told.append(Quiet(closed(sh))) }),
    commits' = commits,
    keepNode,
  }

  /// The leader gives a watch up, though nothing changed.
  action giveUp(s: str, w: Watch): bool = all {
    shards.get(s).watches.contains(w),
    shards' = shards.setBy(s, sh => {
      ...sh,
      watches: sh.watches.exclude(Set(w)),
      told: sh.told.append(Changed({ query: w.query, turn: w.turn, at: w.since })),
    }),
    commits' = commits,
    keepNode,
  }

  // ------------------------------------------------------------------
  // Actions: the node
  // ------------------------------------------------------------------

  /// What the node asks of the leader it is connected to, for `h`.
  def asking(q: str, h: Held, s: str): { shard: str, reign: int, watch: Watch } = {
    shard: s, reign: linked.get(s),
    watch: { query: q, turn: h.turn, since: h.until.get(s), keys: on(h.answer.read, s) },
  }

  /// The node reads `q` at `at`, once every shard it reads closed it, and
  /// asks for what it read to be watched.
  action read(q: str, at: int): bool = {
    val now = answer(q, Keys.mapBy(k => readAt(k, at)))
    val h = {
      turn: held.get(q).turn + 1, at: at, answer: now,
      until: Shards.mapBy(_ => at), watched: Set(), changed: Never,
    }
    all {
      held.get(q).changed != Never,
      held.get(q).turn < Turns,
      at >= held.get(q).changed,
      at >= shown.at,
      now.read.forall(k => {
        val sh = shards.get(ShardOf.get(k))
        at <= closed(sh) and at >= sh.floor
      }),
      held' = held.set(q, h),
      asked' = asked.union(now.read.map(k => asking(q, h, ShardOf.get(k)))),
      shards' = shards, commits' = commits, linked' = linked, shown' = shown,
    }
  }

  /// `h`, of query `q`, once the node heard `word` from the leader of `s`.
  pure def heard(q: str, h: Held, s: str, word: Word): Held =
    match word {
      | Watching(w) =>
          if (w.query == q and w.turn == h.turn) { ...h, watched: h.watched.union(Set(s)) } else h
      | Changed(c) =>
          if (c.query == q and c.turn == h.turn)
            { ...h, watched: h.watched.exclude(Set(s)), changed: later(h.changed, c.at) }
          else h
      | Quiet(at) =>
          if (h.watched.contains(s)) { ...h, until: h.until.setBy(s, u => later(u, at)) } else h
    }

  /// The node hears the next that the leader of `s` told.
  action hear(s: str): bool = all {
    linked.get(s) == shards.get(s).reign,
    shards.get(s).told.length() > 0,
    val word = shards.get(s).told.head()
    held' = Queries.mapBy(q => heard(q, held.get(q), s, word)),
    shards' = shards.setBy(s, sh => { ...sh, told: sh.told.tail() }),
    commits' = commits, linked' = linked, asked' = asked, shown' = shown,
  }

  /// The node finds its connection broken, and asks the leader there is now
  /// for each watch, since when it knows that it stands.
  action reconnect(s: str): bool = all {
    linked.get(s) != shards.get(s).reign,
    linked' = linked.set(s, shards.get(s).reign),
    held' = held.keys().mapBy(q => { ...held.get(q), watched: held.get(q).watched.exclude(Set(s)) }),
    val again = Queries.filter(q =>
      held.get(q).changed == Never and on(held.get(q).answer.read, s) != Set())
    asked' = asked.union(again.map(q =>
      { ...asking(q, held.get(q), s), reign: shards.get(s).reign })),
    shards' = shards, commits' = commits, shown' = shown,
  }

  /// Up to when the answer of `h` is known to stand.
  pure def standsUntil(h: Held): int =
    h.answer.read.fold(Latest + 1, (least, k) => {
      val u = h.until.get(ShardOf.get(k))
      if (u < least) u else least
    })

  /// The node shows its client every answer as of `at`.
  action show(at: int): bool = all {
    at > shown.at,
    Queries.forall(q => {
      val h = held.get(q)
      h.at != Never and h.at <= at and at <= standsUntil(h)
    }),
    shown' = { at: at, says: Queries.mapBy(q => held.get(q).answer.says) },
    shards' = shards, commits' = commits, linked' = linked, held' = held, asked' = asked,
  }

  action shardStep = {
    nondet s = oneOf(Shards)
    nondet t = oneOf(Txns)
    any { tick(s), prepare(t, s), commit(t), tell(t, s), forget(s), lead(s), quiet(s) }
  }

  action watchStep = any {
    all {
      asked != Set(),
      nondet a = oneOf(asked)
      place(a),
    },
    nondet s = oneOf(Shards)
    all {
      shards.get(s).watches != Set(),
      nondet w = oneOf(shards.get(s).watches)
      giveUp(s, w),
    },
  }

  action nodeStep = {
    nondet s = oneOf(Shards)
    nondet q = oneOf(Queries)
    nondet at = oneOf(Moments)
    any { read(q, at), hear(s), reconnect(s), show(at) }
  }

  action step = any { shardStep, watchStep, nodeStep }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// What the client is shown is what each query answers, all as of one
  /// moment, with the grants of that moment.
  //= docs/live.md#what-it-promises
  //# All answers of a connection are of the same moment, as if they had been
  //# read at once.
  val shownIsTrue: bool = shown.at != Never implies
    Queries.forall(q => shown.says.get(q) == truth(q, shown.at).says)

  /// An answer is the one of every moment the node takes it to stand at.
  val heldStands: bool = Queries.forall(q => {
    val h = held.get(q)
    h.at != Never implies h.at.to(standsUntil(h)).forall(at => truth(q, at) == h.answer)
  })

  /// Nothing the node can hear of a turn of `q`, or ask, is on its way.
  def isSettled(q: str): bool = {
    val h = held.get(q)
    and {
      h.at != Never,
      h.changed == Never,
      h.answer.read.forall(k => {
        val s = ShardOf.get(k)
        linked.get(s) == shards.get(s).reign and h.watched.contains(s)
          and shards.get(s).told.length() == 0
      }),
    }
  }

  //= docs/live.md#what-it-promises
  //# **No change is missed.**
  /// No change is missed: where nothing is on its way to or from the node,
  /// what it holds is what the shards hold.
  val noneMissed: bool = Queries.forall(q => isSettled(q) implies
    held.get(q).answer == answer(q, Keys.mapBy(k => readAt(k, Latest + 1))))

  /// A query that is not to be read again is watched, about to be, or about
  /// to hear why not: none waits for ever.
  val noneForgotten: bool = Queries.forall(q => {
    val h = held.get(q)
    h.at != Never and h.changed == Never implies
      h.answer.read.map(k => ShardOf.get(k)).forall(s => or {
        linked.get(s) != shards.get(s).reign,
        asked.exists(a => a.shard == s and a.reign == linked.get(s)
          and a.watch.query == q and a.watch.turn == h.turn),
        shards.get(s).watches.exists(w => w.query == q and w.turn == h.turn),
        shards.get(s).told.indices().exists(i => match shards.get(s).told[i] {
          | Changed(c) => c.query == q and c.turn == h.turn
          | _ => false
        }),
      })
  })

  val safety: bool = and { shownIsTrue, heldStands, noneMissed, noneForgotten }

  // Witnesses: a simulation finds a state where each is false.

  /// The client is never shown a second answer.
  val showedAChange: bool = not(shown.at != Never and shown.says.get("Q") != List(Initial, Initial))
  /// No answer is taken to stand past the moment it was read at.
  val stoodOn: bool = not(Queries.exists(q => held.get(q).at != Never and standsUntil(held.get(q)) > held.get(q).at))
  /// Nobody is refused after a grant is revoked.
  val hidAll: bool = not(shown.at != Never and shown.says.get("R") == List())
  /// No turn is watched by a second leader.
  val watchedAgain: bool = not(Shards.exists(s => shards.get(s).reign > 0 and shards.get(s).watches != Set()))

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  action placing(s: str, q: str): bool = {
    nondet a = oneOf(asked.filter(a => a.shard == s and a.watch.query == q))
    place(a)
  }
  action ticks: bool = all {
    shards' = shards.keys().mapBy(s => { ...shards.get(s), clock: shards.get(s).clock + 1 }),
    commits' = commits,
    keepNode,
  }
  /// Both queries are read at 1 and watched.
  run watched = init.then(ticks)
    .then(read("Q", 1)).then(read("R", 1))
    .then(placing("A", "Q")).then(placing("B", "Q"))
    .then(placing("A", "R")).then(placing("B", "R"))
    .then(hear("A")).then(hear("A")).then(hear("B")).then(hear("B"))

  /// A write between the read and the watch is told of at once.
  run aWriteBeforeTheWatchIsToldTest =
    init.then(ticks).then(read("R", 1)).then(commit("V"))
      .then(placing("B", "R")).then(hear("B"))
      .expect(held.get("R").changed == 2 and safety)

  /// Many writes make one notice, and the answer is that of the last.
  run oneNoticeForManyWritesTest =
    watched.then(prepare("T", "A")).then(prepare("T", "B")).then(commit("T")).then(tell("T", "B"))
      .then(commit("V"))
      .then(all { assert(shards.get("B").told.length() == 2), hear("B") }).then(hear("B"))
      .then(ticks).then(ticks)
      .then(read("R", 3))
      .expect(held.get("R").answer.says == List("V") and safety)

  /// B is told late of a commit: until then it tells of no moment past it.
  run aLateCommitHoldsTheQuietBackTest =
    watched.then(prepare("T", "A")).then(prepare("T", "B")).then(commit("T"))
      .then(tick("B")).then(tick("B")).then(quiet("B")).then(hear("B"))
      .then(all { assert(held.get("R").until.get("B") == 2), tell("T", "B") })
      .then(quiet("B"))
      .then(hear("B")).then(hear("B")).then(hear("B"))
      .expect(held.get("R").until.get("B") == 2 and held.get("R").changed == 3 and safety)

  /// Two answers are shown together only once both stand at one moment.
  run answersAreShownTogetherTest =
    watched.then(show(1)).then(commit("W")).then(ticks).then(hear("A"))
      .then(read("Q", 2))
      .then(all { assert(standsUntil(held.get("R")) == 1), quiet("A") }).then(quiet("B"))
      .then(hear("A")).then(hear("B"))
      .then(show(2))
      .expect(shown.says.get("Q") == List("W") and safety)

  /// An answer that may have changed since keeps the others from being shown.
  run answersWaitForOneAnotherTest =
    watched.then(commit("W")).then(ticks).then(hear("A")).then(read("Q", 2))
      .then(show(2).fail())

  /// The next leader watches nothing until it is asked, and then tells of
  /// what it applied before.
  run theNextLeaderTellsWhatWasLostTest =
    watched.then(commit("V")).then(lead("B")).then(ticks)
      .then(reconnect("B")).then(placing("B", "R")).then(placing("B", "Q"))
      .then(hear("B")).then(hear("B"))
      .expect(held.get("R").changed == 2 and held.get("Q").changed == 2 and safety)

  /// The next leader's word is of nothing the one before watched.
  run theNextLeadersQuietIsNotOfOldWatchesTest =
    watched.then(commit("V")).then(lead("B")).then(ticks).then(reconnect("B"))
      .then(quiet("B")).then(hear("B"))
      .expect(held.get("R").until.get("B") == 1 and safety)

  /// What a leader forgot the versions of is read again.
  run whatIsForgottenIsReadAgainTest =
    init.then(ticks).then(read("R", 1)).then(ticks).then(forget("B"))
      .then(placing("B", "R")).then(hear("B"))
      .expect(held.get("R").changed == 2 and safety)

  /// A word on an earlier turn says nothing of this one.
  run aWordOnAnEarlierTurnTest =
    init.then(ticks).then(read("Q", 1)).then(commit("W")).then(ticks)
      .then(placing("A", "Q")).then(hear("A"))
      .then(read("Q", 2))
      .then(all { assert(held.get("Q").answer.read == Set("g", "x")), placing("B", "Q") })
      .then(hear("B"))
      .expect(held.get("Q").watched == Set() and safety)

  /// Once a grant is revoked, whoever watched is shown nothing.
  run aRevokedGrantIsAChangeTest =
    watched.then(commit("D")).then(hear("A")).then(hear("A")).then(ticks)
      .then(read("Q", 2)).then(read("R", 2)).then(show(2))
      .expect(shown.says.get("R") == List() and safety)
}
