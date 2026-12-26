// -*- mode: Bluespec; -*-

/// An edge between two shards, added and removed in two phases, as each
/// shard keeps its own end of it, and the removal of the vertex at one end
/// with every edge there is.
///
/// `specs/txn` checks two-phase commit over keys, whose locks keep one
/// transaction out of another's way, and `specs/snapshot` the moments
/// transactions commit at. An edge takes less than a lock: this spec
/// checks that what it takes is enough. It is about one pair of ends and
/// one label, with any number of edges alike between them.
///
/// - A part of a transaction says what it does at the end its shard holds
///   (`EdgeIntent` in `crates/disk/graph/src/intent.rs`). The shard checks
///   it as it prepares it, and changes its graph only once told of the
///   commit (`Sketch::takes` in `crates/shard/src/sketch.rs` and
///   `ShardStateOn::carry_out` in `crates/shard/src/state.rs`).
/// - Parts that add an edge never wait for each other. One that removes
///   an edge waits for every other part of an edge alike, and they for it
///   (`EdgeIntent::contends`).
/// - An edge may be one that is to have no like (`EdgeIntent::alone`): what
///   it carries tells it from the others, as a query that keeps the
///   properties of an edge in its value needs. Its part is refused where
///   there is an edge alike as it prepares, and it waits for every other
///   that adds one, and they for it.
/// - A vertex has room for only so many edges. A part that adds one is
///   refused unless there is room for it beside all those promised by
///   parts prepared before (`Partitions::check_room` in
///   `crates/disk/graph/src/partitions.rs`): once told of the commit, a
///   shard can no longer say no.
/// - A removal finds the edge there as it prepares, or answers that there
///   is none, which ends its transaction.
/// - The vertex at A can be removed with its edges (`Removal` in
///   `crates/disk/graph/src/removal.rs`). A removal names the shards
///   it reaches, not the edges: each shard takes those it has once told of
///   the commit. It waits for every other part of an edge of the vertex,
///   and they for it. The vertex's own shard refuses one that leaves out a
///   shard its edges lead to (`Partitions::check_removal`), and any part of
///   an edge once the vertex is gone; the other shard knows of the vertex
///   only by its edges.
/// - Edges may carry values, which this spec leaves out: parts contend
///   whatever their edges carry, so when a removal is carried out both ends
///   have the same edges, and the least value among them is the same edge
///   at both (`Partitions::carry_out`). A part whose value is of another
///   type than its label's is refused as it prepares, as one without room
///   is, counting the types promised by parts prepared before.
/// - A call of an app that reaches both shards runs apart from them, on what
///   it read of their graph (`Apart` in
///   `crates/disk/graph/src/partitions/apart.rs`). Its parts tell what each
///   read found (`Sightings` in `crates/disk/graph/src/change/seen.rs`). A
///   shard prepares one only if the read finds the same there then,
///   whatever came and went in between (`Partitions::bears_out`), and it
///   waits for every part that changes what was read, and they for it: it
///   stays as it is until the call is decided.
/// - A call may change the labels and the properties of vertices too
///   (`OwnChange` in `crates/disk/graph/src/change/own.rs`), which this spec
///   leaves out: each lies on one shard whole, and is changed as "linkOnce"
///   changes the edges there. The call read what was there before, the part
///   is prepared only if that is there still, and parts that change or read
///   the same wait for each other. What it takes for a call to add a vertex
///   is in `specs/numbers`.
/// - A query that changes the graph runs apart too, but reads all of it as
///   of a moment that is past (`Basis` in
///   `crates/access/client/src/direct/basis.rs`), so what it found may be
///   old when it found it. Its parts are prepared as those of a call are,
///   which is all that takes. Which moment it read does not matter for
///   that: here it may even be another on each shard.
/// - It may find which vertices there are, by a label or all of them
///   (`Roster` in `crates/disk/graph/src/read.rs`), which this
///   spec leaves out. A shard finds them again as it prepares the part, and
///   the part waits for every other that adds or removes one of them or
///   changes the label, and they for it. So does the addition of a vertex
///   on that shard alone (`EdgeIntents::listed_before`), whose number no
///   part can name before it is made.
/// - Readers count the edges at each end as of a moment, on the closed
///   clock of `specs/snapshot`.
///
/// The properties are that a removal always has an edge to take, at both
/// ends and at every moment, that an edge always has room, that one told
/// there is no edge was told the truth, that an edge that is to have no like
/// is added beside none, that a reader sees as many edges
/// leave as arrive, that a vertex once removed gets no edge, that its
/// removal leaves none on a shard it does not reach, and that a call read
/// at both ends what the transactions committed before it left.
module edges {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// What each transaction does: "link" or "unlink" one edge, or link one
  /// that is to have no like ("linkAlone"), or remove the
  /// vertex at A with its edges, by a part on each shard ("remove") or by one
  /// on A alone ("removeAlone"). A call reads how many edges there are at
  /// both ends, and does no more ("see") or adds one if there is none
  /// ("linkOnce").
  const Acts: str -> str
  /// The shard each transaction is decided on.
  const Primary: str -> str
  /// The readers of past moments.
  const Readers: Set[str]
  /// The last moment a clock ticks to.
  const Latest: int
  /// The most edges an end has room for.
  const Room: int

  /// The shard the edge leaves from and the one it enters.
  pure val Shards: Set[str] = Set("A", "B")
  pure val Txns: Set[str] = Primary.keys()
  /// No moment, and nothing read.
  pure val Never: int = -1

  pure def later(a: int, b: int): int = if (a > b) a else b
  pure def removes(t: str): bool = Acts.get(t) == "unlink"
  pure def links(t: str): bool = Acts.get(t).in(Set("link", "linkAlone", "linkOnce"))
  /// Whether `t` reads how many edges there are.
  pure def sees(t: str): bool = Acts.get(t).in(Set("see", "linkOnce"))
  /// Whether `t` removes the vertex at A.
  pure def vanishes(t: str): bool = Acts.get(t).in(Set("remove", "removeAlone"))
  /// The shards `t` has a part on.
  pure def parts(t: str): Set[str] = if (Acts.get(t) == "removeAlone") Set("A") else Shards
  /// How many edges there are once `t` is done to an end with `edges`.
  pure def after(edges: int, t: str): int =
    if (vanishes(t)) 0
    else if (removes(t)) edges - 1
    else if (links(t)) edges + 1
    else edges

  /// Whether a part of `t` and one of `u` are in each other's way: unless
  /// both only add an edge, or both only read.
  pure def contends(t: str, u: str): bool =
    Set(t, u).exists(v => Acts.get(v) != "link") and Set(t, u).exists(v => Acts.get(v) != "see")

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// What a transaction did to a shard's end, as of moment `at`.
  type Applied = { by: str, at: int }

  type Shard = {
    clock: int,
    // The parts it holds prepared, each with the moment it prepared at.
    prepared: str -> int,
    // What it applied, in the order it did.
    applied: List[Applied],
  }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  var shards: str -> Shard
  /// The moment each part prepared at, as its coordinator heard, by
  /// transaction and shard.
  var heard: (str, str) -> int
  /// How each transaction was decided: "open", "committed", "aborted" or,
  /// once a shard told a removal there is no edge, "absent".
  var fate: str -> str
  /// The commits, in the order they were decided, each with its moment.
  var commits: List[Applied]
  /// Whether every removal told there is no edge was told so while none
  /// had committed that was not removed (a ghost).
  var truthful: bool
  /// The moment each reader reads at, and how many edges it saw.
  var readsAt: str -> int
  var saw: (str, str) -> int
  /// How many edges each call found on each shard as it ran.
  var found: (str, str) -> int

  // ------------------------------------------------------------------
  // A shard, read
  // ------------------------------------------------------------------

  /// How many edges `done` leaves as of moment `at`.
  pure def countAt(done: List[Applied], at: int): int =
    done.foldl(0, (sum, a) => if (a.at <= at) after(sum, a.by) else sum)

  /// How many edges `done` leaves.
  pure def count(done: List[Applied]): int = done.foldl(0, (sum, a) => after(sum, a.by))

  /// The last moment nothing can still commit at on `s`.
  def closed(s: str): int = {
    val held = shards.get(s)
    held.prepared.keys().fold(held.clock - 1, (least, t) =>
      if (held.prepared.get(t) < least) held.prepared.get(t) else least)
  }

  /// Whether a part prepared on `s` is in the way of `t`.
  def blocked(s: str, t: str): bool =
    shards.get(s).prepared.keys().exists(u => contends(t, u))

  /// How many edges `s` has promised to add.
  def promised(s: str): int =
    shards.get(s).prepared.keys().filter(links).size()

  /// Whether `s` holds the vertex at A and removed it.
  def gone(s: str): bool = s == "A" and {
    val applied = shards.get(s).applied
    applied.indices().exists(i => vanishes(applied[i].by))
  }

  /// Whether `s` has room for one edge more beside those promised.
  def roomy(s: str): bool = count(shards.get(s).applied) + promised(s) < Room

  def momentOf(t: str): int =
    commits.foldl(Never, (at, c) => if (c.by == t) c.at else at)

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action init = all {
    shards' = Shards.mapBy(_ => { clock: 1, prepared: Map(), applied: List() }),
    heard' = tuples(Txns, Shards).mapBy(_ => Never),
    fate' = Txns.mapBy(_ => "open"),
    commits' = List(),
    truthful' = true,
    readsAt' = Readers.mapBy(_ => Never),
    saw' = tuples(Readers, Shards).mapBy(_ => Never),
    found' = tuples(Txns, Shards).mapBy(_ => Never),
  }

  /// Time passes on `s`: a command moves its clock on.
  action tick(s: str): bool = all {
    shards.get(s).clock < Latest,
    shards' = shards.setBy(s, held => { ...held, clock: held.clock + 1 }),
    heard' = heard, fate' = fate, commits' = commits, truthful' = truthful,
    readsAt' = readsAt, saw' = saw, found' = found,
  }

  /// The call `t`, which runs apart from the shards, reads on `s`. It may
  /// read there again, as one run again does.
  action sight(t: str, s: str): bool = all {
    fate.get(t) == "open",
    sees(t),
    heard.get((t, s)) == Never,
    found' = found.set((t, s), count(shards.get(s).applied)),
    shards' = shards, heard' = heard, fate' = fate, commits' = commits,
    truthful' = truthful, readsAt' = readsAt, saw' = saw,
  }

  /// The query `t` reads on `s` as of `at`, a moment that is past there.
  action sightAsOf(t: str, s: str, at: int): bool = all {
    fate.get(t) == "open",
    sees(t),
    heard.get((t, s)) == Never,
    at <= closed(s),
    found' = found.set((t, s), countAt(shards.get(s).applied, at)),
    shards' = shards, heard' = heard, fate' = fate, commits' = commits,
    truthful' = truthful, readsAt' = readsAt, saw' = saw,
  }

  /// Whether `t` found on `s` what there is now, and does what it does having
  /// found that.
  def bearsOut(t: str, s: str): bool = and {
    found.get((t, s)) == count(shards.get(s).applied),
    Acts.get(t) == "linkOnce" implies found.get((t, s)) == 0,
  }

  /// `s` prepares its part of `t`: nothing is in its way, the vertex is
  /// there if `s` is to hold it, and there is an edge to remove, or room for
  /// the one it adds, and none like it if it is to have no like. A removal of the vertex on A alone needs that no edge
  /// leads to B, and a call that it found what is there. A part in the way of another is refused, and the
  /// coordinator starts over with another transaction, so nothing changes.
  action prepare(t: str, s: str): bool = all {
    fate.get(t) == "open",
    heard.get((t, s)) == Never,
    parts(t).contains(s),
    not(blocked(s, t)),
    not(gone(s)),
    removes(t) implies count(shards.get(s).applied) > 0,
    links(t) implies roomy(s),
    Acts.get(t) == "linkAlone" implies count(shards.get(s).applied) == 0,
    sees(t) implies bearsOut(t, s),
    Acts.get(t) == "removeAlone" implies count(shards.get(s).applied) == 0,
    val at = shards.get(s).clock
    all {
      shards' = shards.setBy(s, held => { ...held, prepared: held.prepared.put(t, at) }),
      heard' = heard.set((t, s), at),
    },
    fate' = fate, commits' = commits, truthful' = truthful,
    readsAt' = readsAt, saw' = saw, found' = found,
  }

  /// `s` answers the removal `t` that there is no edge.
  action answerAbsent(t: str, s: str): bool = all {
    fate.get(t) == "open",
    heard.get((t, s)) == Never,
    removes(t),
    not(blocked(s, t)),
    count(shards.get(s).applied) == 0,
    fate' = fate.set(t, "absent"),
    truthful' = (truthful and count(commits) == 0),
    shards' = shards, heard' = heard, commits' = commits, readsAt' = readsAt, saw' = saw, found' = found,
  }

  /// `held` without the part of `t`.
  pure def without(held: Shard, t: str): str -> int =
    held.prepared.keys().exclude(Set(t)).mapBy(u => held.prepared.get(u))

  /// `held` once it carries out `t`, committed at `at`.
  pure def carrying(held: Shard, t: str, at: int): Shard = {
    clock: later(held.clock, at),
    prepared: without(held, t),
    applied: held.applied.append({ by: t, at: at }),
  }

  /// The primary commits `t`, all its parts prepared.
  action commit(t: str): bool = {
    val p = Primary.get(t)
    val past = parts(t).fold(0, (at, s) => later(at, heard.get((t, s)) + 1))
    val at = later(shards.get(p).clock, past)
    all {
      fate.get(t) == "open",
      parts(t).forall(s => heard.get((t, s)) != Never),
      shards' = shards.setBy(p, held => carrying(held, t, at)),
      fate' = fate.set(t, "committed"),
      commits' = commits.append({ by: t, at: at }),
      heard' = heard, truthful' = truthful, readsAt' = readsAt, saw' = saw, found' = found,
    }
  }

  /// The primary aborts `t`, which has a part refused, or whose
  /// coordinator took too long.
  action abort(t: str): bool = all {
    fate.get(t) == "open",
    fate' = fate.set(t, "aborted"),
    shards' = shards, heard' = heard, commits' = commits, truthful' = truthful,
    readsAt' = readsAt, saw' = saw, found' = found,
  }

  /// `s` is told how `t`, whose part it holds, was decided.
  action tell(t: str, s: str): bool = all {
    fate.get(t) != "open",
    shards.get(s).prepared.keys().contains(t),
    shards' = shards.setBy(s, held =>
      if (fate.get(t) == "committed") carrying(held, t, momentOf(t))
      else { ...held, prepared: without(held, t) }),
    heard' = heard, fate' = fate, commits' = commits, truthful' = truthful,
    readsAt' = readsAt, saw' = saw, found' = found,
  }

  /// Reader `r` picks the moment it reads at.
  action pick(r: str, at: int): bool = all {
    readsAt.get(r) == Never,
    readsAt' = readsAt.set(r, at),
    shards' = shards, heard' = heard, fate' = fate, commits' = commits,
    truthful' = truthful, saw' = saw, found' = found,
  }

  /// `r` counts the edges at the end `s` holds as of its moment.
  action look(r: str, s: str): bool = all {
    readsAt.get(r) != Never,
    saw.get((r, s)) == Never,
    readsAt.get(r) <= closed(s),
    saw' = saw.set((r, s), countAt(shards.get(s).applied, readsAt.get(r))),
    shards' = shards, heard' = heard, fate' = fate, commits' = commits,
    truthful' = truthful, readsAt' = readsAt, found' = found,
  }

  action step = {
    nondet t = oneOf(Txns)
    nondet s = oneOf(Shards)
    nondet r = oneOf(Readers)
    nondet at = 1.to(Latest).oneOf()
    any {
      tick(s),
      sight(t, s),
      sightAsOf(t, s, at),
      prepare(t, s),
      answerAbsent(t, s),
      commit(t),
      abort(t),
      tell(t, s),
      pick(r, at),
      look(r, s),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// A shard always holds an edge to take when it carries out a removal.
  val neverShort: bool = Shards.forall(s => {
    val applied = shards.get(s).applied
    applied.indices().forall(i => count(applied.slice(0, i + 1)) >= 0)
  })

  /// A shard always has room for an edge when it carries it out.
  val neverFull: bool = Shards.forall(s => {
    val applied = shards.get(s).applied
    applied.indices().forall(i => count(applied.slice(0, i + 1)) <= Room)
  })

  /// Nor do the removals committed by any moment outnumber the edges.
  val neverShortAsOf: bool =
    commits.indices().forall(i => countAt(commits, commits[i].at) >= 0)

  /// A reader sees as many edges leave as arrive.
  val bothEnds: bool = Readers.forall(r => or {
    saw.get((r, "A")) == Never,
    saw.get((r, "B")) == Never,
    saw.get((r, "A")) == saw.get((r, "B")),
  })

  /// No edge is added to a vertex once it is removed.
  val neverBack: bool = commits.indices().forall(i =>
    vanishes(commits[i].by) implies
      commits.indices().forall(j => j > i implies not(links(commits[j].by))))

  /// A shard told of every commit has as many edges as the commits leave:
  /// the removal of the vertex leaves none behind.
  val noneLeft: bool = Shards.forall(s =>
    commits.indices().forall(i => or {
      not(parts(commits[i].by).contains(s)),
      shards.get(s).applied.indices().exists(j => shards.get(s).applied[j].by == commits[i].by),
    }) implies count(shards.get(s).applied) == count(commits))

  /// A call found at both ends what the commits before its own leave.
  val foundAsCommitted: bool = commits.indices().forall(i =>
    sees(commits[i].by) implies Shards.forall(s =>
      found.get((commits[i].by, s)) == count(commits.slice(0, i))))

  /// An edge that is to have no like is added where the commits before its
  /// own leave none.
  val alone: bool = commits.indices().forall(i =>
    Acts.get(commits[i].by) == "linkAlone" implies count(commits.slice(0, i)) == 0)

  val safety: bool = and {
    neverShort, neverFull, neverShortAsOf, truthful, bothEnds, neverBack, noneLeft,
    foundAsCommitted, alone,
  }

  // Witnesses: a simulation finds a state where each is false.

  /// No two edges are on their way at once.
  val linkedTogether: bool = not(Shards.exists(s =>
    shards.get(s).prepared.keys().filter(links).size() > 1))
  /// No removal commits.
  val removed: bool = not(commits.indices().exists(i => removes(commits[i].by)))
  /// The vertex is not removed with an edge at it, nor on A alone.
  val vanished: bool = not(commits.indices().exists(i => and {
    Acts.get(commits[i].by) == "remove",
    count(commits.slice(0, i)) > 0,
  }))
  val vanishedAlone: bool =
    not(commits.indices().exists(i => Acts.get(commits[i].by) == "removeAlone"))
  /// No removal is told there is no edge.
  val toldAbsent: bool = not(Txns.exists(t => fate.get(t) == "absent"))
  /// No call commits having found an edge.
  val foundAnEdge: bool = not(commits.indices().exists(i => and {
    sees(commits[i].by),
    count(commits.slice(0, i)) > 0,
  }))
  /// No two calls that only read are on their way at once.
  val sawTogether: bool = not(Shards.exists(s =>
    shards.get(s).prepared.keys().filter(t => Acts.get(t) == "see").size() > 1))
  /// No edge that is to have no like is added where there was one before.
  val addedAnew: bool = not(commits.indices().exists(i => and {
    Acts.get(commits[i].by) == "linkAlone",
    i > 0,
  }))
  /// No reader sees an edge at both ends that was removed since.
  val sawARemovedEdge: bool = not(Readers.exists(r => and {
    saw.get((r, "A")) == 1,
    saw.get((r, "B")) == 1,
    count(commits) == 0,
  }))
}

/// Two transactions that add an edge and two that remove one, decided on
/// either side.
module two {
  import edges(
    Acts = Map("L1" -> "link", "L2" -> "link", "U1" -> "unlink", "U2" -> "unlink"),
    Primary = Map("L1" -> "A", "L2" -> "B", "U1" -> "B", "U2" -> "A"),
    Readers = Set("R"),
    Latest = 5,
    Room = 2,
  ).*

  /// `t` prepares on both shards and commits; its other shard is not told.
  action committing(t: str): bool =
    prepare(t, "A").then(prepare(t, "B")).then(commit(t))

  /// Two edges are added side by side.
  run edgesDoNotWaitForEachOtherTest =
    init
      .then(prepare("L1", "A"))
      .then(prepare("L2", "A"))
      .then(prepare("L2", "B"))
      .then(prepare("L1", "B"))
      .then(commit("L1"))
      .then(commit("L2"))
      .then(tell("L1", "B"))
      .then(tell("L2", "A"))
      .expect(count(shards.get("A").applied) == 2 and count(shards.get("B").applied) == 2 and safety)

  /// Two removals of the one edge do not both prepare.
  run oneRemovalAtATimeTest =
    init
      .then(committing("L1"))
      .then(tell("L1", "B"))
      .then(prepare("U1", "A"))
      .then(prepare("U2", "A"))
      .fail()

  /// While an edge may be on its way, no shard says there is none.
  run noAnswerWhileAnEdgeIsOnItsWayTest =
    init
      .then(committing("L1"))
      .then(answerAbsent("U1", "B"))
      .fail()

  /// Once it is told of it, B removes it.
  run anEdgeIsRemovedAtBothEndsTest =
    init
      .then(committing("L1"))
      .then(tell("L1", "B"))
      .then(committing("U1"))
      .then(tell("U1", "A"))
      .expect(count(shards.get("A").applied) == 0 and count(shards.get("B").applied) == 0 and safety)

  /// With no edge there, a removal does not prepare.
  run aRemovalNeedsAnEdgeTest =
    init.then(prepare("U1", "A")).fail()

  /// A part of an aborted transaction leaves no edge, and gives way.
  run anAbortedEdgeLeavesNothingTest =
    init
      .then(prepare("L1", "A"))
      .then(abort("L1"))
      .then(tell("L1", "A"))
      .then(answerAbsent("U1", "A"))
      .expect(count(shards.get("A").applied) == 0 and safety)

  /// A reader sees the edge of its moment at both ends, though it was
  /// removed since, and B was told of it late.
  run anEdgeRemovedSinceIsSeenTest =
    init
      .then(committing("L1"))
      .then(all { assert(momentOf("L1") == 2), tick("A") })
      .then(tick("B"))
      .then(tick("B"))
      .then(tell("L1", "B"))
      .then(committing("U1"))
      .then(tell("U1", "A"))
      .then(pick("R", 2))
      .then(look("R", "A"))
      .then(look("R", "B"))
      .expect(saw.get(("R", "A")) == 1 and saw.get(("R", "B")) == 1 and count(commits) == 0 and safety)
}

/// Two transactions that each add an edge, with room for one, and one that
/// removes it.
module tight {
  import edges(
    Acts = Map("L1" -> "link", "L2" -> "link", "U1" -> "unlink"),
    Primary = Map("L1" -> "A", "L2" -> "B", "U1" -> "A"),
    Readers = Set("R"),
    Latest = 5,
    Room = 1,
  ).*

  /// The room promised to one edge is not promised to another.
  run roomIsPromisedOnceTest =
    init
      .then(prepare("L1", "A"))
      .then(prepare("L2", "A"))
      .fail()

  /// Nor is the room an edge takes.
  run aFullEndTakesNoEdgeTest =
    init
      .then(prepare("L1", "A"))
      .then(prepare("L1", "B"))
      .then(commit("L1"))
      .then(prepare("L2", "A"))
      .fail()

  /// An aborted part gives its room back.
  run anAbortedEdgeGivesItsRoomBackTest =
    init
      .then(prepare("L1", "A"))
      .then(abort("L1"))
      .then(tell("L1", "A"))
      .then(prepare("L2", "A"))
      .then(prepare("L2", "B"))
      .then(commit("L2"))
      .then(tell("L2", "A"))
      .expect(count(shards.get("A").applied) == 1 and safety)
}

/// Two transactions that add an edge, one that removes one, and two that
/// remove the vertex at A: one with a part on each shard, one on A alone.
module vertex {
  import edges(
    Acts = Map("L1" -> "link", "L2" -> "link", "U1" -> "unlink", "V1" -> "remove", "V2" -> "removeAlone"),
    Primary = Map("L1" -> "A", "L2" -> "B", "U1" -> "B", "V1" -> "A", "V2" -> "A"),
    Readers = Set("R"),
    Latest = 5,
    Room = 2,
  ).*

  /// `t` prepares on both shards and commits; its other shard is not told.
  action committing(t: str): bool =
    prepare(t, "A").then(prepare(t, "B")).then(commit(t))

  /// The vertex goes with every edge at it, on both shards.
  run aVertexGoesWithItsEdgesTest =
    init
      .then(committing("L1"))
      .then(tell("L1", "B"))
      .then(committing("L2"))
      .then(tell("L2", "A"))
      .then(committing("V1"))
      .then(tell("V1", "B"))
      .expect(Shards.forall(s => count(shards.get(s).applied) == 0) and safety)

  /// On A alone it goes only with no edge to B.
  run aRemovalLeavesNoShardOutTest =
    init
      .then(committing("L1"))
      .then(prepare("V2", "A"))
      .fail()

  /// With none, it does, though the part of an edge waits on B.
  run aVertexOfNoEdgeGoesAloneTest =
    init
      .then(prepare("L1", "B"))
      .then(prepare("V2", "A"))
      .then(commit("V2"))
      .expect(commits.length() == 1 and safety)

  /// It gets no edge once it is gone.
  run aGoneVertexGetsNoEdgeTest =
    init
      .then(prepare("V2", "A"))
      .then(commit("V2"))
      .then(prepare("L1", "A"))
      .fail()

  /// Nor while it is going.
  run aGoingVertexGetsNoEdgeTest =
    init
      .then(prepare("V1", "B"))
      .then(prepare("L1", "B"))
      .fail()

  /// It does not go while an edge may be on its way.
  run aVertexWaitsForItsEdgesTest =
    init
      .then(committing("L1"))
      .then(prepare("V1", "A"))
      .then(prepare("V1", "B"))
      .fail()
}

/// Two calls that only read, two that add an edge if there is none, and
/// transactions that add one and remove one.
module calls {
  import edges(
    Acts = Map("S1" -> "see", "S2" -> "see", "O1" -> "linkOnce", "O2" -> "linkOnce", "L1" -> "link", "U1" -> "unlink"),
    Primary = Map("S1" -> "A", "S2" -> "B", "O1" -> "A", "O2" -> "B", "L1" -> "A", "U1" -> "B"),
    Readers = Set("R"),
    Latest = 5,
    Room = 2,
  ).*

  action sighting(t: str): bool = sight(t, "A").then(sight(t, "B"))

  /// `t` prepares on both shards and commits; its other shard is not told.
  action committing(t: str): bool =
    prepare(t, "A").then(prepare(t, "B")).then(commit(t))

  /// Two calls that found no edge do not both add one.
  run anEdgeIsAddedOnceTest =
    init
      .then(sighting("O1"))
      .then(sighting("O2"))
      .then(committing("O1"))
      .then(tell("O1", "B"))
      .then(prepare("O2", "A"))
      .fail()

  /// Nor while one of them is not decided.
  run aCallWaitsForAnotherThatChangesWhatItReadTest =
    init
      .then(sighting("O1"))
      .then(sighting("O2"))
      .then(prepare("O1", "A"))
      .then(prepare("O2", "A"))
      .fail()

  /// What a call read stays until it is decided.
  run whatACallReadStaysTest =
    init
      .then(sighting("S1"))
      .then(prepare("S1", "A"))
      .then(prepare("L1", "A"))
      .fail()

  /// Calls that only read do not wait for each other.
  run callsThatReadDoNotWaitTest =
    init
      .then(sighting("S1"))
      .then(sighting("S2"))
      .then(prepare("S1", "A"))
      .then(committing("S2"))
      .then(prepare("S1", "B"))
      .then(commit("S1"))
      .expect(commits.length() == 2 and safety)

  /// A call that read one shard before a commit and the other after it is
  /// refused.
  run aCallReadsBothEndsAlikeTest =
    init
      .then(sight("S1", "A"))
      .then(committing("L1"))
      .then(tell("L1", "B"))
      .then(sight("S1", "B"))
      .then(prepare("S1", "B"))
      .then(prepare("S1", "A"))
      .fail()

  /// A query that read a moment before a commit is refused after it.
  run aQueryThatReadThePastIsRefusedTest =
    init
      .then(committing("L1"))
      .then(tell("L1", "B"))
      .then(sightAsOf("O1", "A", 1))
      .then(all { assert(found.get(("O1", "A")) == 0), prepare("O1", "A") })
      .fail()

  /// One that read what is there still is as good as one that reads now.
  run aQueryOfAMomentCommitsLaterTest =
    init
      .then(committing("L1"))
      .then(tell("L1", "B"))
      .then(tick("A"))
      .then(tick("B"))
      .then(sightAsOf("S1", "A", 2))
      .then(sightAsOf("S1", "B", 2))
      .then(tick("A"))
      .then(committing("S1"))
      .expect(found.get(("S1", "A")) == 1 and commits.length() == 2 and safety)

  /// Nor can it read a moment that something may still commit at.
  run aQueryReadsNoOpenMomentTest =
    init
      .then(prepare("L1", "A"))
      .then(tick("A"))
      .then(sightAsOf("S1", "A", 2))
      .fail()

  /// An edge that came and went is none.
  run anEdgeThatCameAndWentIsNoneTest =
    init
      .then(sighting("S1"))
      .then(committing("L1"))
      .then(tell("L1", "B"))
      .then(committing("U1"))
      .then(tell("U1", "A"))
      .then(committing("S1"))
      .expect(commits.length() == 3 and safety)
}

/// Two transactions that each add an edge that is to have no like, one that
/// adds any, and one that removes one.
module only {
  import edges(
    Acts = Map("N1" -> "linkAlone", "N2" -> "linkAlone", "L1" -> "link", "U1" -> "unlink"),
    Primary = Map("N1" -> "A", "N2" -> "B", "L1" -> "B", "U1" -> "A"),
    Readers = Set("R"),
    Latest = 5,
    Room = 2,
  ).*

  /// `t` prepares on both shards and commits; its other shard is not told.
  action committing(t: str): bool =
    prepare(t, "A").then(prepare(t, "B")).then(commit(t))

  /// There is no second.
  run anEdgeWithNoLikeIsRefusedBesideOneTest =
    init
      .then(committing("N1"))
      .then(tell("N1", "B"))
      .then(prepare("N2", "B"))
      .fail()

  /// Nor beside one on its way, though each comes first on one shard.
  run anEdgeWithNoLikeWaitsForOthersTest =
    init
      .then(prepare("L1", "A"))
      .then(prepare("N1", "B"))
      .then(prepare("N1", "A"))
      .fail()

  /// Once the one before is gone, there may be another.
  run anEdgeWithNoLikeComesAfterAnotherTest =
    init
      .then(committing("N1"))
      .then(tell("N1", "B"))
      .then(committing("U1"))
      .then(tell("U1", "B"))
      .then(committing("N2"))
      .then(tell("N2", "A"))
      .expect(Shards.forall(s => count(shards.get(s).applied) == 1) and not(addedAnew) and safety)
}
