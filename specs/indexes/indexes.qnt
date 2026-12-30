// -*- mode: Bluespec; -*-

/// How an index of a graph comes to be, is kept and goes, while queries read
/// and change the graph by catalogs that may be old.
///
/// The entries of an index lie in the order of their values, wherever that
/// is, and not beside the vertices they tell of. Every node keeps the
/// catalog it read last, so a writer may not know of an index yet, and a
/// reader may not know that one is gone. No clock bounds how old a catalog
/// is, unlike in F1. Instead each partition that anyone changed keeps a mark
/// beside its vertices, the version of the newest catalog that was by:
///
/// - a transaction that changes a vertex reads the mark of its partition,
///   which is on the same shard, and is refused if that is newer than the
///   catalog it goes by; if it is older it raises it;
/// - the first change to a partition finds no mark there, and is made only by
///   the newest catalog, whose version lies under a key of its own;
/// - a query that reads the index reads one mark as of the same moment, and
///   trusts the index only if that is no newer than its own catalog, and no
///   older than what first said it is ready.
///
/// So whoever builds or drops an index marks the partitions that it finds
/// changed once the catalog says so, and no others: there may be two million
/// of these. One more mark is there from the beginning and beside nothing,
/// for queries to read.
///
/// An index of edges is kept in the same way, by the partition of the vertex
/// that each of them leaves, where its properties are: `a vertex` stands for
/// such an edge as well. One that is added or taken away is one that has
/// nothing before or after.
///
/// So is an index of the edges of each vertex by themselves, whose entries do
/// lie beside the vertex. The mark that a query reads for it is that of the
/// partition whose entries it reads, which is one as good as any.
///
/// A transaction that makes an index among other things does so in one step,
/// `once`: all entries are there as it commits, and every partition that was
/// changed is marked. Where what the index is of has no name yet there is
/// nothing to enter, nobody to be told, and the mark that queries read is
/// enough.
///
/// The spec is about one index, over the values of vertices; the catalog
/// changes for others too, which makes it newer and is no reason to trust
/// this one less. The code is `crates/access/gql/src/catalog/index.rs`
/// (`Readable::is_whole_by`, `Indexes::upkeep`, `Index::is_known_by`);
/// `Indexed::writes` of `crates/access/client` is `write`, and `Indexing` of
/// `crates/access/query` whoever builds. A transaction is one step here:
/// that it is as good as one is what `specs/txn` and `specs/snapshot` check.
module indexes {
  /// Those who read catalogs and go by them: nodes, and whoever builds.
  const Clients: Set[str]
  /// The vertices, each in its partition.
  const PartitionOf: str -> int
  /// What a vertex may have; it may have nothing as well, which is 0.
  const Values: Set[int]
  /// Whether no two vertices may have the same value.
  const Unique: bool
  /// How often the catalog changes.
  const Most: int

  pure val Vertices = PartitionOf.keys()
  pure val Partitions = Vertices.map(v => PartitionOf.get(v))
  /// Where the mark is that queries read, beside no vertex.
  pure val Read = -1

  /// What a version of the catalog says of the index. It never comes back
  /// once it is gone: another has another number.
  pure val Absent = 0
  /// What it is to be of has no name, so that nobody gives a vertex a value.
  pure val Nameless = -1
  /// Writers keep it, and what was there before is being added.
  pure val Building = 1
  /// Readers use it too.
  pure val Ready = 2
  /// Writers keep it still, for the readers that do not know better.
  pure val Leaving = 3
  /// Nobody does, and its entries go.
  pure val Gone = 4

  pure def isKept(phase: int): bool = Building <= phase and phase <= Leaving

  /// What each version of the catalog says, the last being the catalog.
  var catalogs: List[int]
  /// The version each client knows.
  var known: str -> int
  /// The mark of each partition, and the one that queries read.
  var marks: int -> int
  /// Where there is a mark: beside the partitions that anyone changed, and
  /// the one that queries read.
  var open: Set[int]
  /// Those of them that were found to be marked, and by what version of the
  /// catalog there were no others.
  var found: { places: Set[int], at: int }
  /// What each vertex has.
  var has: str -> int
  /// The entries, each a value and a vertex.
  var entries: Set[(int, str)]
  /// The partitions whose vertices were listed for the building, each after
  /// it was marked.
  var listed: Set[int]
  /// The vertices listed whose entries are not added yet.
  var ahead: Set[str]

  /// The version of the catalog, and what it says.
  val catalog = catalogs.length() - 1
  val phase = catalogs[catalog]

  /// The first version that says what `version` does: they never go back.
  def since(version: int): int =
    catalogs.indices().filter(n => catalogs[n] < catalogs[version]).size()

  /// No index yet, and each vertex has what `first` says.
  action start(first: str -> int): bool = begin(Absent, first)

  /// The catalog says `said`, and each vertex has what `first` does.
  action begin(said: int, first: str -> int): bool = all {
    catalogs' = [said],
    known' = Clients.mapBy(_ => 0),
    marks' = Partitions.union(Set(Read)).mapBy(_ => 0),
    open' = Vertices.filter(v => first.get(v) != 0).map(v => PartitionOf.get(v)).union(Set(Read)),
    found' = { places: Set(), at: 0 },
    has' = first,
    entries' = Set(),
    listed' = Set(),
    ahead' = Set(),
  }

  action init = any {
    begin(Nameless, Vertices.mapBy(_ => 0)),
    nondet first = Vertices.setOfMaps(Values.union(Set(0))).oneOf()
    start(first),
  }

  /// `c` reads the catalog.
  action learn(c: str): bool = all {
    known' = known.set(c, catalog),
    catalogs' = catalogs,
    marks' = marks,
    open' = open,
    found' = found,
    has' = has,
    entries' = entries,
    listed' = listed,
    ahead' = ahead,
  }

  /// Whether another vertex than `v` has the value `x`, as the index says.
  def isTaken(v: str, x: int): bool =
    Unique and entries.exists(((y, w)) => y == x and w != v)

  /// `c` commits a transaction that gives `v` the value `x`.
  action write(c: str, v: str, x: int): bool = {
    val p = PartitionOf.get(v)
    val by = known.get(c)
    all {
      marks.get(p) <= by,
      open.contains(p) or by == catalog,
      catalogs[by] == Nameless implies x == 0,
      isKept(catalogs[by]) implies not(isTaken(v, x)),
      marks' = marks.set(p, by),
      open' = open.union(Set(p)),
      found' = found,
      has' = has.set(v, x),
      entries' = if (isKept(catalogs[by]))
        entries.exclude(Set((has.get(v), v))).union(if (x == 0) Set() else Set((x, v)))
        else entries,
      catalogs' = catalogs,
      known' = known,
      listed' = listed,
      ahead' = ahead,
    }
  }

  /// Whoever builds or drops the index finds where there are marks.
  action find: bool = all {
    found' = { places: open, at: catalog },
    catalogs' = catalogs,
    known' = known,
    marks' = marks,
    open' = open,
    has' = has,
    entries' = entries,
    listed' = listed,
    ahead' = ahead,
  }

  /// `c` marks what was found with the version it knows.
  action mark(c: str, p: int): bool = all {
    found.places.contains(p),
    marks.get(p) < known.get(c),
    marks' = marks.set(p, known.get(c)),
    open' = open,
    found' = found,
    catalogs' = catalogs,
    known' = known,
    has' = has,
    entries' = entries,
    listed' = listed,
    ahead' = ahead,
  }

  /// `c`, which builds the index, lists the vertices of a partition.
  action list(c: str, p: int): bool = all {
    known.get(c) == catalog,
    phase == Building,
    marks.get(p) >= since(catalog),
    not(listed.contains(p)),
    listed' = listed.union(Set(p)),
    ahead' = ahead.union(Vertices.filter(v => PartitionOf.get(v) == p and has.get(v) != 0)),
    catalogs' = catalogs,
    known' = known,
    marks' = marks,
    open' = open,
    found' = found,
    has' = has,
    entries' = entries,
  }

  /// `c`, which builds the index or did, adds the entry of a vertex as it
  /// is now.
  action fill(c: str, v: str): bool = all {
    catalogs[known.get(c)] == Building,
    marks.get(PartitionOf.get(v)) <= known.get(c),
    ahead.contains(v),
    not(isTaken(v, has.get(v))),
    entries' = if (has.get(v) == 0) entries else entries.union(Set((has.get(v), v))),
    ahead' = ahead.exclude(Set(v)),
    catalogs' = catalogs,
    known' = known,
    marks' = marks,
    open' = open,
    found' = found,
    has' = has,
    listed' = listed,
  }

  /// Whether whoever changed a vertex last knew what the catalog says, as far
  /// as whoever marks can tell: others were changed since only by those who
  /// knew it.
  val areMarked = found.at >= since(catalog) and
    found.places.forall(p => marks.get(p) >= since(catalog))

  /// `c` makes the next catalog from the one it knows, if that is the last.
  action advance(c: str, said: int): bool = all {
    known.get(c) == catalog,
    or {
      phase == Nameless and said == Absent,
      phase == Absent and said == Building,
      and {
        phase == Building,
        said == Ready,
        found.at >= since(catalog),
        found.places.subseteq(listed.union(Set(Read))),
        ahead == Set(),
      },
      // Dropped, or given up while it was built.
      Set(Building, Ready).contains(phase) and said == Leaving,
      and {
        phase == Leaving,
        said == Gone,
        areMarked,
      },
    },
    changed(c, said),
  }

  /// `c` commits a transaction that makes the index of all that there is, and
  /// marks all that was changed, or what queries read alone where nobody could
  /// give a value.
  action once(c: str): bool = {
    val coming = catalog + 1
    all {
      catalog < Most,
      phase <= Absent,
      Unique implies Vertices.forall(v => Vertices.forall(w =>
        (v != w and has.get(v) != 0) implies has.get(v) != has.get(w))),
      catalogs' = catalogs.append(Ready),
      known' = known.set(c, coming),
      marks' = if (phase == Nameless) marks.set(Read, coming)
        else marks.keys().mapBy(p => if (open.contains(p)) coming else marks.get(p)),
      open' = open,
      found' = found,
      entries' = Vertices.filter(v => has.get(v) != 0).map(v => (has.get(v), v)),
      has' = has,
      listed' = listed,
      ahead' = ahead,
    }
  }

  /// `c` changes the catalog for another index.
  action other(c: str): bool = all {
    known.get(c) == catalog,
    changed(c, phase),
  }

  /// `c` adds a version of the catalog that says `said`.
  action changed(c: str, said: int): bool = all {
    catalog < Most,
    catalogs' = catalogs.append(said),
    known' = known.set(c, catalog + 1),
    marks' = marks,
    open' = open,
    found' = found,
    has' = has,
    entries' = entries,
    listed' = listed,
    ahead' = ahead,
  }

  /// The entries of an index that is gone go.
  action clear: bool = all {
    phase == Gone,
    areMarked,
    entries' = Set(),
    catalogs' = catalogs,
    known' = known,
    marks' = marks,
    open' = open,
    found' = found,
    has' = has,
    listed' = listed,
    ahead' = ahead,
  }

  action step = any {
    clear,
    find,
    nondet c = Clients.oneOf()
    nondet p = Partitions.union(Set(Read)).oneOf()
    nondet v = Vertices.oneOf()
    nondet x = Values.union(Set(0)).oneOf()
    nondet said = Absent.to(Gone).oneOf()
    any {
      learn(c),
      write(c, v, x),
      mark(c, p),
      list(c, p),
      fill(c, v),
      advance(c, said),
      once(c),
      other(c),
    },
  }

  /// Whether `c` answers from the index, having read the mark `p`.
  def trusts(c: str, p: int): bool = and {
    catalogs[known.get(c)] == Ready,
    since(known.get(c)) <= marks.get(p),
    marks.get(p) <= known.get(c),
  }

  //= docs/queries.md#indexes
  //# Others read and write the graph meanwhile.
  /// What a query finds in an index it trusts is what a look at every
  /// vertex finds.
  val asIfEveryVertexWereRead =
    Clients.forall(c => marks.keys().forall(p => trusts(c, p) implies
      entries == Vertices.filter(v => has.get(v) != 0).map(v => (has.get(v), v))))

  /// An entry is true as long as the index is kept: none is left behind by
  /// a writer that did not know of it.
  val noneIsLeftBehind = phase <= Leaving implies
    entries.forall(((x, v)) => has.get(v) == x)

  //= docs/queries.md#indexes
  //# With a uniqueness constraint, a statement that makes a second node with
  //# the same value fails.
  /// No two vertices have one value once the index says so.
  val oneEach = (Unique and phase == Ready) implies
    Vertices.forall(v => Vertices.forall(w =>
      (v != w and has.get(v) != 0) implies has.get(v) != has.get(w)))

  /// Marks and what clients know are of catalogs that were.
  val noneIsAhead = and {
    marks.keys().forall(p => marks.get(p) <= catalog),
    // There is a mark wherever something is.
    Vertices.forall(v => has.get(v) != 0 implies open.contains(PartitionOf.get(v))),
    Clients.forall(c => known.get(c) <= catalog),
  }

  val safety = and { asIfEveryVertexWereRead, noneIsLeftBehind, oneEach, noneIsAhead }

  // ------------------------------------------------------------------
  // Witnesses: states worth reaching, as invariants that do not hold. A
  // scenario reaches the second, which random runs seldom come to.
  // ------------------------------------------------------------------

  /// An index that tells of something is read.
  val isRead = not(entries != Set()
    and Clients.exists(c => marks.keys().exists(p => trusts(c, p))))
  /// An index is gone and a client still means to read it.
  val isMissed = not(phase == Gone and Clients.exists(c => catalogs[known.get(c)] == Ready))
}

module many {
  import indexes(Clients = Set("A", "B"), PartitionOf = Map("u" -> 0, "v" -> 0, "w" -> 1),
    Values = Set(1, 2), Unique = false, Most = 7).*

  /// "A" builds the index over the one partition that has something.
  run built = start(Map("u" -> 1, "v" -> 0, "w" -> 0))
    .then(advance("A", Building))
    .then(find)
    .then(mark("A", 0)).then(list("A", 0)).then(fill("A", "u"))
    .then(advance("A", Ready))

  /// A built index is read once the mark says so.
  run anIndexIsBuiltTest = built
    .expect(not(trusts("A", Read)))
    .then(mark("A", Read))
    .expect(safety and trusts("A", Read) and not(trusts("A", 0)) and entries == Set((1, "u")))

  /// A writer that does not know of the index is refused where it is kept.
  run anOldWriterIsRefusedTest = built
    .then(write("B", "v", 2))
    .fail()
  /// So is it where nobody changed anything, and nothing is marked.
  run anOldWriterIsNotTheFirstTest = built
    .then(write("B", "w", 2))
    .fail()
  run aNewWriterIsTheFirstTest = built
    .then(learn("B"))
    .then(write("B", "w", 2))
    .expect(safety and marks.get(1) == 2 and entries == Set((1, "u"), (2, "w")))

  /// Where it is not kept yet such a writer writes, and is found.
  run whatWasWrittenBeforeTheMarkIsListedTest =
    start(Map("u" -> 1, "v" -> 0, "w" -> 0))
      .then(advance("A", Building))
      .then(find)
      .then(write("B", "v", 2))
      .then(mark("A", 0))
      .then(list("A", 0))
      .then(fill("A", "v"))
      .expect(safety and entries == Set((2, "v")))

  /// A writer that knows more than the partition marks it, and one that
  /// knows less is refused after it: its entry would be left behind.
  run aWriterMarksTest =
    start(Map("u" -> 0, "v" -> 0, "w" -> 0))
      .then(advance("A", Building))
      .then(write("A", "v", 2))
      .expect(marks.get(0) == 1 and entries == Set((2, "v")))
      .then(write("B", "v", 1))
      .fail()

  /// An index is not ready with vertices still to add, or not listed.
  run anIndexIsReadyOnlyWholeTest =
    start(Map("u" -> 1, "v" -> 0, "w" -> 0))
      .then(advance("A", Building))
      .then(find)
      .then(mark("A", 0)).then(list("A", 0))
      .then(advance("A", Ready))
      .fail()
  run anIndexIsReadyOnlyListedTest =
    start(Map("u" -> 0, "v" -> 0, "w" -> 1))
      .then(advance("A", Building))
      .then(find)
      .then(advance("A", Ready))
      .fail()
  /// What was found before the catalog said that the index is built may lack a
  /// partition that somebody changed without knowing of it.
  run anIndexIsReadyOnlyFoundLaterTest =
    start(Map("u" -> 0, "v" -> 0, "w" -> 0))
      .then(find)
      .then(write("B", "w", 1))
      .then(advance("A", Building))
      .then(advance("A", Ready))
      .fail()

  /// The vertices of a partition are listed only once it is marked.
  run aPartitionIsMarkedFirstTest =
    start(Map("u" -> 1, "v" -> 0, "w" -> 0))
      .then(advance("A", Building))
      .then(find)
      .then(list("A", 0))
      .fail()

  /// Writers keep an index until no reader trusts it.
  run anIndexIsKeptUntilNobodyReadsItTest = built
    .then(mark("A", Read))
    .then(learn("B"))
    .then(advance("A", Leaving))
    .expect(trusts("B", Read))
    .then(find)
    .then(mark("A", 0))
    .then(advance("A", Gone))
    .fail()

  /// What the catalog says of another index leaves this one trusted where
  /// that was not heard of, and the other way round not.
  run anotherIndexIsNoMatterTest = built
    .then(mark("A", Read))
    .then(learn("B"))
    .then(other("A"))
    .expect(trusts("A", Read) and trusts("B", Read))
    .then(mark("A", Read))
    .expect(safety and trusts("A", Read) and not(trusts("B", Read)))

  /// Its entries go once nobody adds one, and none is left.
  run anIndexGoesTest = built
    .then(mark("A", 0)).then(mark("A", Read))
    .then(learn("B"))
    .then(advance("A", Leaving))
    .then(find)
    .then(mark("A", 0)).then(mark("A", Read))
    .expect(not(trusts("B", 0)) and not(trusts("B", Read)))
    .then(advance("A", Gone))
    .expect(not(isMissed))
    .then(find)
    .then(mark("A", 0)).then(mark("A", Read))
    .then(clear)
    .expect(safety and entries == Set())
  run entriesGoOnlyOnceNobodyAddsOneTest = built
    .then(advance("A", Leaving))
    .then(find)
    .then(mark("A", 0)).then(mark("A", Read))
    .then(advance("A", Gone))
    .then(find)
    .then(mark("A", Read))
    .then(clear)
    .fail()
  /// Somebody may have changed a partition for the first time meanwhile, who
  /// still kept the index.
  run entriesGoOnlyOnceFoundTest = built
    .then(advance("A", Leaving))
    .then(find)
    .then(mark("A", 0)).then(mark("A", Read))
    .then(write("A", "w", 2))
    .then(advance("A", Gone))
    .then(mark("A", 0)).then(mark("A", Read))
    .then(clear)
    .fail()

  /// A transaction makes it, and it is read from then on.
  run anIndexIsMadeAtOnceTest = start(Map("u" -> 1, "v" -> 0, "w" -> 2))
    .then(once("A"))
    .expect(safety and trusts("A", Read) and trusts("A", 1))
    .expect(entries == Set((1, "u"), (2, "w")))
    .then(write("B", "v", 2))
    .fail()
  /// What nobody changed is not marked, and no old writer is the first there.
  run whatNobodyChangedIsNotMarkedTest = start(Map("u" -> 1, "v" -> 0, "w" -> 0))
    .then(once("A"))
    .expect(marks.get(1) == 0 and not(open.contains(1)))
    .then(write("B", "w", 2))
    .fail()
  /// The mark that queries read tells of an index of what had no name.
  run anIndexOfWhatHadNoNameTest = begin(Nameless, Map("u" -> 0, "v" -> 0, "w" -> 0))
    .then(once("A"))
    .expect(trusts("A", Read) and not(trusts("A", 0)))
    .then(write("A", "u", 2))
    .expect(safety and trusts("A", 0))
    .then(write("B", "w", 0))
    .fail()
  run whatHasNoNameIsNotGivenTest = begin(Nameless, Map("u" -> 0, "v" -> 0, "w" -> 0))
    .then(write("B", "u", 0))
    .then(once("A"))
    .expect(open.contains(0) and marks.get(0) == 0)
    .then(write("B", "u", 2))
    .fail()
}

/// As little as an index comes and goes over, for a run to get to its end.
module few {
  import indexes(Clients = Set("A", "B"), PartitionOf = Map("u" -> 0), Values = Set(1),
    Unique = false, Most = 4).*
}

module one {
  import indexes(Clients = Set("A", "B"), PartitionOf = Map("u" -> 0, "v" -> 0, "w" -> 1),
    Values = Set(1, 2), Unique = true, Most = 7).*

  run twoAlikeAreFoundAtOnceTest = start(Map("u" -> 1, "v" -> 0, "w" -> 1))
    .then(once("A"))
    .fail()

  /// Two that have one value from before keep the index from being ready.
  run twoAlikeAreFoundTest =
    start(Map("u" -> 1, "v" -> 0, "w" -> 1))
      .then(advance("A", Building))
      .then(find)
      .then(mark("A", 0)).then(list("A", 0)).then(fill("A", "u"))
      .then(mark("A", 1)).then(list("A", 1))
      .then(fill("A", "w"))
      .fail()

  /// A value that another has is refused, and is free once it is given up.
  run aValueIsTakenTest =
    start(Map("u" -> 0, "v" -> 0, "w" -> 0))
      .then(advance("A", Building))
      .then(write("A", "u", 1))
      .then(write("A", "u", 2))
      .then(write("A", "v", 1))
      .expect(safety)
      .then(write("A", "w", 2))
      .fail()
}
