// -*- mode: Bluespec; -*-

/// The split of a shard's graph in two, written afresh with numbers packed.
///
/// A shard keeps one graph. Its nodes are its vertices, and the ghosts that
/// stand for vertices of other graphs at the far end of an edge. A vertex is
/// known for good by its ID: the graph it was added to, and how many were
/// added there before it. Its number in the graph that holds it now is the
/// graph's own business, and so is that of a ghost. This spec checks that
/// whoever holds an ID finds the vertex, and no other, whatever was split,
/// moved, removed and added since. The code is not written yet: the spec
/// comes first.
///
/// - A graph that is full splits into two of new names, which the registry
///   counts out. Each half goes on at once with the graph as it was, and
///   beside it writes a fresh one of what is its own, a node of the old
///   graph after another: each step is an entry of the shard's log. Then the
///   fresh graph takes over. Its numbers have no gaps, so it is as small as
///   what it holds.
/// - What changes meanwhile changes in the old graph, and in the fresh one
///   as far as that got: a node that was copied, and an edge whose two ends
///   were.
/// - The numbers of the other half's vertices are not given in the old graph:
///   it still holds them there.
/// - What is kept beside a vertex, such as its properties, lies under its
///   number, is copied with it, and goes when the number is given up.
/// - What is left of a graph that split is which half each vertex went to.
///   Whoever asks for a vertex by the old graph's name follows it, through as
///   many splits as there were.
/// - A vertex may move to another graph by itself. It keeps its ID, and a
///   table says where it went.
///
/// A step here is one entry of a shard's log, or a transaction across shards
/// whole: `specs/edges` is about the edge in two parts, and a shard with a
/// part prepared does not split (`ShardStateOn::split`). A reader of a past
/// moment is told what changed since by IDs, so no number matters to it.
module halves {
  /// The numbers of a graph: `0.to(Room - 1)`.
  const Room: int
  /// The graphs there are at first, and the most there are ever.
  const First: int
  const Most: int
  /// The most vertices added in a run, and the most edges.
  const Added: int
  const Linked: int

  pure val Numbers: Set[int] = 0.to(Room - 1)
  pure val Names: Set[int] = 1.to(Most)

  /// A vertex, for good: the graph it was added to, and which it was there.
  type Id = { born: int, count: int }

  /// What a number of a graph is: free, a vertex that lives here, the ghost
  /// of one that lives elsewhere, or a vertex of the other half, which an old
  /// graph still holds.
  type Node = Free | Here(Id) | Ghost(Id) | Others

  /// A graph: its nodes, how many edges lead from one number to another, and
  /// whose is what is kept beside each number.
  type Graph = { nodes: int -> Node, edges: (int, int) -> int, beside: int -> Id }

  /// What a shard has of its graph: the one it goes by, and, while it writes
  /// it afresh, the fresh one, with the numbers below `upto` copied.
  type Held = Settled(Graph) | Copying({ old: Graph, fresh: Graph, upto: int })

  /// The graphs that have not split.
  var graphs: int -> Held
  /// For each graph that split, the half each of its vertices went to.
  var routes: int -> (Id -> int)
  /// The vertices that moved by themselves, and where to.
  var strays: Id -> int
  /// How many vertices were added to each graph.
  var counts: int -> int
  /// The name the registry gives next.
  var upcoming: int

  /// Ghost state: the vertices and edges there are, each edge with how often,
  /// every ID given, and how many were.
  var vertices: Set[Id]
  var links: (Id, Id) -> int
  var given: Set[Id]
  var added: int

  // ------------------------------------------------------------------
  // A graph
  // ------------------------------------------------------------------

  pure val Empty: Graph = { nodes: Numbers.mapBy(_ => Free), edges: Map(), beside: Map() }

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
      | Ghost(_) => g.beside
      | Free => g.beside
      | Others => g.beside
    },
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
    nodes: g.nodes.set(n, Free),
    edges: g.edges.keys().filter(e => e._1 != n and e._2 != n).mapBy(e => g.edges.get(e)),
    beside: g.beside.keys().exclude(Set(n)).mapBy(m => g.beside.get(m)),
  }

  /// Whether the node at `n` is a ghost that no edge needs.
  pure def idle(g: Graph, n: int): bool = match g.nodes.get(n) {
    | Ghost(_) => not(met(g, n))
    | Here(_) => false
    | Free => false
    | Others => false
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

  /// `h` with a node at `n`; in the fresh graph too, once it is past `n`.
  pure def seat(h: Held, node: Node, n: int): Held = match h {
    | Settled(g) => Settled(seated(g, node, n))
    | Copying(c) => Copying({
        ...c,
        old: seated(c.old, node, n),
        fresh: if (n < c.upto) seated(c.fresh, node, lowest(c.fresh)) else c.fresh,
      })
  }

  /// Whether the fresh graph has both ends of an edge from `a` to `b`.
  pure def reached(old: Graph, upto: int, a: Id, b: Id): bool =
    numberOf(old, a) < upto and numberOf(old, b) < upto

  pure def tie(h: Held, a: Id, b: Id, more: int): Held = match h {
    | Settled(g) => Settled(linked(g, a, b, more))
    | Copying(c) => Copying({
        ...c,
        old: linked(c.old, a, b, more),
        fresh: if (reached(c.old, c.upto, a, b)) linked(c.fresh, a, b, more) else c.fresh,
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

  /// `h` without the ghosts that no edge of the graph it goes by needs.
  pure def swept(h: Held): Held =
    Numbers.fold(h, (held, n) => {
      val g = main(held)
      if (idle(g, n)) leave(held, idOf(g.nodes.get(n))) else held
    })

  /// Whom a node is of; no one, for a number that is of none.
  pure def idOf(n: Node): Id = match n {
    | Here(v) => v
    | Ghost(v) => v
    | Free => { born: 0, count: 0 }
    | Others => { born: 0, count: 0 }
  }

  // ------------------------------------------------------------------
  // Where a vertex is
  // ------------------------------------------------------------------

  /// The graph that holds what graph `name` held of `v`: a graph's name is
  /// higher than that of the one it was split from.
  def follow(v: Id, name: int): int =
    Names.fold(name, (at, _) =>
      if (routes.keys().contains(at)) routes.get(at).get(v) else at)

  /// Where whoever holds `v` looks for it; the IDs of a graph that split are
  /// those it held then.
  def place(v: Id): int = follow(v, if (strays.keys().contains(v)) strays.get(v) else v.born)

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
    graphs' = 1.to(First).mapBy(_ => Settled(Empty)),
    routes' = Map(),
    strays' = Map(),
    counts' = 1.to(First).mapBy(_ => 0),
    upcoming' = First + 1,
    vertices' = Set(),
    links' = Map(),
    given' = Set(),
    added' = 0,
  }

  /// A vertex is added to graph `name`, at a number that is free.
  action add(name: int, n: int): bool = {
    val v = { born: name, count: counts.get(name) }
    all {
      graphs.keys().contains(name),
      main(graphs.get(name)).nodes.get(n) == Free,
      added < Added,
      graphs' = graphs.setBy(name, h => seat(h, Here(v), n)),
      counts' = counts.setBy(name, c => c + 1),
      vertices' = vertices.union(Set(v)),
      given' = given.union(Set(v)),
      added' = added + 1,
      links' = links,
      routes' = routes,
      strays' = strays,
      upcoming' = upcoming,
    }
  }

  /// `h` with a node that stands for `v`: the one there is, or a ghost at
  /// `n`.
  pure def hosting(h: Held, v: Id, n: int): Held =
    if (standing(main(h), v)) h else seat(h, Ghost(v), n)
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
      counts' = counts,
      routes' = routes,
      strays' = strays,
      upcoming' = upcoming,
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
    counts' = counts,
    routes' = routes,
    strays' = strays,
    upcoming' = upcoming,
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
    counts' = counts,
    routes' = routes,
    strays' = strays,
    upcoming' = upcoming,
  }

  /// The half of `g` that `mine` go to, as it goes on with the graph as it
  /// was: a vertex of the other is a ghost where an edge of its own needs it,
  /// and holds its number where none does.
  pure def half(g: Graph, mine: Set[Id]): Held = {
    def own = (n) => match g.nodes.get(n) {
      | Here(v) => mine.contains(v)
      | Ghost(_) => false
      | Free => false
      | Others => false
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
      },
      fresh: Empty,
      upto: 0,
    })
  }

  /// Graph `name` splits: those of `leftward` go to one half, the others to
  /// the other.
  action split(name: int, leftward: Set[Id]): bool = {
    val g = main(graphs.get(name))
    val names = (upcoming, upcoming + 1)
    val here = vertices.filter(v => place(v) == name)
    all {
      graphs.keys().contains(name),
      settled(graphs.get(name)),
      upcoming < Most,
      graphs' = graphs.keys().exclude(Set(name)).mapBy(g2 => graphs.get(g2))
        .put(names._1, half(g, here.intersect(leftward)))
        .put(names._2, half(g, here.exclude(leftward))),
      // One removed is sought in either: neither knows it.
      routes' = routes.put(name, given.mapBy(v => if (leftward.contains(v)) names._1 else names._2)),
      counts' = counts.put(names._1, 0).put(names._2, 0),
      upcoming' = upcoming + 2,
      strays' = strays,
      vertices' = vertices,
      links' = links,
      given' = given,
      added' = added,
    }
  }

  /// `c` once the node at the number it got to is copied, with its edges to
  /// those copied before.
  pure def onward(old: Graph, fresh: Graph, upto: int): Graph = {
    val node = old.nodes.get(upto)
    if (node == Free or node == Others) fresh
    else {
      val v = idOf(node)
      val more = seated(fresh, node, lowest(fresh))
      old.edges.keys()
        .filter(e => (e._1 == upto and e._2 <= upto) or (e._2 == upto and e._1 <= upto))
        .fold(more, (g, e) => linked(g, idOf(old.nodes.get(e._1)), idOf(old.nodes.get(e._2)), old.edges.get(e)))
    }
  }

  /// A half copies its next node, or goes on with the fresh graph alone.
  action copy(name: int): bool = all {
    graphs.keys().contains(name),
    not(settled(graphs.get(name))),
    graphs' = graphs.setBy(name, h => match h {
      | Settled(g) => Settled(g)
      | Copying(c) =>
          if (c.upto == Room) Settled(c.fresh)
          else Copying({ ...c, fresh: onward(c.old, c.fresh, c.upto), upto: c.upto + 1 })
    }),
    routes' = routes,
    strays' = strays,
    counts' = counts,
    upcoming' = upcoming,
    vertices' = vertices,
    links' = links,
    given' = given,
    added' = added,
  }

  /// The edges of `v`, and whom they lead to.
  def mine(v: Id): Set[(Id, Id)] = links.keys().filter(l => l._1 == v or l._2 == v)
  def near(v: Id): Set[Id] = mine(v).map(l => if (l._1 == v) l._2 else l._1)

  /// Vertex `v` moves to graph `goal` by itself, where it and the ghosts of
  /// its neighbors take the lowest numbers. Neither graph is being copied.
  action move(v: Id, goal: int): bool = {
    val from = place(v)
    val target = main(graphs.get(goal))
    // Its ghost gives way to it.
    val cleared = if (standing(target, v)) left(target, numberOf(target, v)) else target
    val strangers = near(v).filter(w => not(standing(target, w)))
    val hosted = strangers.fold(seated(cleared, Here(v), lowest(cleared)), (g, w) => seated(g, Ghost(w), lowest(g)))
    val source = main(graphs.get(from))
    val at = numberOf(source, v)
    all {
      vertices.contains(v),
      graphs.keys().contains(goal),
      goal != from,
      settled(graphs.get(goal)),
      settled(graphs.get(from)),
      Numbers.filter(n => cleared.nodes.get(n) == Free).size() > strangers.size(),
      graphs' = graphs
        .set(goal, Settled(mine(v).fold(hosted, (g, l) => linked(g, l._1, l._2, often(l._1, l._2)))))
        // Edges between two others that live elsewhere are not its any more.
        .set(from, swept(Settled({
          ...source,
          nodes: source.nodes.set(at, Ghost(v)),
          beside: source.beside.keys().exclude(Set(at)).mapBy(n => source.beside.get(n)),
          edges: source.edges.keys()
            .filter(e => Set(e._1, e._2).exists(n => n != at and source.nodes.get(n) == Here(idOf(source.nodes.get(n)))))
            .mapBy(e => source.edges.get(e)),
        }))),
      strays' = strays.put(v, goal),
      routes' = routes,
      counts' = counts,
      upcoming' = upcoming,
      vertices' = vertices,
      links' = links,
      given' = given,
      added' = added,
    }
  }

  action step = any {
    nondet name = graphs.keys().oneOf()
    nondet n = Numbers.oneOf()
    add(name, n),
    all {
      vertices != Set(),
      nondet a = vertices.oneOf()
      nondet b = vertices.oneOf()
      nondet n = Numbers.oneOf()
      nondet m = Numbers.oneOf()
      nondet goal = graphs.keys().oneOf()
      any {
        link(a, b, n, m),
        unlink(a, b),
        remove(a),
        move(a, goal),
      },
    },
    nondet name = graphs.keys().oneOf()
    nondet leftward = vertices.powerset().oneOf()
    split(name, leftward),
    nondet name = graphs.keys().oneOf()
    copy(name),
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

  /// The fresh graph is the old one, as far as it got.
  val faithful = graphs.keys().forall(name => match graphs.get(name) {
    | Settled(_) => true
    | Copying(c) => {
        val got = Numbers.filter(n => n < c.upto and not(Set(Free, Others).contains(c.old.nodes.get(n))))
        def told = (g, ns) => ns.map(n => (g.nodes.get(n), g.beside.keys().contains(n)))
        def tied = (g, ns) => g.edges.keys().filter(e => ns.contains(e._1) and ns.contains(e._2))
          .map(e => (idOf(g.nodes.get(e._1)), idOf(g.nodes.get(e._2)), g.edges.get(e)))
        val taken = Numbers.filter(n => c.fresh.nodes.get(n) != Free)
        and {
          told(c.fresh, taken) == told(c.old, got),
          taken.size() == got.size(),
          tied(c.fresh, Numbers) == tied(c.old, got),
        }
      }
  })

  val safety = and { found, forgotten, unique, once, whole, needed, beside, faithful }

  // ------------------------------------------------------------------
  // Witnesses: states worth reaching, as invariants that do not hold.
  // ------------------------------------------------------------------

  /// One that moved was found through the split of where it went.
  val strayed = not(vertices.exists(v =>
    strays.keys().contains(v) and routes.keys().contains(strays.get(v))))
  /// An edge was added between two nodes while their graph is copied, one of
  /// which the fresh graph has.
  val between = not(graphs.keys().exists(name => match graphs.get(name) {
    | Settled(_) => false
    | Copying(c) => and {
        c.upto < Room,
        c.old.edges.keys().exists(e => (e._1 < c.upto) != (e._2 < c.upto)),
        c.fresh.edges.keys() != Set(),
      }
  }))
}

module small {
  import halves(Room = 4, First = 2, Most = 6, Added = 6, Linked = 5).*

  pure val a = { born: 1, count: 0 }
  pure val b = { born: 1, count: 1 }
  pure val z = { born: 2, count: 0 }

  /// Both halves keep the edge between them, each with a ghost of the other's
  /// end, and pack what they hold.
  run anEdgeBetweenHalvesTest =
    init
      .then(add(1, 2))
      .then(add(1, 3))
      .then(link(a, b, 0, 0))
      .then(split(1, Set(a)))
      .then(5.reps(_ => copy(3)))
      .then(5.reps(_ => copy(4)))
      .expect(and {
        safety,
        main(graphs.get(3)).nodes == Map(0 -> Here(a), 1 -> Ghost(b), 2 -> Free, 3 -> Free),
        main(graphs.get(4)).nodes == Map(0 -> Ghost(a), 1 -> Here(b), 2 -> Free, 3 -> Free),
      })

  /// The number of a vertex removed goes to a new one at once, which has an
  /// ID of its own.
  run aNumberIsGivenAgainTest =
    init
      .then(add(1, 0))
      .then(remove(a))
      .expect(safety)
      .then(add(1, 0))
      .expect(safety and not(lives(a, 1)) and lives(b, 1))

  /// Whoever holds the ID of a vertex removed finds none, also where one that
  /// was born beside it moved to the number it had.
  run notOneThatMovedTest =
    init
      .then(add(1, 0))
      .then(add(1, 1))
      .then(remove(a))
      .then(split(1, Set()))
      .then(5.reps(_ => copy(3)))
      .then(5.reps(_ => copy(4)))
      .then(move(b, 3))
      .expect(safety and place(b) == 3 and main(graphs.get(3)).nodes.get(0) == Here(b))

  /// An edge added and one removed, while the fresh graph has one end of
  /// each, are there once and not at all.
  run changedWhileCopiedTest =
    init
      .then(add(1, 0))
      .then(add(1, 1))
      .then(link(b, a, 0, 0))
      .then(split(1, Set(a, b)))
      .then(copy(3))
      .then(link(a, b, 0, 0))
      .then(unlink(b, a))
      .then(4.reps(_ => copy(3)))
      .expect(safety and main(graphs.get(3)).edges == Map((0, 1) -> 1))

  /// A vertex added at a number the fresh graph is past, and one removed that
  /// it has, are so in both.
  run seatedWhileCopiedTest =
    init
      .then(add(1, 1))
      .then(split(1, Set(a)))
      .then(2.reps(_ => copy(3)))
      .then(add(3, 0))
      .then(remove(a))
      .then(3.reps(_ => copy(3)))
      .expect(safety and lives({ born: 3, count: 0 }, 3))

  /// An edge added once the fresh graph has both ends is in both.
  run linkedOnceCopiedTest =
    init
      .then(add(1, 0))
      .then(add(1, 1))
      .then(split(1, Set(a, b)))
      .then(2.reps(_ => copy(3)))
      .then(link(a, b, 0, 0))
      .then(3.reps(_ => copy(3)))
      .expect(safety)

  /// A vertex is found through two splits.
  run foundThroughSplitsTest =
    init
      .then(add(1, 0))
      .then(add(1, 1))
      .then(link(a, b, 0, 0))
      .then(split(1, Set()))
      .then(5.reps(_ => copy(4)))
      .then(move(a, 2))
      .then(split(4, Set(b)))
      .expect(safety and place(a) == 2 and place(b) == 5)

  /// The split of the graph that a vertex moved to takes it along.
  run movedThenSplitTest =
    init
      .then(add(1, 0))
      .then(move(a, 2))
      .then(split(2, Set(a)))
      .then(5.reps(_ => copy(3)))
      .expect(safety and place(a) == 3)

  /// The numbers of the other half's vertices are not given while the old
  /// graph is there.
  run notWhileItIsHeldTest =
    init
      .then(add(1, 0))
      .then(split(1, Set()))
      .then(add(3, 0))
      .fail()
}

/// Small enough for the model checker: one graph, which splits once.
module tiny {
  import halves(Room = 2, First = 1, Most = 3, Added = 2, Linked = 1).*
}
