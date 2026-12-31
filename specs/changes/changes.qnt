// -*- mode: Bluespec; -*-

/// What a space changes, told to one who follows it, though its shards split
/// and hold transactions back, and a first copy of it that is made meanwhile
/// (`crates/access/client/trail`).
///
/// - Each shard keeps what it applied, by the moment it committed. It closes a
///   moment once nothing more can commit by then: a transaction that it has
///   prepared may, from the moment it was prepared at.
/// - A follower asks each shard that it knows of what changed since it last did.
///   The answer goes up to a moment that the shard closed, and says how
///   often the shard was split by then.
/// - It tells of what changed up to the earliest of those moments. If any shard
///   was split since the follower learned of the shards, another may have
///   changed something, so it learns of them again first. What it is told of
///   them may be old.
/// - The new shard tells what changed since the split alone: the one it was split
///   from tells the rest.
/// - A copy reads a key after another as of the moment up to which all is told.
///   What changes of a key that is yet to be read is not told.
module changes {
  pure val Keys: Set[str] = Set("x", "y")
  pure val Shards: Set[str] = Set("A", "B")
  pure val Writes: str -> Set[str] =
    Map("T" -> Set("x", "y"), "U" -> Set("x", "y"), "V" -> Set("y"), "W" -> Set("x"))
  pure val Txns: Set[str] = Writes.keys()
  pure val Latest: int = 6
  pure val Initial: str = "init"

  pure def later(a: int, b: int): int = if (a > b) a else b
  pure def earlier(a: int, b: int): int = if (a < b) a else b

  type Commit = { by: str, at: int }
  type Change = { key: str, commit: Commit }

  /// A shard: the moment each transaction was prepared at, and what it applied.
  type Shard = { clock: int, prepared: str -> int, applied: Set[Change] }

  /// What is known of one shard: all that it changed up to `until`, and how
  /// often it was split as the space's map has it, and as it says itself.
  type Part = { until: int, ahead: Set[Change], mapped: int, seen: int }

  var shards: str -> Shard
  /// How often A was split: B is there once it was, and holds `y` from then on.
  var splits: int
  var commits: Set[Commit]
  var parts: str -> Part
  /// All that changed up to then was told.
  var told: int
  /// What was told.
  var given: Set[Change]
  /// The keys that the copy is yet to read, and what it has of the others.
  var left: Set[str]
  var copy: str -> str

  def shardOf(key: str): str = if (key == "y" and splits > 0) "B" else "A"
  def shardsOf(t: str): Set[str] = Writes.get(t).map(k => shardOf(k))

  /// What the last of `cs` that wrote `key` by `at` is.
  pure def last(cs: Set[Commit], key: str, at: int): str =
    cs.filter(c => c.at <= at and Writes.get(c.by).contains(key))
      .fold({ at: 0, by: Initial }, (l, c) => if (c.at > l.at) c else l).by

  /// The last moment nothing can still commit at on a shard.
  pure def closed(sh: Shard): int =
    sh.prepared.keys().fold(sh.clock - 1, (least, t) =>
      earlier(least, sh.prepared.get(t) - 1))

  def isCommitted(t: str): bool = commits.exists(c => c.by == t)

  def applying(s: str, c: Commit): Shard = {
    val sh = shards.get(s)
    val own = Writes.get(c.by).filter(k => shardOf(k) == s).map(k => { key: k, commit: c })
    {
    clock: later(sh.clock, c.at + 1),
    prepared: sh.prepared.keys().exclude(Set(c.by)).mapBy(u => sh.prepared.get(u)),
    applied: sh.applied.union(own),
    }
  }

  action init = all {
    shards' = Shards.mapBy(_ => { clock: 1, prepared: Map(), applied: Set() }),
    splits' = 0,
    commits' = Set(),
    parts' = Map("A" -> { until: 0, ahead: Set(), mapped: 0, seen: 0 }),
    told' = 0,
    given' = Set(),
    left' = Keys,
    copy' = Keys.mapBy(_ => Initial),
  }

  action followerSame = all {
    parts' = parts, told' = told, given' = given, left' = left, copy' = copy,
  }
  action spaceSame = all { shards' = shards, splits' = splits, commits' = commits }

  // ------------------------------------------------------------------
  // The space
  // ------------------------------------------------------------------

  action tick(s: str): bool = all {
    shards.get(s).clock < Latest,
    shards' = shards.setBy(s, sh => { ...sh, clock: sh.clock + 1 }),
    splits' = splits, commits' = commits,
    followerSame,
  }

  action prepare(t: str, s: str): bool = all {
    shardsOf(t).size() > 1,
    shardsOf(t).contains(s),
    not(isCommitted(t)),
    shards.get(s).prepared.keys() == Set(),
    shards' = shards.setBy(s, sh => { ...sh, prepared: sh.prepared.put(t, sh.clock) }),
    splits' = splits, commits' = commits,
    followerSame,
  }

  /// `t` is decided, at no moment that one of its shards closed.
  action commit(t: str): bool = {
    val on = shardsOf(t)
    val at = on.fold(1, (m, s) => later(m,
      if (shards.get(s).prepared.keys().contains(t)) shards.get(s).prepared.get(t)
      else shards.get(s).clock))
    val c = { by: t, at: at }
    all {
      not(isCommitted(t)),
      if (on.size() == 1) on.forall(s => shards.get(s).prepared.keys() == Set())
      else on.forall(s => shards.get(s).prepared.keys() == Set(t)),
      // One commit a moment: the order of the others at it would not matter.
      not(commits.exists(o => o.at == at)),
      commits' = commits.union(Set(c)),
      shards' = if (on.size() == 1) shards.keys().mapBy(s =>
        if (on.contains(s)) applying(s, c) else shards.get(s)) else shards,
      splits' = splits,
      followerSame,
    }
  }

  /// `s` hears, however late, that `t` committed.
  action hear(t: str, s: str): bool = {
    // The only one of its own.
    nondet c = commits.filter(c => c.by == t).oneOf()
    all {
      shards.get(s).prepared.keys().contains(t),
      shards' = shards.set(s, applying(s, c)),
      splits' = splits, commits' = commits,
      followerSame,
    }
  }

  /// `y` goes to a shard of its own, which one that holds a transaction back
  /// does not let happen.
  action split: bool = all {
    splits == 0,
    shards.get("A").prepared.keys() == Set(),
    splits' = 1,
    shards' = shards.set("B", { ...shards.get("A"), applied: Set() }),
    commits' = commits,
    followerSame,
  }

  // ------------------------------------------------------------------
  // The follower
  // ------------------------------------------------------------------

  /// It learns of the shards as they were after so many splits, or fewer than
  /// there were.
  action learn(known: int): bool = all {
    known <= splits,
    parts' = parts.keys().union(if (known > 0) Shards else Set("A")).mapBy(s => {
      val part = if (parts.keys().contains(s)) parts.get(s)
        else { until: told, ahead: Set(), mapped: known, seen: known }
      { ...part, mapped: later(part.mapped, known) }
    }),
    told' = told, given' = given, left' = left, copy' = copy,
    spaceSame,
  }

  /// It asks `s` what changed up to `until`.
  action ask(s: str, until: int): bool = all {
    parts.keys().contains(s),
    val part = parts.get(s)
    val sh = shards.get(s)
    val by = earlier(until, closed(sh))
    all {
      by > part.until,
      parts' = parts.set(s, {
        until: by,
        ahead: part.ahead.union(sh.applied.filter(c => c.commit.at > part.until and c.commit.at <= by)),
        mapped: part.mapped,
        seen: splits,
      }),
    },
    told' = told, given' = given, left' = left, copy' = copy,
    spaceSame,
  }

  /// Whether no shard was split since it learned of them.
  def isMapped: bool = parts.keys().forall(s => parts.get(s).seen <= parts.get(s).mapped)

  /// It tells of what every shard told all of.
  action tell: bool = {
    val until = parts.keys().fold(Latest + 1, (least, s) => earlier(least, parts.get(s).until))
    val news = parts.keys().map(s => parts.get(s).ahead).flatten()
      .filter(c => c.commit.at <= until)
    all {
      isMapped,
      until > told,
      told' = until,
      given' = given.union(news),
      parts' = parts.keys().mapBy(s =>
        { ...parts.get(s), ahead: parts.get(s).ahead.filter(c => c.commit.at > until) }),
      copy' = Keys.mapBy(k => {
        val fresh = news.filter(n => n.key == k and not(left.contains(k))).map(n => n.commit)
        if (fresh == Set()) copy.get(k) else last(fresh, k, until)
      }),
      left' = left,
      spaceSame,
    }
  }

  /// The copy reads `key` as of the moment up to which all is told.
  action read(key: str): bool = all {
    left.contains(key),
    told > 0,
    left' = left.exclude(Set(key)),
    // The new shard has what the other held of its keys.
    copy' = copy.set(key, last(Shards.map(s => shards.get(s).applied).flatten()
      .filter(c => c.key == key).map(c => c.commit), key, told)),
    parts' = parts, told' = told, given' = given,
    spaceSame,
  }

  action step = {
    nondet s = oneOf(Shards)
    nondet t = oneOf(Txns)
    nondet until = oneOf(1.to(Latest))
    nondet known = oneOf(0.to(1))
    nondet key = oneOf(Keys)
    any {
      tick(s), prepare(t, s), commit(t), hear(t, s), split,
      learn(known), ask(s, until), ask(s, until), tell, tell, read(key),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/changes.md#what-it-promises
  //# **Nothing is missed**, though shards split, move or change their leaders.
  //= docs/changes.md#what-it-promises
  //# **The lines are in the order of their moments, and a transaction is on one
  //# line**, whichever shards it wrote to.
  /// All that changed up to the moment that it told up to was told, and so each
  /// transaction whole.
  val noneMissed: bool = commits.filter(c => c.at <= told).forall(c =>
    Writes.get(c.by).forall(k => given.contains({ key: k, commit: c })))

  /// Nothing else was, so nobody is told later of what came before.
  val noneMadeUp: bool = given.forall(n => n.commit.at <= told and commits.contains(n.commit))

  //= docs/changes.md#what-it-promises
  //# **The first copy fits what follows.** It is read in parts while others go
  //# on writing.
  /// What the copy has read is as it was at that moment.
  val copyIsTrue: bool = Keys.exclude(left).forall(k => copy.get(k) == last(commits, k, told))

  val safety: bool = noneMissed and noneMadeUp and copyIsTrue

  // Witnesses: a simulation finds a state where each is false.

  /// Nothing is told of the new shard.
  val neverOfTheNew = not(given.exists(n => shards.get("B").applied.contains(n)))
  /// A transaction across shards is never told.
  val neverAcross = not(given.exists(n =>
    n.key == "x" and shards.get("B").applied.contains({ ...n, key: "y" })))
  /// Nothing changes that was copied.
  val neverSince = not(left == Set() and commits.exists(c => c.at == told))

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  /// What one shard changed is told once it closed the moment.
  run oneShardTest =
    init.then(commit("T")).then(ask("A", 6)).then(tell)
      .expect(told == 1 and given.size() == 2 and safety)

  /// A split that the follower did not hear of holds back what it tells.
  run aSplitUnheardOfTest =
    init.then(split).then(commit("V")).then(tick("A")).then(ask("A", 6))
      .expect(not(isMapped)).then(tell.fail())

  /// Once it learns of the new shard, it tells what that changed too.
  run aSplitTest =
    init.then(split).then(commit("V")).then(tick("A")).then(ask("A", 6))
      .then(learn(0)).expect(not(isMapped))
      .then(learn(1)).expect(isMapped)
      .then(ask("B", 6)).then(tell)
      .expect(told == 1 and given.map(n => n.commit.by) == Set("V") and safety)

  /// What was changed before a split is told by the shard that was split.
  run beforeASplitTest =
    init.then(commit("V")).then(split).then(ask("A", 6)).then(learn(1))
      .then(ask("B", 6)).then(tell)
      .expect(given == Set({ key: "y", commit: { by: "V", at: 1 } }) and safety)

  /// `T` committed on both shards, and A alone heard of it.
  run aloneHeard = init.then(split).then(prepare("T", "A")).then(prepare("T", "B"))
    .then(commit("T")).then(hear("T", "A")).then(tick("B")).then(learn(1)).then(ask("A", 6))

  /// A shard that is yet to hear of a transaction closes no moment.
  run aTransactionUnheardOfTest = aloneHeard.then(ask("B", 6).fail())

  /// What one shard told of waits for the others.
  run oneShardAloneTest = aloneHeard.then(tell.fail())

  /// So a transaction is told whole.
  run aTransactionAcrossTest =
    aloneHeard.then(hear("T", "B")).then(ask("B", 6)).then(tell)
      .expect(given.size() == 2 and safety)

  /// A copy goes on from what it read, as of the moment that it told up to.
  run aCopyTest =
    init.then(commit("T")).then(ask("A", 6)).then(tell).then(commit("U")).then(read("x"))
      .expect(copy == Map("x" -> "T", "y" -> Initial))
      .then(ask("A", 6)).then(tell)
      .expect(copy == Map("x" -> "U", "y" -> Initial))
      .then(read("y"))
      .expect(copy == Map("x" -> "U", "y" -> "U") and safety)
}
