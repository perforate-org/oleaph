// -*- mode: Bluespec; -*-

/// The split of a shard's graph in two, written afresh with numbers packed.
///
/// A shard keeps the vertices of all its partitions in one graph. The nodes
/// of a graph are its vertices, the ghosts that stand for vertices of other
/// graphs at the far end of an edge, and a marker for each partition, which
/// says how many vertices were ever added there. A vertex is known for good
/// by its ID: its partition, and how many were added there before it. Its
/// number in the graph is the graph's own business, and so is that of a
/// ghost. This spec checks that whoever holds an ID finds the vertex, and no
/// other, whatever was split, removed and added since. `oleaph-graph` writes
/// the fresh graph (`partitions/tract/afresh.rs`).
///
/// - A graph has a run of partitions, a tract. It is cut between two of them,
///   as a shard splits there or hands some over, which leaves two graphs.
///   Each goes on at once with the graph as it was, and beside it writes a
///   fresh one of what is its own, a node of the old graph after another:
///   each step is an entry of the shard's log. Then the fresh graph takes
///   over. Its numbers have no gaps, so it is as small as what it holds.
/// - What changes meanwhile changes in the old graph, and in the fresh one
///   as far as that got: a node that was reached, and an edge whose two ends
///   were. A node is reached as it is copied, or as it is added.
/// - One that is cut again meanwhile starts its fresh graph over.
/// - The numbers of the other half's vertices are not given in the old graph:
///   it still holds them there.
/// - What is kept beside a vertex, such as its properties, lies under its
///   number, is copied with it, and goes when the number is given up.
/// - A partition's marker is in the fresh graph as soon as a vertex of it is,
///   and is copied by itself where all of them are gone.
///
/// A step here is one entry of a shard's log, or a transaction across shards
/// whole: `specs/edges` is about the edge in two parts. A reader of a past
/// moment is told what changed since by IDs, so no number matters to it.
module halves {
  /// The numbers of a graph: `0.to(Room - 1)`.
  const Room: int
  /// The partitions: `1.to(Parts)`.
  const Parts: int
  /// The most vertices added in a run, and the most edges.
  const Added: int
  const Linked: int

  pure val Numbers: Set[int] = 0.to(Room - 1)

  /// A vertex, for good: its partition, and which it was there.
  type Id = { part: int, count: int }

  /// What a number of a graph is: free, a vertex that lives here, the ghost
  /// of one that lives elsewhere, the marker of a partition, or a node of the
  /// other half, which an old graph still holds.
  type Node = Free | Here(Id) | Ghost(Id) | Marker(int) | Others

  /// A graph: its nodes, how many edges lead from one number to another,
  /// whose is what is kept beside each number, and what its markers say, by
  /// partition.
  type Graph = {
    nodes: int -> Node,
    edges: (int, int) -> int,
    beside: int -> Id,
    counts: int -> int,
  }

  /// What a shard has of its graph: the one it goes by, and, while it writes
  /// it afresh, the fresh one, and the numbers of the old one reached: those
  /// whose nodes were copied, or added since.
  type Held = Settled(Graph) | Copying({ old: Graph, fresh: Graph, reached: Set[int] })

  /// The graphs, each by its first partition: it has those up to the next.
  var graphs: int -> Held

  /// Ghost state: the vertices and edges there are, each edge with how often,
  /// every ID given, and how many were.
  var vertices: Set[Id]
  var links: (Id, Id) -> int
  var given: Set[Id]
  var added: int

  // ------------------------------------------------------------------
  // A graph
  // ------------------------------------------------------------------

  pure val Empty: Graph = {
    nodes: Numbers.mapBy(_ => Free),
    edges: Map(),
    beside: Map(),
    counts: Map(),
  }

  /// Whether `n` stands for vertex `v`, as itself or as its ghost.
  pure def stands(n: Node, v: Id): bool = n == Here(v) or n == Ghost(v)
  pure def standing(g: Graph, v: Id): bool = Numbers.exists(n => stands(g.nodes.get(n), v))
  /// The number of the node that stands for `v`.
  pure def numberOf(g: Graph, v: Id): int =
    Numbers.fold(-1, (found, n) => if (stands(g.nodes.get(n), v)) n else found)
  /// The lowest number that is free; none is `Room`.
  pure def lowest(g: Graph): int =
    Numbers.fold(Room, (least, n) => if (g.nodes.get(n) == Free and n < least) n else least)

  /// `g` with a node for `v` at `n`, a vertex with what is kept beside it.
  pure def seated(g: Graph, node: Node, n: int): Graph = {
    ...g,
    nodes: g.nodes.set(n, node),
    beside: match node {
      | Here(v) => g.beside.put(n, v)
      | _ => g.beside
    },
  }

  /// `g` with the marker of `part` saying `count`: the one there is, or a new
  /// one at the lowest number.
  pure def marked(g: Graph, part: int, count: int): Graph = {
    val seen = if (g.counts.keys().contains(part)) g else seated(g, Marker(part), lowest(g))
    { ...seen, counts: g.counts.put(part, count) }
  }

  /// `g` with `more` edges from `a` to `b`, or fewer, both of which it knows.
  pure def linked(g: Graph, a: Id, b: Id, more: int): Graph = {
    val e = (numberOf(g, a), numberOf(g, b))
    val now = (if (g.edges.keys().contains(e)) g.edges.get(e) else 0) + more
    { ...g, edges: if (now > 0) g.edges.put(e, now) else g.edges.keys().exclude(Set(e)).mapBy(k => g.edges.get(k)) }
  }

  /// Whether an edge of `g` leads to or from `n`.
  pure def met(g: Graph, n: int): bool = g.edges.keys().exists(e => e._1 == n or e._2 == n)

  /// `g` without the node at `n`, its edges and what is kept beside it.
  pure def left(g: Graph, n: int): Graph = {
    ...g,
    nodes: g.nodes.set(n, Free),
    edges: g.edges.keys().filter(e => e._1 != n and e._2 != n).mapBy(e => g.edges.get(e)),
    beside: g.beside.keys().exclude(Set(n)).mapBy(m => g.beside.get(m)),
  }

  /// Whether the node at `n` is a ghost that no edge needs.
  pure def idle(g: Graph, n: int): bool = match g.nodes.get(n) {
    | Ghost(_) => not(met(g, n))
    | _ => false
  }

  // ------------------------------------------------------------------
  // What a shard has
  // ------------------------------------------------------------------

  /// The graph it goes by.
  pure def main(h: Held): Graph = match h {
    | Settled(g) => g
    | Copying(c) => c.old
  }
  pure def settled(h: Held): bool = match h {
    | Settled(_) => true
    | Copying(_) => false
  }

  /// `g` with a ghost for `v`, unless something stands for it.
  pure def knowing(g: Graph, v: Id): Graph =
    if (standing(g, v)) g else seated(g, Ghost(v), lowest(g))

  /// `g` without the ghosts that no edge needs.
  pure def bare(g: Graph): Graph =
    Numbers.fold(g, (kept, n) => if (idle(kept, n)) left(kept, n) else kept)

  /// `h` with a ghost at `n`, which has no edges yet: it comes to the fresh
  /// graph with its first.
  pure def haunted(h: Held, v: Id, n: int): Held = match h {
    | Settled(g) => Settled(seated(g, Ghost(v), n))
    | Copying(c) => Copying({
        ...c,
        old: seated(c.old, Ghost(v), n),
        reached: c.reached.union(Set(n)),
      })
  }

  /// `h` with a new vertex at `n`, in the fresh graph at once, and its
  /// partition's marker as of then.
  pure def grown(h: Held, v: Id, n: int): Held = {
    pure def joining = (g, at) => marked(seated(g, Here(v), at), v.part, v.count + 1)
    match h {
      | Settled(g) => Settled(joining(g, n))
      | Copying(c) => {
          val old = joining(c.old, n)
          Copying({
            old: old,
            fresh: joining(c.fresh, lowest(c.fresh)),
            reached: c.reached.union(Numbers.filter(m => old.nodes.get(m) != c.old.nodes.get(m))),
          })
        }
    }
  }

  /// `h` with `more` edges from `a` to `b`, or fewer: in the fresh graph too,
  /// if both ends were reached.
  pure def tie(h: Held, a: Id, b: Id, more: int): Held = match h {
    | Settled(g) => Settled(linked(g, a, b, more))
    | Copying(c) => Copying({
        ...c,
        old: linked(c.old, a, b, more),
        fresh: if (Set(a, b).forall(v => c.reached.contains(numberOf(c.old, v))))
            linked(knowing(knowing(c.fresh, a), b), a, b, more)
          else c.fresh,
      })
  }

  /// `h` without the node that stands for `v`.
  pure def leave(h: Held, v: Id): Held = match h {
    | Settled(g) => Settled(left(g, numberOf(g, v)))
    | Copying(c) => Copying({
        ...c,
        old: left(c.old, numberOf(c.old, v)),
        fresh: if (standing(c.fresh, v)) left(c.fresh, numberOf(c.fresh, v)) else c.fresh,
      })
  }

  /// `h` without the ghosts that no edge needs, in either graph.
  pure def swept(h: Held): Held = match h {
    | Settled(g) => Settled(bare(g))
    | Copying(c) => Copying({ ...c, old: bare(c.old), fresh: bare(c.fresh) })
  }

  /// Whom a node is of; no one, for a number that is of none.
  pure def idOf(n: Node): Id = match n {
    | Here(v) => v
    | Ghost(v) => v
    | _ => { part: 0, count: 0 }
  }

  // ------------------------------------------------------------------
  // Where a vertex is
  // ------------------------------------------------------------------

  /// The graph that partition `part` is in.
  def holds(part: int): int = graphs.keys().fold(1, (at, name) =>
    if (name <= part and name > at) name else at)

  /// Where whoever holds `v` looks for it.
  def place(v: Id): int = holds(v.part)

  /// Whether graph `name` says that `v` lives there.
  def lives(v: Id, name: int): bool = {
    val g = main(graphs.get(name))
    Numbers.exists(n => g.nodes.get(n) == Here(v))
  }

  def often(a: Id, b: Id): int = if (links.keys().contains((a, b))) links.get((a, b)) else 0
  pure def without(m: (Id, Id) -> int, gone: Set[(Id, Id)]): (Id, Id) -> int =
    m.keys().exclude(gone).mapBy(l => m.get(l))

  // ------------------------------------------------------------------
  // Steps
  // ------------------------------------------------------------------

  action init = all {
    graphs' = Map(1 -> Settled(Empty)),
    vertices' = Set(),
    links' = Map(),
    given' = Set(),
    added' = 0,
  }

  /// A vertex is added to partition `part`, at a number that is free. The
  /// graph counts it, and its marker may need a number too.
  action add(part: int, n: int): bool = {
    val name = holds(part)
    val g = main(graphs.get(name))
    val marked = g.counts.keys().contains(part)
    val v = { part: part, count: if (marked) g.counts.get(part) else 0 }
    all {
      g.nodes.get(n) == Free,
      marked or Numbers.filter(m => g.nodes.get(m) == Free).size() > 1,
      added < Added,
      graphs' = graphs.setBy(name, h => grown(h, v, n)),
      vertices' = vertices.union(Set(v)),
      given' = given.union(Set(v)),
      added' = added + 1,
      links' = links,
    }
  }

  /// `h` with a node that stands for `v`: the one there is, or a ghost at
  /// `n`.
  pure def hosting(h: Held, v: Id, n: int): Held =
    if (standing(main(h), v)) h else haunted(h, v, n)
  /// Whether it has room for that.
  pure def hosts(h: Held, v: Id, n: int): bool =
    standing(main(h), v) or main(h).nodes.get(n) == Free

  /// One more edge from `a` to `b`: in the graph of each.
  action link(a: Id, b: Id, n: int, m: int): bool = {
    val from = place(a)
    val goal = place(b)
    all {
      a != b,
      links.keys().fold(0, (sum, l) => sum + links.get(l)) < Linked,
      hosts(graphs.get(from), b, n),
      hosts(graphs.get(goal), a, m),
      graphs' = if (from == goal) graphs.setBy(from, h => tie(h, a, b, 1))
        else graphs.setBy(from, h => tie(hosting(h, b, n), a, b, 1))
          .setBy(goal, h => tie(hosting(h, a, m), a, b, 1)),
      links' = links.put((a, b), often(a, b) + 1),
      vertices' = vertices,
      given' = given,
      added' = added,
    }
  }

  /// One of the edges from `a` to `b` is removed.
  action unlink(a: Id, b: Id): bool = all {
    often(a, b) > 0,
    graphs' = Set(place(a), place(b)).fold(graphs, (held, name) =>
      held.setBy(name, h => swept(tie(h, a, b, -1)))),
    links' = if (often(a, b) == 1) without(links, Set((a, b))) else links.set((a, b), often(a, b) - 1),
    vertices' = vertices,
    given' = given,
    added' = added,
  }

  /// Vertex `v` is removed with its edges, from every graph that knows it.
  action remove(v: Id): bool = all {
    vertices.contains(v),
    graphs' = graphs.keys().mapBy(g => {
      val h = graphs.get(g)
      if (standing(main(h), v)) swept(leave(h, v)) else h
    }),
    links' = without(links, links.keys().filter(l => l._1 == v or l._2 == v)),
    vertices' = vertices.exclude(Set(v)),
    given' = given,
    added' = added,
  }

  /// The half of `g` that partitions `mine` go to, as it goes on with the
  /// graph as it was: a vertex of the other is a ghost where an edge of its own
  /// needs it, and holds its number where none does.
  pure def half(g: Graph, mine: Set[int]): Held = {
    def own = (n) => match g.nodes.get(n) {
      | Here(v) => mine.contains(v.part)
      | Marker(part) => mine.contains(part)
      | _ => false
    }
    val edges = g.edges.keys().filter(e => own(e._1) or own(e._2)).mapBy(e => g.edges.get(e))
    def needed = (n) => edges.keys().exists(e => e._1 == n or e._2 == n)
    Copying({
      old: {
        nodes: Numbers.mapBy(n =>
          if (own(n) or g.nodes.get(n) == Free) g.nodes.get(n)
          else if (needed(n)) Ghost(idOf(g.nodes.get(n)))
          else Others),
        edges: edges,
        beside: g.beside.keys().filter(n => own(n)).mapBy(n => g.beside.get(n)),
        counts: g.counts.keys().intersect(mine).mapBy(part => g.counts.get(part)),
      },
      fresh: Empty,
      reached: Set(),
    })
  }

  /// The graph that partition `at` is in is cut there, copied whole or not.
  action split(at: int): bool = {
    val name = holds(at)
    val g = main(graphs.get(name))
    all {
      name < at,
      graphs' = graphs
        .set(name, half(g, 1.to(Parts).filter(part => part < at)))
        .put(at, half(g, 1.to(Parts).filter(part => part >= at))),
      vertices' = vertices,
      links' = links,
      given' = given,
      added' = added,
    }
  }

  /// `fresh` once the node at `n` of `old` is copied too, with its
  /// partition's marker, and with its edges to those of `reached`, and itself.
  pure def onward(old: Graph, fresh: Graph, reached: Set[int], n: int): Graph = {
    val node = old.nodes.get(n)
    val copied = match node {
      | Here(v) => marked(seated(fresh, node, lowest(fresh)), v.part, old.counts.get(v.part))
      | Marker(part) => marked(fresh, part, old.counts.get(part))
      | _ => fresh
    }
    val got = reached.union(Set(n))
    old.edges.keys()
      .filter(e => (e._1 == n and got.contains(e._2)) or (e._2 == n and got.contains(e._1)))
      .fold(copied, (g, e) => {
        val a = idOf(old.nodes.get(e._1))
        val b = idOf(old.nodes.get(e._2))
        linked(knowing(knowing(g, a), b), a, b, old.edges.get(e))
      })
  }

  /// A half copies the node at `n`, if it was not reached, or goes on with
  /// the fresh graph alone once all were. The code copies the nodes with many
  /// edges first, and the others in the order of their numbers.
  action copy(name: int, n: int): bool = all {
    graphs.keys().contains(name),
    match graphs.get(name) {
      | Settled(_) => false
      | Copying(c) => c.reached == Numbers or not(c.reached.contains(n))
    },
    graphs' = graphs.setBy(name, h => match h {
      | Settled(g) => Settled(g)
      | Copying(c) =>
          if (c.reached == Numbers) Settled(c.fresh)
          else Copying({ ...c, fresh: onward(c.old, c.fresh, c.reached, n), reached: c.reached.union(Set(n)) })
    }),
    vertices' = vertices,
    links' = links,
    given' = given,
    added' = added,
  }

  /// Copies the node at the lowest number not reached, or is done with it.
  action proceed(name: int): bool = copy(name, match graphs.get(name) {
    | Settled(_) => 0
    | Copying(c) => Numbers.fold(Room, (least, n) => if (n < least and not(c.reached.contains(n))) n else least)
  })

  action step = any {
    nondet part = 1.to(Parts).oneOf()
    nondet n = Numbers.oneOf()
    add(part, n),
    all {
      vertices != Set(),
      nondet a = vertices.oneOf()
      nondet b = vertices.oneOf()
      nondet n = Numbers.oneOf()
      nondet m = Numbers.oneOf()
      any {
        link(a, b, n, m),
        unlink(a, b),
        remove(a),
      },
    },
    nondet at = 1.to(Parts).oneOf()
    split(at),
    nondet name = graphs.keys().oneOf()
    nondet n = Numbers.oneOf()
    copy(name, n),
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Whoever holds the ID of a vertex finds it.
  val found = vertices.forall(v => lives(v, place(v)))

  /// Whoever holds that of one removed finds none, wherever they look.
  val forgotten = given.exclude(vertices).forall(v =>
    graphs.keys().forall(g => not(standing(main(graphs.get(g)), v))))

  /// No two vertices ever had one ID.
  val unique = given.size() == added

  /// A vertex lives in one graph, and stands once in any.
  val once = vertices.forall(v => graphs.keys().forall(name => {
    val g = main(graphs.get(name))
    and {
      lives(v, name) implies name == place(v),
      Numbers.filter(n => stands(g.nodes.get(n), v)).size() <= 1,
    }
  }))

  /// The edges of a graph are those that a vertex of it has, all of them, and
  /// each as often as there are.
  val whole = graphs.keys().forall(name => {
    val g = main(graphs.get(name))
    def ends = (e) => (idOf(g.nodes.get(e._1)), idOf(g.nodes.get(e._2)))
    and {
      g.edges.keys().map(e => ends(e)) == links.keys().filter(l => place(l._1) == name or place(l._2) == name),
      g.edges.keys().forall(e => g.edges.get(e) == links.get(ends(e))),
    }
  })

  /// A ghost is there for an edge.
  val needed = graphs.keys().forall(name => {
    val g = main(graphs.get(name))
    Numbers.forall(n => not(idle(g, n)))
  })

  /// What is kept beside a number is its vertex's, and there is such for each.
  val beside = graphs.keys().forall(name => {
    val g = main(graphs.get(name))
    Numbers.forall(n =>
      if (g.beside.keys().contains(n)) g.nodes.get(n) == Here(g.beside.get(n))
      else g.nodes.get(n) != Here(idOf(g.nodes.get(n))))
  })

  /// A partition's marker says more than any ID given there, in the one graph
  /// that has it.
  val counted = given.forall(v => {
    val g = main(graphs.get(place(v)))
    and {
      g.counts.keys().contains(v.part) and g.counts.get(v.part) > v.count,
      Numbers.filter(n => g.nodes.get(n) == Marker(v.part)).size() == 1,
    }
  })

  /// The fresh graph is the old one, as far as it got.
  val faithful = graphs.keys().forall(name => match graphs.get(name) {
    | Settled(_) => true
    | Copying(c) => {
        def vertices_of = (g, ns) => ns.filter(n => g.nodes.get(n) == Here(idOf(g.nodes.get(n))))
          .map(n => (g.nodes.get(n), g.beside.keys().contains(n)))
        def tied = (g, ns) => g.edges.keys().filter(e => ns.contains(e._1) and ns.contains(e._2))
          .map(e => (idOf(g.nodes.get(e._1)), idOf(g.nodes.get(e._2)), g.edges.get(e)))
        and {
          vertices_of(c.fresh, Numbers) == vertices_of(c.old, c.reached),
          tied(c.fresh, Numbers) == tied(c.old, c.reached),
          Numbers.forall(n => not(idle(c.fresh, n))),
          c.fresh.counts.keys().forall(part => c.fresh.counts.get(part) == c.old.counts.get(part)),
          c.fresh.beside.keys().forall(n => c.fresh.counts.keys().contains(c.fresh.beside.get(n).part)),
          Numbers.forall(n => {
            val node = c.fresh.nodes.get(n)
            idOf(node).part == 0 or Numbers.filter(m => stands(c.fresh.nodes.get(m), idOf(node))).size() == 1
          }),
        }
      }
  })

  val safety = and { found, forgotten, unique, once, whole, needed, beside, counted, faithful }

  // ------------------------------------------------------------------
  // Witnesses: states worth reaching, as invariants that do not hold.
  // ------------------------------------------------------------------

  /// A graph is copied that was cut on both sides.
  val inner = not(graphs.keys().exists(name =>
    name > 1 and holds(Parts) > name and not(settled(graphs.get(name)))
      and main(graphs.get(name)).beside.keys() != Set()))
  /// An edge was added between two nodes while their graph is copied, one of
  /// which the fresh graph has.
  val between = not(graphs.keys().exists(name => match graphs.get(name) {
    | Settled(_) => false
    | Copying(c) => and {
        c.old.edges.keys().exists(e => c.reached.contains(e._1) != c.reached.contains(e._2)),
        c.fresh.edges.keys() != Set(),
      }
  }))
}

module small {
  import halves(Room = 6, Parts = 3, Added = 6, Linked = 5).*

  pure val a = { part: 1, count: 0 }
  pure val b = { part: 1, count: 1 }
  pure val y = { part: 2, count: 0 }
  pure val z = { part: 3, count: 0 }

  /// Both halves keep the edge between them, each with a ghost of the other's
  /// end, and pack what they hold.
  run anEdgeBetweenHalvesTest =
    init
      .then(add(1, 2))
      .then(add(2, 3))
      .then(link(a, y, 0, 0))
      .then(split(2))
      .then(7.reps(_ => proceed(1)))
      .then(7.reps(_ => proceed(2)))
      .expect(and {
        safety,
        main(graphs.get(1)).nodes == Map(0 -> Marker(1), 1 -> Here(a), 2 -> Ghost(y), 3 -> Free, 4 -> Free, 5 -> Free),
        main(graphs.get(2)).nodes == Map(0 -> Marker(2), 1 -> Here(y), 2 -> Ghost(a), 3 -> Free, 4 -> Free, 5 -> Free),
      })

  /// The number of a vertex removed goes to a new one at once, which has an
  /// ID of its own.
  run aNumberIsGivenAgainTest =
    init
      .then(add(1, 1))
      .then(remove(a))
      .expect(safety)
      .then(add(1, 1))
      .expect(safety and not(lives(a, 1)) and lives(b, 1))

  /// No ID is given again once all vertices of a partition are gone and its
  /// graph is written afresh.
  run countedOnTest =
    init
      .then(add(1, 0))
      .then(remove(a))
      .then(split(2))
      .then(7.reps(_ => proceed(1)))
      .then(add(1, 0))
      .fail()

  run countedOnElsewhereTest =
    init
      .then(add(1, 0))
      .then(remove(a))
      .then(split(2))
      .then(7.reps(_ => proceed(1)))
      .then(add(1, 1))
      .expect(safety and lives(b, 1))

  /// An edge added and one removed, while the fresh graph has one end of
  /// each, are there once and not at all.
  run changedWhileCopiedTest =
    init
      .then(add(1, 0))
      .then(add(1, 3))
      .then(link(b, a, 0, 0))
      .then(split(2))
      .then(proceed(1))
      .expect(safety)
      .then(link(a, b, 0, 0))
      .then(unlink(b, a))
      .then(6.reps(_ => proceed(1)))
      .expect(safety and main(graphs.get(1)).edges == Map((0, 2) -> 1))

  /// A vertex added at a number the fresh graph is past, and one removed that
  /// it has, are so in both.
  run seatedWhileCopiedTest =
    init
      .then(add(1, 1))
      .then(split(2))
      .then(3.reps(_ => proceed(1)))
      .then(add(1, 2))
      .then(remove(a))
      .then(4.reps(_ => proceed(1)))
      .expect(safety and lives(b, 1))

  /// A vertex added at a number the fresh graph is not at yet is not copied
  /// again there, and has its partition's marker.
  run seatedAheadTest =
    init
      .then(add(1, 0))
      .then(split(2))
      .then(add(1, 4))
      .expect(safety)
      .then(6.reps(_ => proceed(1)))
      .expect(safety and lives(b, 1))

  /// An edge added once the fresh graph has both ends is in both.
  run linkedOnceCopiedTest =
    init
      .then(add(1, 0))
      .then(add(1, 2))
      .then(split(2))
      .then(3.reps(_ => proceed(1)))
      .then(link(a, b, 0, 0))
      .then(4.reps(_ => proceed(1)))
      .expect(safety)

  /// A graph that is cut again while it is copied starts over, and each half
  /// has what is its own.
  run cutAgainTest =
    init
      .then(add(2, 0))
      .then(add(3, 2))
      .then(link(y, z, 0, 0))
      .then(split(2))
      .then(2.reps(_ => proceed(2)))
      .then(split(3))
      .expect(safety)
      .then(7.reps(_ => proceed(2)))
      .then(7.reps(_ => proceed(3)))
      .expect(safety and lives(y, 2) and lives(z, 3))

  /// The numbers of the other half's vertices are not given while the old
  /// graph is there.
  run notWhileItIsHeldTest =
    init
      .then(add(1, 0))
      .then(split(2))
      .then(add(2, 0))
      .fail()
}

/// Small enough for the model checker: one graph, which splits once.
module tiny {
  import halves(Room = 3, Parts = 2, Added = 2, Linked = 1).*
}
