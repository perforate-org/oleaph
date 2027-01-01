// -*- mode: Bluespec; -*-

/// Whether what was read once is still so: a page that a node keeps of an
/// app, and serves for as long as nothing changes that the app read for it.
///
/// `live` takes an answer to stand up to a moment, which is some time before
/// now. Whoever changed something and then looks at a page wants more: to see
/// that. The node cannot ask for it by its own clock, which may be late, and
/// may not have the shards close a moment for each view. So it asks them for
/// all that they applied.
///
/// - What a page rests on is watched since the moment it was drawn as of, as in
///   `live`: a leader has a word for the first change.
/// - For a view that came, the node asks the leader of each shard for all its
///   words. That is all that was answered by one shard before the view came.
/// - A transaction across shards is answered once it is decided on the first of
///   them. The others may have it prepared only. A leader that has
///   any prepared says so, with its clock; the node then asks again, until none
///   that began by then is left. Those that began later were not
///   answered before the view came. One that only read on a shard, and writes on
///   another, changes nothing where it read: only the other leader says so.
/// - A page that was just drawn is asked for in the same way before it is served:
///   the moment it was drawn as of is one by the node's clock too.
/// - Another leader watches nothing. The node takes the page to have changed.
module once {
  pure val ShardOf: str -> str = Map("x" -> "A", "y" -> "B")
  pure val Keys: Set[str] = ShardOf.keys()
  pure val Shards: Set[str] = Set("A", "B")
  pure val Writes: str -> Set[str] =
    Map("T" -> Set("x", "y"), "U" -> Set("x", "y"), "W" -> Set("x"), "V" -> Set("y"),
      "R" -> Set("x"), "S" -> Set("y"))
  /// What some only read: `R` on the shard that is told last, `S` on that where it
  /// is decided.
  pure val Reads: str -> Set[str] = Map("R" -> Set("y"), "S" -> Set("x"))
  pure val Txns: Set[str] = Writes.keys()
  pure val Latest: int = 6
  pure val Reigns: int = 1
  pure val Initial: str = "init"
  pure val Never: int = 0

  pure def readBy(t: str): Set[str] = if (Reads.keys().contains(t)) Reads.get(t) else Set()
  pure def shardsOf(t: str): Set[str] =
    Writes.get(t).union(readBy(t)).map(k => ShardOf.get(k))
  /// Whether `t` changes something on the shard `s` if it commits.
  pure def changes(t: str, s: str): bool = Writes.get(t).exists(k => ShardOf.get(k) == s)
  pure def later(a: int, b: int): int = if (a > b) a else b

  /// Whether the leader watches what the page rests on, or has a word that it
  /// changed.
  type Watch = Watches | Tells

  type Shard = {
    clock: int,
    prepared: str -> int,
    applied: List[{ by: str, at: int }],
    reign: int,
    watch: Watch,
  }

  /// A page, and the reign in which the leader of each shard watches for it.
  type Page = { at: int, shows: str -> str, reigns: str -> int }
  type Kept = Nothing | Holds(Page)

  /// What the node knows of a shard since the view came.
  type Look =
      // It did not ask so far.
      Unasked
      // Some that began by this moment had not ended.
    | Open(int)
      // Nothing changed.
    | Same

  var shards: str -> Shard
  /// The commits, in the order they were decided, and so answered.
  var commits: List[{ by: str, at: int }]
  var kept: Kept
  /// How many commits were answered as the view came: none is there if that is
  /// less than none.
  var came: int
  var looks: str -> Look
  /// What the view was shown.
  var shown: Set[str -> str]

  /// What the last of `cs` that wrote `k` is, up to `at`.
  pure def last(cs: List[{ by: str, at: int }], k: str, at: int): str =
    cs.foldl({ at: Never, by: Initial }, (l, c) =>
      if (c.at <= at and c.at >= l.at and Writes.get(c.by).contains(k)) c else l).by

  /// The last moment nothing can still commit at on a shard.
  pure def closed(sh: Shard): int =
    sh.prepared.keys().fold(sh.clock - 1, (least, t) =>
      if (sh.prepared.get(t) < least) sh.prepared.get(t) else least)

  def isCommitted(t: str): bool = commits.indices().exists(i => commits[i].by == t)

  pure def applying(sh: Shard, s: str, t: str, at: int): Shard = {
    ...sh,
    clock: later(sh.clock, at),
    prepared: sh.prepared.keys().exclude(Set(t)).mapBy(u => sh.prepared.get(u)),
    applied: sh.applied.append({ by: t, at: at }),
    watch: if (changes(t, s)) Tells else sh.watch,
  }

  action init = all {
    shards' = Shards.mapBy(_ =>
      { clock: 2, prepared: Map(), applied: List(), reign: 0, watch: Tells }),
    commits' = List(),
    kept' = Nothing,
    came' = -1,
    looks' = Shards.mapBy(_ => Unasked),
    shown' = Set(),
  }

  action nodeSame = all { kept' = kept, came' = came, looks' = looks, shown' = shown }
  action shardsSame = all { shards' = shards, commits' = commits }

  // ------------------------------------------------------------------
  // The shards, as in `live`
  // ------------------------------------------------------------------

  action tick(s: str): bool = all {
    shards.get(s).clock < Latest,
    shards' = shards.setBy(s, sh => { ...sh, clock: sh.clock + 1 }),
    commits' = commits,
    nodeSame,
  }

  action prepare(t: str, s: str): bool = all {
    shardsOf(t).size() > 1,
    not(isCommitted(t)),
    // Its locks keep others that write the same keys away.
    shards.get(s).prepared.keys() == Set(),
    shards' = shards.setBy(s, sh => { ...sh, prepared: sh.prepared.put(t, sh.clock) }),
    commits' = commits,
    nodeSame,
  }

  /// `t` is decided, applied on the first of its shards, and answered.
  action commit(t: str): bool = {
    val s = if (shardsOf(t).contains("A")) "A" else "B"
    val at = shardsOf(t).fold(shards.get(s).clock, (m, o) =>
      if (shards.get(o).prepared.keys().contains(t)) later(m, shards.get(o).prepared.get(t) + 1) else m)
    all {
      not(isCommitted(t)),
      at <= Latest,
      if (shardsOf(t).size() == 1) shards.get(s).prepared.keys() == Set()
      else shardsOf(t).forall(o => shards.get(o).prepared.keys() == Set(t)),
      shards' = shards.setBy(s, sh => applying(sh, s, t, at)),
      commits' = commits.append({ by: t, at: at }),
      nodeSame,
    }
  }

  /// `s` is told, however late, that `t` committed.
  action tell(t: str, s: str): bool = all {
    isCommitted(t),
    shards.get(s).prepared.keys().contains(t),
    shards' = shards.setBy(s, sh =>
      applying(sh, s, t, commits.select(c => c.by == t).head().at)),
    commits' = commits,
    nodeSame,
  }

  action lead(s: str): bool = all {
    shards.get(s).reign < Reigns,
    shards' = shards.setBy(s, sh => { ...sh, reign: sh.reign + 1, watch: Watches }),
    commits' = commits,
    nodeSame,
  }

  // ------------------------------------------------------------------
  // The node
  // ------------------------------------------------------------------

  /// A page is drawn as of `at`, by a node whose clock may be late, and what it
  /// read is watched since.
  action draw(at: int): bool = all {
    kept == Nothing,
    Shards.forall(s => at <= closed(shards.get(s))),
    kept' = Holds({
      at: at,
      shows: Keys.mapBy(k => last(shards.get(ShardOf.get(k)).applied, k, at)),
      reigns: Shards.mapBy(s => shards.get(s).reign),
    }),
    shards' = Shards.mapBy(s => {
      val sh = shards.get(s)
      val past = sh.applied.select(c => c.at > at and changes(c.by, s)).length() > 0
      { ...sh, watch: if (past) Tells else Watches }
    }),
    looks' = Shards.mapBy(_ => Unasked),
    commits' = commits, came' = came, shown' = shown,
  }

  /// Somebody comes to see the page.
  action come: bool = all {
    came < 0,
    came' = commits.length(),
    looks' = Shards.mapBy(_ => Unasked),
    shown' = Set(),
    kept' = kept,
    shardsSame,
  }

  /// The leader of `s` is asked, once somebody came.
  action look(s: str): bool = match kept {
    | Holds(page) => {
        val sh = shards.get(s)
        val by = match looks.get(s) { | Open(at) => at | _ => sh.clock }
        val stands = sh.watch == Watches and sh.reign == page.reigns.get(s)
        val open = sh.prepared.keys().exists(t => sh.prepared.get(t) <= by and changes(t, s))
        all {
          came >= 0,
          looks.get(s) != Same,
          kept' = if (stands) kept else Nothing,
          looks' = looks.set(s, if (open) Open(by) else Same),
          came' = came, shown' = shown,
          shardsSame,
        }
      }
    | _ => all { false, nodeSame, shardsSame }
  }

  /// Whether each leader said that nothing changed.
  def isSame: bool = Shards.forall(s => looks.get(s) == Same)

  /// They see it, once each leader said that nothing changed.
  action show: bool = match kept {
    | Holds(page) => all {
        came >= 0,
        isSame,
        shown' = Set(page.shows),
        kept' = kept, came' = came, looks' = looks,
        shardsSame,
      }
    | _ => all { false, nodeSame, shardsSame }
  }

  action leave: bool = all {
    came >= 0,
    came' = -1,
    shown' = Set(),
    kept' = kept, looks' = looks,
    shardsSame,
  }

  action step = {
    nondet s = oneOf(Shards)
    nondet t = oneOf(Txns)
    nondet at = oneOf(1.to(Latest))
    any {
      tick(s), prepare(t, s), commit(t), tell(t, s), lead(s),
      draw(at), come, look(s), look(s), show, leave,
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// What `k` held once `n` had committed.
  def after(n: int, k: str): str = last(commits.slice(0, n), k, Latest)

  //= docs/apps.md#kept-pages
  //# Before every answer the node checks that the data and the app are still
  //# the same, so a change shows on the next view.
  /// What a view is shown is all as it was at one time since it came: nothing
  /// is missing that was answered before.
  val current: bool = shown.forall(shows =>
    came.to(commits.length()).exists(n => Keys.forall(k => shows.get(k) == after(n, k))))

  val safety: bool = current

  // Witnesses: a simulation finds a state where each is false.

  /// No page is shown that shows a change.
  val neverChanged = not(shown.exists(shows => shows.get("x") != Initial))
  /// None is shown while something changes that it does not show.
  val neverBefore = not(shown.exists(shows => Keys.exists(k => shows.get(k) != after(commits.length(), k))))
  /// None is shown while a transaction is on: one that began since keeps nobody.
  val neverMeanwhile = not(shown != Set() and commits.length() == 0
    and Shards.exists(s => shards.get(s).prepared.keys() != Set()))

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  /// A page is there that shows nothing yet.
  run drawn = init.then(draw(1))

  /// It is shown while nothing changes.
  run itIsShownTest =
    drawn.then(come).then(look("A")).then(look("B")).then(show)
      .expect(shown != Set() and safety)

  /// Not once something did.
  run aChangeTest =
    drawn.then(commit("W")).then(come).then(look("A"))
      .expect(kept == Nothing and safety)

  /// Nor once a transaction was answered that one shard did not hear of.
  run aTransactionThatOneDidNotHearOfTest =
    drawn.then(prepare("T", "A")).then(prepare("T", "B")).then(commit("T"))
      .then(come).then(look("B"))
      .expect(looks.get("B") == Open(2) and kept != Nothing)
      .then(tell("T", "B")).then(look("B"))
      .expect(kept == Nothing and safety)

  /// One that only read on a shard keeps nobody there.
  run oneThatOnlyReadTest =
    drawn.then(prepare("R", "A")).then(prepare("R", "B")).then(come)
      .then(look("B")).expect(looks.get("B") == Same)
      .then(look("A")).expect(looks.get("A") == Open(2))
      .then(commit("R")).then(look("A"))
      .expect(kept == Nothing and safety)

  /// It does where it writes, though it was decided where it only read.
  run oneThatOnlyReadWhereItWasDecidedTest =
    drawn.then(prepare("S", "A")).then(prepare("S", "B")).then(commit("S")).then(come)
      .then(look("A")).expect(looks.get("A") == Same)
      .then(look("B")).expect(looks.get("B") == Open(2))
      .then(tell("S", "B")).then(look("B"))
      .expect(kept == Nothing and safety)

  /// A page drawn as of a moment before a change is not shown.
  run aLateClockTest =
    init.then(commit("W")).then(come).then(draw(1)).then(look("A"))
      .expect(kept == Nothing and safety)

  /// One leader does not speak for the other.
  run eachIsAskedTest =
    drawn.then(commit("V")).then(come).then(look("A"))
      .expect(kept != Nothing and not(isSame))
      .then(look("B"))
      .expect(kept == Nothing and safety)

  /// Another leader does not know.
  run anotherLeaderTest =
    drawn.then(commit("W")).then(lead("A")).then(come).then(look("A"))
      .expect(kept == Nothing and safety)
}
