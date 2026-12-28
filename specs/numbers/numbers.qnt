// -*- mode: Bluespec; -*-

/// The numbers of vertices that calls of an app add across shards.
///
/// A partition numbers its nodes in turn: its vertices, and the ghosts that
/// stand for vertices of other partitions, which come with edges at any time.
/// A call that runs apart from the shards is told the number of a vertex it
/// adds as it runs, and may reply it or write it to a key, before any shard
/// heard of the vertex. This spec checks that the vertex has that number
/// once the call commits, and that no other ever has it. It is about one
/// partition, and calls that add one vertex to it each.
///
/// - A call reads what number is next (`GraphRead::Room`) and takes it
///   (`Apart::grow` in `crates/disk/graph/src/partitions/apart.rs`).
/// - The shard prepares the part only if that is the next number still
///   (`Partitions::numbers`, asked by `Sketch::takes` in
///   `crates/shard/src/sketch.rs`), and adds a node under it that is no
///   vertex yet, for the number to be no one else's
///   (`crates/disk/graph/src/partitions/reserved.rs`).
/// - Told of the commit, it makes the node the vertex (`Partitions::fill`);
///   told of an abort, it removes the node (`Partitions::give_up`). Numbers
///   are never given twice, so that one is no vertex's then.
/// - What decides a call, and what else its parts change, is in `specs/txn`
///   and `specs/edges`.
module numbers {
  /// The calls.
  const Calls: Set[str]
  /// How many nodes the partition gets.
  const Latest: int

  /// What a number stands for: a vertex of another partition, the vertex a
  /// call adds once it commits, the vertex a call added, or nothing any more.
  type Node = Ghost | Kept(str) | Vertex(str) | Gone

  /// The nodes, by their numbers.
  var nodes: int -> Node
  /// The number the next node gets.
  var upcoming: int
  /// The number each call that ran was told last.
  var told: str -> int
  /// The number each part prepared took.
  var taken: str -> int
  /// How the calls came out: "open", "committed" or "aborted".
  var fate: str -> str

  action init = all {
    nodes' = Map(),
    upcoming' = 0,
    told' = Map(),
    taken' = Map(),
    fate' = Calls.mapBy(_ => "open"),
  }

  /// `t` runs apart from the shard, once more unless it is prepared.
  action run_(t: str): bool = all {
    fate.get(t) == "open",
    not(taken.keys().contains(t)),
    told' = told.put(t, upcoming),
    nodes' = nodes,
    upcoming' = upcoming,
    taken' = taken,
    fate' = fate,
  }

  /// An edge to another partition brings a ghost.
  action ghost: bool = all {
    upcoming < Latest,
    nodes' = nodes.put(upcoming, Ghost),
    upcoming' = upcoming + 1,
    told' = told,
    taken' = taken,
    fate' = fate,
  }

  /// The shard prepares the part of `t`.
  action prepare(t: str): bool = all {
    upcoming < Latest,
    fate.get(t) == "open",
    told.keys().contains(t),
    not(taken.keys().contains(t)),
    told.get(t) == upcoming,
    nodes' = nodes.put(upcoming, Kept(t)),
    upcoming' = upcoming + 1,
    taken' = taken.put(t, upcoming),
    told' = told,
    fate' = fate,
  }

  /// `t` is decided, elsewhere: it commits only once prepared.
  action decide(t: str, how: str): bool = all {
    fate.get(t) == "open",
    how == "committed" implies taken.keys().contains(t),
    fate' = fate.set(t, how),
    nodes' = nodes,
    upcoming' = upcoming,
    told' = told,
    taken' = taken,
  }

  /// The shard is told how `t` came out.
  action tell(t: str): bool = all {
    fate.get(t) != "open",
    taken.keys().contains(t),
    nodes.get(taken.get(t)) == Kept(t),
    nodes' = nodes.set(taken.get(t), if (fate.get(t) == "committed") Vertex(t) else Gone),
    upcoming' = upcoming,
    told' = told,
    taken' = taken,
    fate' = fate,
  }

  action step = any {
    ghost,
    nondet t = Calls.oneOf()
    any {
      run_(t),
      prepare(t),
      decide(t, "committed"),
      decide(t, "aborted"),
      tell(t),
    },
  }

  /// What a call that committed told of is its vertex, or will be.
  val asTold = Calls.forall(t =>
    fate.get(t) == "committed" implies
      Set(Kept(t), Vertex(t)).contains(nodes.get(told.get(t))))

  /// A vertex is of a call that committed.
  val onlyCommitted = nodes.keys().forall(n =>
    Calls.forall(t => nodes.get(n) == Vertex(t) implies fate.get(t) == "committed"))

  //= docs/tables.md#numbers-and-uuids
  //# No number repeats
  /// A number given up is never given again: each below the next was given.
  val inTurn = nodes.keys() == 0.to(Latest - 1).filter(n => n < upcoming)

  val safety = and { asTold, onlyCommitted, inTurn }

  // ------------------------------------------------------------------
  // Witnesses: states worth reaching, as invariants that do not hold.
  // ------------------------------------------------------------------

  /// Two calls that ran at once both added their vertex.
  val bothAdded = not(Calls.filter(t =>
    nodes.keys().exists(n => nodes.get(n) == Vertex(t))).size() >= 2)
  /// A vertex was added after a number was given up.
  val addedPastOneGone = not(nodes.keys().exists(n => and {
    nodes.get(n) == Gone,
    nodes.keys().exists(m => m > n and Calls.exists(t => nodes.get(m) == Vertex(t))),
  }))
}

module three {
  import numbers(Calls = Set("P", "Q", "R"), Latest = 6).*

  /// A vertex has the number told, though a ghost comes before the commit
  /// is told.
  run aNumberIsKeptTest =
    init
      .then(run_("P"))
      .then(prepare("P"))
      .then(ghost)
      .then(run_("Q"))
      .then(prepare("Q"))
      .then(decide("P", "committed"))
      .then(decide("Q", "committed"))
      .then(tell("Q"))
      .then(tell("P"))
      .expect(safety and nodes.get(0) == Vertex("P") and nodes.get(2) == Vertex("Q"))

  /// Of two calls told the same number, one runs again.
  run oneOfTwoRunsAgainTest =
    init
      .then(run_("P"))
      .then(run_("Q"))
      .then(prepare("P"))
      .then(prepare("Q"))
      .fail()

  /// So does one that a ghost came before.
  run aGhostTakesTheNumberTest =
    init
      .then(run_("P"))
      .then(ghost)
      .then(prepare("P"))
      .fail()

  /// The number of a call that aborted goes to no other.
  run aNumberGivenUpIsGoneTest =
    init
      .then(run_("P"))
      .then(prepare("P"))
      .then(decide("P", "aborted"))
      .then(tell("P"))
      .then(run_("Q"))
      .then(prepare("Q"))
      .then(decide("Q", "committed"))
      .expect(safety and told.get("Q") == 1 and nodes.get(0) == Gone)
}
