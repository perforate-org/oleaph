// -*- mode: Bluespec; -*-

/// The split of a shard's graph in two, and the numbers it frees.
///
/// A shard keeps one graph. Its nodes are its vertices, and the ghosts that
/// stand for vertices of other graphs at the far end of an edge. A vertex is
/// known for good by the graph it was added to and its number there, and the
/// split of a graph changes neither: this spec checks that whoever holds
/// such an ID finds the vertex, and no other, whatever was split, moved,
/// removed and added since. The code is not written yet: the spec comes
/// first.
///
/// - A graph that is full splits into two of new names, never given before.
///   Each half starts as a copy, so every node has the number it had. A half
///   keeps the vertices of its side; one of the other side becomes a ghost
///   where an edge leads to it, and gives up its number where none does.
/// - What is left of the graph that split is which half each number went to,
///   which both halves keep. Whoever asks for a vertex by the old graph's
///   name follows it, through as many splits as there were.
/// - A number given up goes to a new vertex or ghost, unless it already was
///   that of a vertex added to this very graph: two vertices would have one
///   ID then. A split lifts that, as its halves have names of their own.
/// - A number is not given while a reader of a past moment may still ask for
///   who had it then.
/// - A vertex may move to another graph by itself, and leave a ghost behind
///   where edges need one. It has another number there and the same ID, and
///   a table says where it went.
///
/// A step here is one entry of a shard's log, or a transaction across shards
/// whole: `specs/edges` is about the edge in two parts, and a shard with a
/// part prepared does not split (`ShardStateOn::split`).
module halves {
  /// The numbers of a graph: `0.to(Room - 1)`.
  const Room: int
  /// The graphs there are at first, and the most there are ever.
  const First: int
  const Most: int
  /// The most vertices added in a run.
  const Added: int

  pure val Numbers: Set[int] = 0.to(Room - 1)
  pure val Names: Set[int] = 1.to(Most)

  /// A vertex, for good: the graph it was added to, and its number there.
  type Id = { born: int, number: int }
  /// Where a vertex is.
  type Place = { graph: int, number: int }

  /// What a number of a graph is: never given, a vertex that lives here,
  /// the ghost of one that lives elsewhere, or given up by either.
  type Node = Unused | Here(Id) | Ghost(Id) | Gone(Id)

  /// A graph: its nodes and the edges between them, by their numbers.
  type Graph = { nodes: int -> Node, edges: Set[(int, int)] }

  /// What a reader of a past moment may ask for.
  type Moment = { vertices: Set[Id], links: Set[(Id, Id)], strays: Id -> Place }

  /// The graphs that have not split.
  var graphs: int -> Graph
  /// For each graph that split, the half each number went to.
  var routes: int -> (int -> int)
  /// The vertices that moved by themselves, and where to.
  var strays: Id -> Place
  /// The name the next graph gets.
  var upcoming: int
  /// The moment a reader is at, if there is one.
  var past: Set[Moment]

  /// Ghost state: the vertices and edges there are, every ID given, and how
  /// many were.
  var vertices: Set[Id]
  var links: Set[(Id, Id)]
  var given: Set[Id]
  var count: int

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  /// Whether `n` stands for vertex `v`, as itself or as its ghost.
  pure def stands(n: Node, v: Id): bool = n == Here(v) or n == Ghost(v)
  /// Whether `n` was of `v` last.
  pure def was(n: Node, v: Id): bool = stands(n, v) or n == Gone(v)

  /// Whether a vertex lives at `n`.
  pure def lives(n: Node): bool = match n {
    | Here(_) => true
    | Unused => false
    | Ghost(_) => false
    | Gone(_) => false
  }

  /// `g` with those of `edges` that a vertex living in it has, and the ghosts
  /// these lead to: the others give up their numbers.
  pure def swept(g: Graph, edges: Set[(int, int)]): Graph = {
    val left = edges.filter(e => lives(g.nodes.get(e._1)) or lives(g.nodes.get(e._2)))
    {
      edges: left,
      nodes: g.nodes.keys().mapBy(n => match g.nodes.get(n) {
        | Ghost(v) => if (left.exists(e => e._1 == n or e._2 == n)) Ghost(v) else Gone(v)
        | Unused => Unused
        | Here(v) => Here(v)
        | Gone(v) => Gone(v)
      })
    }
  }

  /// Where the vertex that was at `at` is: a graph's name is higher than
  /// that of the one it was split from.
  pure def follow(at: Place, went: int -> (int -> int)): Place =
    Names.fold(at, (p, _) =>
      if (went.keys().contains(p.graph)) { ...p, graph: went.get(p.graph).get(p.number) } else p)

  /// Where whoever holds `v` looks for it, given who moved.
  def seek(v: Id, moved: Id -> Place): Place =
    follow(if (moved.keys().contains(v)) moved.get(v) else { graph: v.born, number: v.number }, routes)

  def place(v: Id): Place = seek(v, strays)
  def at(p: Place): Node = graphs.get(p.graph).nodes.get(p.number)

  /// Whether number `n` of graph `name` may be given.
  def spare(name: int, n: int): bool = match graphs.get(name).nodes.get(n) {
    | Unused => true
    | Here(_) => false
    | Ghost(_) => false
    | Gone(v) => v != { born: name, number: n } and past == Set()
  }

  /// `g` with a node that stands for `v`: the one there is, or a ghost at
  /// `n`.
  pure def hosting(g: Graph, v: Id, n: int): Graph =
    if (g.nodes.keys().exists(m => stands(g.nodes.get(m), v))) g
    else { ...g, nodes: g.nodes.set(n, Ghost(v)) }
  pure def standing(g: Graph, v: Id): bool =
    g.nodes.keys().exists(m => stands(g.nodes.get(m), v))
  /// The number of the node that stands for `v`.
  pure def numberOf(g: Graph, v: Id): int =
    g.nodes.keys().fold(-1, (found, m) => if (stands(g.nodes.get(m), v)) m else found)

  /// `g` with the edge from `a` to `b`, the one it lacks as a ghost at `n`.
  pure def linked(g: Graph, a: Id, b: Id, n: int): Graph = {
    val both = g.hosting(a, n).hosting(b, n)
    { ...both, edges: both.edges.union(Set((numberOf(both, a), numberOf(both, b)))) }
  }

  /// `g` without the edges that `gone` picks among those of `links`.
  pure def cut(g: Graph, gone: Set[(Id, Id)]): Graph =
    swept(g, g.edges.filter(e => not(gone.exists(l =>
      stands(g.nodes.get(e._1), l._1) and stands(g.nodes.get(e._2), l._2)))))

  // ------------------------------------------------------------------
  // Steps
  // ------------------------------------------------------------------

  action init = all {
    graphs' = 1.to(First).mapBy(_ => { nodes: Numbers.mapBy(_ => Unused), edges: Set() }),
    routes' = Map(),
    strays' = Map(),
    upcoming' = First + 1,
    past' = Set(),
    vertices' = Set(),
    links' = Set(),
    given' = Set(),
    count' = 0,
  }

  /// A vertex is added to graph `name`, as number `n`.
  action add(name: int, n: int): bool = {
    val v = { born: name, number: n }
    all {
      graphs.keys().contains(name),
      spare(name, n),
      count < Added,
      graphs' = graphs.setBy(name, g => { ...g, nodes: g.nodes.set(n, Here(v)) }),
      vertices' = vertices.union(Set(v)),
      given' = given.union(Set(v)),
      count' = count + 1,
      links' = links,
      routes' = routes,
      strays' = strays,
      upcoming' = upcoming,
      past' = past,
    }
  }

  /// An edge from `a` to `b`: in the graph of each, where one the other does
  /// not live in takes number `n` or `m` for its ghost, unless it has one.
  action link(a: Id, b: Id, n: int, m: int): bool = {
    val from = place(a).graph
    val goal = place(b).graph
    all {
      a != b,
      not(links.contains((a, b))),
      standing(graphs.get(from), b) or spare(from, n),
      standing(graphs.get(goal), a) or spare(goal, m),
      graphs' = graphs.set(from, linked(graphs.get(from), a, b, n))
        .setBy(goal, g => linked(g, a, b, m)),
      links' = links.union(Set((a, b))),
      vertices' = vertices,
      given' = given,
      count' = count,
      routes' = routes,
      strays' = strays,
      upcoming' = upcoming,
      past' = past,
    }
  }

  /// The edge from `a` to `b` is removed.
  action unlink(a: Id, b: Id): bool = all {
    links.contains((a, b)),
    graphs' = graphs.keys().mapBy(g => cut(graphs.get(g), Set((a, b)))),
    links' = links.exclude(Set((a, b))),
    vertices' = vertices,
    given' = given,
    count' = count,
    routes' = routes,
    strays' = strays,
    upcoming' = upcoming,
    past' = past,
  }

  /// Vertex `v` is removed with its edges.
  action remove(v: Id): bool = {
    val lost = links.filter(l => l._1 == v or l._2 == v)
    val p = place(v)
    all {
      vertices.contains(v),
      graphs' = graphs.keys().mapBy(g => cut(graphs.get(g), lost))
        .setBy(p.graph, g => { ...g, nodes: g.nodes.set(p.number, Gone(v)) }),
      links' = links.exclude(lost),
      vertices' = vertices.exclude(Set(v)),
      given' = given,
      count' = count,
      routes' = routes,
      strays' = strays,
      upcoming' = upcoming,
      past' = past,
    }
  }

  /// The half of `g` that the numbers `mine` go to: the vertices of the other
  /// are ghosts here at most.
  pure def half(g: Graph, mine: Set[int]): Graph =
    swept({ ...g, nodes: g.nodes.keys().mapBy(n => match g.nodes.get(n) {
      | Here(v) => if (mine.contains(n)) Here(v) else Ghost(v)
      | Ghost(v) => Ghost(v)
      | Gone(v) => Gone(v)
      | Unused => Unused
    }) }, g.edges)

  /// Graph `name` splits: the numbers `left` go to one half, the others to
  /// the other.
  action split(name: int, left: Set[int]): bool = {
    val halfOf = graphs.get(name)
    val names = (upcoming, upcoming + 1)
    all {
      graphs.keys().contains(name),
      upcoming < Most,
      graphs' = graphs.keys().exclude(Set(name)).mapBy(g => graphs.get(g))
        .put(names._1, half(halfOf, left))
        .put(names._2, half(halfOf, Numbers.exclude(left))),
      routes' = routes.put(name, Numbers.mapBy(n => if (left.contains(n)) names._1 else names._2)),
      upcoming' = upcoming + 2,
      strays' = strays,
      past' = past,
      vertices' = vertices,
      links' = links,
      given' = given,
      count' = count,
    }
  }

  /// Vertex `v` moves to graph `goal` by itself, as number `n` unless its
  /// ghost is there already; the neighbors `goal` does not know take
  /// `spares`, one each.
  action move(v: Id, goal: int, n: int, spares: int -> Id): bool = {
    val p = place(v)
    val mine = links.filter(l => l._1 == v or l._2 == v)
    val target = graphs.get(goal)
    val home = if (standing(target, v)) numberOf(target, v) else n
    val seated = { ...target, nodes: target.nodes.set(home, Here(v)) }
    val hosted = spares.keys().fold(seated, (g, m) => { ...g, nodes: g.nodes.set(m, Ghost(spares.get(m))) })
    all {
      vertices.contains(v),
      graphs.keys().contains(goal),
      goal != p.graph,
      standing(target, v) or spare(goal, n),
      spares.keys().forall(m => m != home and spare(goal, m)),
      // Each neighbor is known there once.
      strangers(v, goal) == spares.keys().map(m => spares.get(m)),
      spares.keys().size() == strangers(v, goal).size(),
      graphs' = graphs
        .setBy(p.graph, g => swept({ ...g, nodes: g.nodes.set(p.number, Ghost(v)) }, g.edges))
        .set(goal, { ...hosted, edges: hosted.edges.union(
          mine.map(l => (numberOf(hosted, l._1), numberOf(hosted, l._2)))) }),
      strays' = strays.put(v, { graph: goal, number: home }),
      routes' = routes,
      upcoming' = upcoming,
      past' = past,
      vertices' = vertices,
      links' = links,
      given' = given,
      count' = count,
    }
  }

  /// The neighbors of `v` that no node of graph `name` stands for.
  def strangers(v: Id, name: int): Set[Id] =
    links.filter(l => l._1 == v or l._2 == v)
      .map(l => if (l._1 == v) l._2 else l._1)
      .filter(w => not(standing(graphs.get(name), w)))

  /// Whom a node is of; no one, for one never given.
  pure def idOf(n: Node): Id = match n {
    | Unused => { born: 0, number: 0 }
    | Here(v) => v
    | Ghost(v) => v
    | Gone(v) => v
  }

  /// A reader stays at this moment.
  action pin: bool = all {
    past == Set(),
    past' = Set({ vertices: vertices, links: links, strays: strays }),
    graphs' = graphs,
    routes' = routes,
    strays' = strays,
    upcoming' = upcoming,
    vertices' = vertices,
    links' = links,
    given' = given,
    count' = count,
  }

  /// The reader is done, or too old to be served.
  action release: bool = all {
    past != Set(),
    past' = Set(),
    graphs' = graphs,
    routes' = routes,
    strays' = strays,
    upcoming' = upcoming,
    vertices' = vertices,
    links' = links,
    given' = given,
    count' = count,
  }

  /// A move that picks its numbers: the lowest to give.
  action moveAnywhere(v: Id, goal: int): bool = {
    val free = Numbers.filter(n => spare(goal, n)).fold([], (l, n) => l.append(n))
    val near = strangers(v, goal).fold([], (l, w) => l.append(w))
    all {
      free.length() > near.length(),
      move(v, goal, free[0], near.indices().fold(Map(), (m, i) => m.put(free[i + 1], near[i]))),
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
        moveAnywhere(a, goal),
      },
    },
    nondet name = graphs.keys().oneOf()
    nondet left = Numbers.powerset().oneOf()
    split(name, left),
    pin,
    release,
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Whoever holds the ID of a vertex finds it.
  val found = vertices.forall(v => at(place(v)) == Here(v))

  /// Whoever holds that of one removed finds none.
  val forgotten = given.exclude(vertices).forall(v => at(place(v)) != Here(v))

  /// No two vertices ever had one ID.
  val unique = given.size() == count

  /// A vertex lives in one graph, once, and stands once in any.
  val once = graphs.keys().forall(g => {
    val nodes = graphs.get(g).nodes
    nodes.keys().forall(n => and {
      vertices.forall(v => nodes.get(n) == Here(v) implies place(v) == { graph: g, number: n }),
      nodes.get(n) != Here(idOf(nodes.get(n))) or vertices.contains(idOf(nodes.get(n))),
      nodes.keys().forall(m => vertices.forall(v =>
        stands(nodes.get(n), v) and stands(nodes.get(m), v) implies n == m)),
    })
  })

  /// The edges of a graph are those that a vertex of it has, all of them.
  val whole = graphs.keys().forall(name => {
    val g = graphs.get(name)
    g.edges.map(e => (idOf(g.nodes.get(e._1)), idOf(g.nodes.get(e._2))))
      == links.filter(l => place(l._1).graph == name or place(l._2).graph == name)
  })

  /// A ghost is there for an edge, and none is of a vertex removed.
  val needed = graphs.keys().forall(name => {
    val g = graphs.get(name)
    g.nodes.keys().forall(n => given.forall(v =>
      g.nodes.get(n) == Ghost(v) implies g.edges.exists(e => e._1 == n or e._2 == n) and vertices.contains(v)))
  })

  /// A reader of a past moment finds the numbers of then: that of each
  /// vertex and, beside it, those of its neighbors.
  val kept = past.forall(t => and {
    t.vertices.forall(v => was(at(seek(v, t.strays)), v)),
    t.links.forall(l => Set((l._1, l._2), (l._2, l._1)).forall(e => {
      val nodes = graphs.get(seek(e._1, t.strays).graph).nodes
      nodes.keys().exists(n => was(nodes.get(n), e._2))
    })),
  })

  val safety = and { found, forgotten, unique, once, whole, needed, kept }

  // ------------------------------------------------------------------
  // Witnesses: states worth reaching, as invariants that do not hold.
  // ------------------------------------------------------------------

  /// A half gave a number to a new vertex, while the one that had it before
  /// the split lives on in the other half.
  val shared = not(vertices.exists(v => vertices.exists(w => and {
    v.number == w.number,
    routes.keys().contains(v.born),
    routes.get(v.born).get(v.number) != w.born,
    Numbers.exists(n => routes.get(v.born).get(n) == w.born),
  })))
  /// A vertex was found through two splits.
  val twice = not(vertices.exists(v => and {
    routes.keys().contains(v.born),
    routes.keys().contains(routes.get(v.born).get(v.number)),
    not(strays.keys().contains(v)),
  }))
  /// One that moved was found through the split of where it went.
  val strayed = not(vertices.exists(v =>
    strays.keys().contains(v) and routes.keys().contains(strays.get(v).graph)))
}

module small {
  import halves(Room = 3, First = 2, Most = 6, Added = 6).*

  pure val a = { born: 1, number: 0 }
  pure val b = { born: 1, number: 1 }
  pure val c = { born: 1, number: 2 }
  pure val z = { born: 2, number: 0 }

  /// Both halves keep the edge between them, each with a ghost of the
  /// other's end, and the ghosts elsewhere stay as they are.
  run anEdgeBetweenHalvesTest =
    init
      .then(add(1, 0))
      .then(add(1, 1))
      .then(add(2, 0))
      .then(link(a, b, 0, 0))
      .then(link(z, b, 1, 2))
      .then(split(1, Set(0)))
      .expect(and {
        safety,
        graphs.get(3).nodes == Map(0 -> Here(a), 1 -> Ghost(b), 2 -> Gone(z)),
        graphs.get(4).nodes == Map(0 -> Ghost(a), 1 -> Here(b), 2 -> Ghost(z)),
        graphs.get(2).nodes.get(1) == Ghost(b),
      })

  /// A half gives the number of a vertex of the other to a new one: two have
  /// the number, and each its ID.
  run aNumberIsGivenAgainTest =
    init
      .then(add(1, 0))
      .then(add(1, 1))
      .then(split(1, Set(0)))
      .then(add(3, 1))
      .expect(safety and place(b) == { graph: 4, number: 1 }
        and place({ born: 3, number: 1 }) == { graph: 3, number: 1 })

  /// The number of a vertex removed is not given again under the same name.
  run notUnderTheSameNameTest =
    init
      .then(add(1, 0))
      .then(remove(a))
      .then(add(1, 0))
      .fail()

  /// It is once the graph split.
  run underAnotherNameTest =
    init
      .then(add(1, 0))
      .then(remove(a))
      .then(split(1, Set(0)))
      .then(add(3, 0))
      .expect(safety and at(place(a)) == Here({ born: 3, number: 0 }))

  /// Nor is it while a reader is at a moment when another had it.
  run notWhileItIsReadTest =
    init
      .then(add(1, 0))
      .then(pin)
      .then(remove(a))
      .then(split(1, Set(0)))
      .then(add(3, 0))
      .fail()

  /// A vertex is found through two splits, and through the split of the graph
  /// that it moved to.
  run foundThroughSplitsTest =
    init
      .then(add(1, 0))
      .then(add(1, 1))
      .then(add(1, 2))
      .then(link(a, c, 0, 0))
      .then(split(1, Set(0)))
      .then(moveAnywhere(c, 2))
      .then(split(4, Set(0)))
      .expect(safety and place(b) == { graph: 6, number: 1 })
      .then(moveAnywhere(b, 2))
      .then(moveAnywhere(b, 5))
      .expect(safety and place(b).graph == 5)

  /// The split of the graph that a vertex moved to takes it along.
  run movedThenSplitTest =
    init
      .then(add(1, 0))
      .then(add(1, 1))
      .then(link(a, b, 0, 0))
      .then(moveAnywhere(a, 2))
      .then(split(2, Set(0)))
      .expect(safety and place(a) == { graph: 3, number: 0 })
}

/// Small enough for the model checker: one graph, which splits once.
module tiny {
  import halves(Room = 2, First = 1, Most = 3, Added = 3).*
}
