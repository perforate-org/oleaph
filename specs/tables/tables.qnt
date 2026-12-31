// -*- mode: Bluespec; -*-

/// How a label of a graph comes to be a table, holds and goes, while
/// everyone changes the graph by catalogs that may be old.
///
/// A table says what is kept of each vertex that carries its label. It is
/// declared first, and each partition that anyone changed is marked with a
/// catalog that says so, as for an index (`specs/indexes`): a transaction that
/// changes a vertex reads the mark of its partition, and is refused if that is
/// newer than the catalog it goes by, or if there is none and the catalog is
/// not the newest. So from the mark on nobody makes a row that does not
/// keep to the table, and one look at what was there before is enough. The
/// table is settled once all of it was looked at and made to keep to it.
///
/// Dropping one is the same the other way round: nothing gets the label from
/// the mark on, and once each partition has it the table goes, however many
/// rows it has. The next one has another number, so that nobody comes upon them
/// who goes by a catalog without the table. They are taken away one after
/// another, by whoever finds in the catalog that some may be left, and that
/// says no more of the number once none is.
///
/// Unlike an index, a table that is gone may come again, and whoever began
/// the first may still be at it. What they saw is of that one alone, so each
/// remembers with which catalog theirs began.
///
/// Whoever looks for the rows of the next one by the old number finds none of
/// them, and then reads the mark. That also is why a number that nothing goes
/// by any more may be given again, when there is no other: who knows it as that
/// of the first is told so by the mark.
///
/// A table that is emptied goes and comes again in one step, `empty`, by another
/// number: what it had is left like that of one that went.
///
/// The columns that a table keeps with its vertices outlast it: a value lies
/// in the column of its property from the first table that keeps one there, on
/// whatever vertex it is written, and in the vertex's record before. What was
/// written before stays there until it is written again, so whoever knows of
/// the column looks into the record as well. Whoever does not finds nothing of
/// what is in the column, and then reads the mark.
///
/// A column that is added to a table comes about like the table: `Declared`
/// stands for the table with it, `Absent` for the one without. So does a column
/// that is to have something in each row: `Absent` stands for the table where it
/// was not. One that is to be of another type changes at `once`, as its values
/// are of one type to whoever reads them. Edges with a
/// label are as vertices with one, each in the partition of the vertex it
/// leaves; one that carries columns is in that of its other end as well, whose
/// mark is read and raised alike. That a transaction is as good as one step is what `specs/txn` and
/// `specs/snapshot` check, and that no two rows have the same key is what
/// `specs/indexes` does.
///
/// A transaction that declares tables among other things does all of it in one
/// step, `once`: it looks at what is there, makes it keep to the table, and
/// marks every partition that was changed as it commits. A label that has no name yet is one
/// that nobody can give, so that nothing is to be marked for its table: whoever
/// gives it has read a catalog with its name, and that one says of the table.
///
/// The code is `crates/access/query/src/tabling.rs` (`Tabling`, who builds, in
/// a `Site` that is `Live` or, for `once`, `Within` a transaction)
/// and `crates/access/gql/src/catalog/table.rs` (`Tables`) with its
/// `rules::check`, which is `allows`, and `rules::holds`, which is `look`.
/// Where values lie is `Columns` in `crates/access/gql/src/catalog/layout`.
module tables {
  /// Those who read catalogs and go by them: nodes, and whoever builds.
  const Clients: Set[str]
  /// The vertices, each in its partition.
  const PartitionOf: str -> int
  /// How often the catalog changes.
  const Most: int

  pure val Vertices = PartitionOf.keys()
  pure val Partitions = Vertices.map(v => PartitionOf.get(v))

  /// What a version of the catalog says of the label: that it is no table.
  pure val Absent = 0
  /// Writers keep to it, and what was there before is looked at.
  pure val Declared = 1
  /// Each row keeps to it.
  pure val Settled = 2
  /// Nothing gets the label.
  pure val Leaving = 3
  /// It has no name, and is no table.
  pure val Nameless = 4

  /// What a vertex is: one without the label.
  pure val Other = 0
  /// A row that keeps to the table.
  pure val Kept = 1
  /// One that can be made to: a value is of another type, or the default is
  /// missing.
  pure val Loose = 2
  /// One that cannot: there is nothing where there has to be something.
  pure val Broken = 3
  pure val Kinds = Set(Other, Kept, Loose, Broken)

  /// Where a vertex has its value: in its record, or in the column that is
  /// for it.
  pure val Record = "record"
  pure val Column = "column"

  /// Whether a writer that goes by `phase` may make what is `was` be `turned`.
  /// What was there before is no fault of who changes something else of it.
  pure def allows(phase: int, was: int, turned: int): bool = and {
    phase == Nameless implies turned == Other,
    or {
      phase == Absent,
      turned == was,
      turned == Other,
      turned == Kept and (phase != Leaving or was != Other),
    },
  }

  /// What each version of the catalog says, the last being the catalog.
  var catalogs: List[int]
  /// The version each client knows.
  var known: str -> int
  /// The mark of each partition.
  var marks: int -> int
  /// The partitions that anyone changed, which alone have a mark.
  var open: Set[int]
  /// What each vertex is.
  var is: str -> int
  /// The version by which each vertex that has the label got it.
  var gotBy: str -> int
  /// The numbers of tables that went by which each vertex still goes.
  var rests: str -> Set[int]
  /// Those that the catalog says nothing of any more: none goes by them.
  var clear: Set[int]
  /// Where each vertex has a value.
  var lies: str -> Set[str]
  /// What each client is at.
  var tasks: str -> Task

  /// The version that began it, 0 for nothing; the partitions that were found
  /// changed since, if they were looked for; those that were looked at, and the
  /// vertices that were made to keep to the table.
  type Task = { begun: int, found: Found, seen: Set[int], made: Set[str] }
  type Found = Unsought | Places(Set[int])

  pure def at(version: int): Task =
    { begun: version, found: Unsought, seen: Set(), made: Set() }
  pure val Idle = at(0)

  /// Whether what was found is all `within` what was done.
  pure def isAll(found: Found, within: Set[int]): bool = match found {
    | Unsought => false
    | Places(places) => places.subseteq(within)
  }

  /// The version of the catalog, and what it says.
  val catalog = catalogs.length() - 1
  val phase = catalogs[catalog]

  /// Whether the catalog has said the same since `version`.
  def isSince(version: int): bool =
    catalogs.indices().forall(n => n >= version implies catalogs[n] == phase)

  /// The number of the label by `version`: each table that
  /// goes takes its own with it.
  def number(version: int): int =
    catalogs.indices().filter(n => n > 0 and n <= version
      and catalogs[n] == Absent and Set(Settled, Leaving).contains(catalogs[n - 1])).size()

  /// What `v` is to whoever goes by `version`.
  def seenBy(version: int, v: str): int =
    if (number(version) == number(catalog)) is.get(v)
    else if (rests.get(v).contains(number(version))) Kept
    else Other

  /// What each vertex still goes by once the table is gone.
  val left = Vertices.mapBy(v =>
    if (is.get(v) == Other) rests.get(v) else rests.get(v).union(Set(number(catalog))))

  /// Whether there is a column for the value by `version`.
  def hasColumn(version: int): bool =
    catalogs.indices().exists(n => n <= version
      and Set(Declared, Settled, Leaving).contains(catalogs[n]))

  /// Where the value of a vertex lies that had it at `places`, once it was
  /// written by `version`: whoever writes takes it from where they know that
  /// it was.
  def written(version: int, places: Set[str]): Set[str] =
    if (hasColumn(version)) Set(Column)
    else places.union(Set(Record))

  /// Whether `c` is at what the catalog says now, and not at one before.
  def isAt(c: str): bool = {
    val begun = tasks.get(c).begun
    begun > 0 and isSince(begun)
  }

  /// No table yet, and each vertex is what `first` says.
  action start(first: str -> int): bool = begin(Absent, first)

  /// The label is what `said` says, and each vertex what `first` does.
  action begin(said: int, first: str -> int): bool = all {
    catalogs' = [said],
    known' = Clients.mapBy(_ => 0),
    marks' = Partitions.mapBy(_ => 0),
    open' = Vertices.filter(v => first.get(v) != Other).map(v => PartitionOf.get(v)),
    is' = first,
    gotBy' = Vertices.mapBy(_ => 0),
    rests' = Vertices.mapBy(_ => Set()),
    clear' = Set(),
    lies' = Vertices.mapBy(_ => Set(Record)),
    tasks' = Clients.mapBy(_ => Idle),
  }

  action init = any {
    begin(Nameless, Vertices.mapBy(_ => Other)),
    nondet first = Vertices.setOfMaps(Kinds).oneOf()
    start(first),
  }

  /// `c` reads the catalog.
  action learn(c: str): bool = all {
    known' = known.set(c, catalog),
    catalogs' = catalogs,
    marks' = marks,
    open' = open,
    is' = is,
    gotBy' = gotBy,
    rests' = rests,
    clear' = clear,
    lies' = lies,
    tasks' = tasks,
  }

  /// `c` commits a transaction that makes `v` be `turned`.
  action write(c: str, v: str, turned: int): bool = {
    val p = PartitionOf.get(v)
    val by = known.get(c)
    // One of an older table is none of the one that there is.
    val isOfThis = number(by) == number(catalog)
    all {
      marks.get(p) <= by,
      open.contains(p) or by == catalog,
      allows(catalogs[by], seenBy(by, v), turned),
      marks' = marks.set(p, by),
      open' = open.union(Set(p)),
      is' = if (isOfThis) is.set(v, turned) else is,
      gotBy' = if (isOfThis and is.get(v) == Other) gotBy.set(v, by) else gotBy,
      rests' = if (isOfThis or turned == Other) rests
        else rests.set(v, rests.get(v).union(Set(number(by)))),
      clear' = clear,
      lies' = lies.set(v, written(by, lies.get(v))),
      catalogs' = catalogs,
      known' = known,
      tasks' = tasks,
    }
  }

  /// `c` finds the partitions that anyone changed, for what it is at.
  action find(c: str): bool = all {
    tasks.get(c).begun > 0,
    tasks' = tasks.set(c, tasks.get(c).with("found", Places(open))),
    catalogs' = catalogs,
    known' = known,
    marks' = marks,
    open' = open,
    is' = is,
    gotBy' = gotBy,
    rests' = rests,
    clear' = clear,
    lies' = lies,
  }

  /// `c` marks a partition with the version it knows.
  action mark(c: str, p: int): bool = all {
    open.contains(p),
    marks.get(p) < known.get(c),
    marks' = marks.set(p, known.get(c)),
    open' = open,
    catalogs' = catalogs,
    known' = known,
    is' = is,
    gotBy' = gotBy,
    rests' = rests,
    clear' = clear,
    lies' = lies,
    tasks' = tasks,
  }

  /// `c` looks at a partition for what it is at, and finds nothing that is
  /// in the way. No row is, of a table that is to go.
  action look(c: str, p: int): bool = {
    val task = tasks.get(c)
    val here = Vertices.filter(v => PartitionOf.get(v) == p)
    all {
      task.begun > 0,
      marks.get(p) >= task.begun,
      catalogs[task.begun] == Leaving or here.forall(v => is.get(v) != Broken),
      tasks' = tasks.set(c, task.with("seen", task.seen.union(Set(p)))),
      catalogs' = catalogs,
      known' = known,
      marks' = marks,
      open' = open,
      is' = is,
      gotBy' = gotBy,
      rests' = rests,
      clear' = clear,
      lies' = lies,
    }
  }

  /// `c`, which declares the table, makes `v` keep to it.
  action adapt(c: str, v: str): bool = {
    val p = PartitionOf.get(v)
    val task = tasks.get(c)
    all {
      task.seen.contains(p),
      catalogs[task.begun] == Declared,
      marks.get(p) <= known.get(c),
      is.get(v) != Broken,
      marks' = marks.set(p, known.get(c)),
      open' = open,
      is' = is.set(v, if (is.get(v) == Loose) Kept else is.get(v)),
      gotBy' = gotBy,
      rests' = rests,
      clear' = clear,
      lies' = if (is.get(v) == Loose) lies.set(v, written(known.get(c), lies.get(v)))
        else lies,
      tasks' = tasks.set(c, task.with("made", task.made.union(Set(v)))),
      catalogs' = catalogs,
      known' = known,
    }
  }

  /// `c` makes the next catalog from the one it knows, if that is the last.
  action advance(c: str, said: int): bool = {
    val isGoing = phase == Leaving and said == Absent
    all {
      known.get(c) == catalog,
      catalog < Most,
      or {
        phase == Nameless and said == Absent,
        phase == Absent and said == Declared,
        and {
          phase == Declared,
          said == Settled,
          isAt(c),
          isAll(tasks.get(c).found, tasks.get(c).seen),
          Vertices.filter(v => tasks.get(c).seen.contains(PartitionOf.get(v)))
            .subseteq(tasks.get(c).made),
        },
        // Something is not as declared, or the declaring is given up.
        phase == Declared and said == Absent,
        phase == Settled and said == Leaving,
        // Something is in the way, such as an edge to one of its rows.
        phase == Leaving and said == Settled,
        and {
          phase == Leaving,
          said == Absent,
          isAt(c),
          isAll(tasks.get(c).found, tasks.get(c).seen),
        },
      },
      catalogs' = catalogs.append(said),
      known' = known.set(c, catalog + 1),
      tasks' = tasks.set(c, if (Set(Declared, Leaving).contains(said))
        at(catalog + 1) else Idle),
      marks' = marks,
      open' = open,
      is' = if (isGoing) Vertices.mapBy(_ => Other) else is,
      gotBy' = gotBy,
      rests' = if (isGoing) left else rests,
      clear' = clear,
      lies' = lies,
    }
  }

  /// `c` commits a transaction that makes the label a table, or has the table go:
  /// whoever changes something by an older catalog is refused from here on, unless
  /// no older one has the name of the label.
  action once(c: str, said: int): bool = {
    val coming = catalog + 1
    all {
      catalog < Most,
      or {
        and {
          Set(Absent, Nameless).contains(phase),
          said == Settled,
          Vertices.forall(v => is.get(v) != Broken),
        },
        phase == Settled and said == Absent,
      },
      catalogs' = catalogs.append(said),
      known' = known.set(c, coming),
      marks' = if (phase == Nameless) marks
        else Partitions.mapBy(p => if (open.contains(p)) coming else marks.get(p)),
      open' = open,
      is' = is.keys().mapBy(v => if (said == Absent) Other
        else if (is.get(v) == Loose) Kept else is.get(v)),
      gotBy' = gotBy,
      rests' = if (said == Absent) left else rests,
      clear' = clear,
      // Something keeps to it from now on only if it is a table, with a column.
      lies' = lies.keys().mapBy(v => if (is.get(v) == Loose) Set(Column) else lies.get(v)),
      tasks' = tasks.set(c, Idle),
    }
  }

  /// `c` commits a transaction that has the table have no row. It is another one
  /// from then on, of another number, and everyone hears of that at once.
  action empty(c: str): bool = {
    val coming = catalog + 2
    all {
      coming <= Most,
      phase == Settled,
      // The first of the two is there for nobody.
      catalogs' = catalogs.append(Absent).append(Settled),
      known' = known.set(c, coming),
      marks' = Partitions.mapBy(p => if (open.contains(p)) coming else marks.get(p)),
      open' = open,
      is' = Vertices.mapBy(_ => Other),
      gotBy' = gotBy,
      rests' = left,
      clear' = clear,
      lies' = lies,
      tasks' = tasks.set(c, Idle),
    }
  }

  /// `c` takes away what is left of a table that is gone by the catalog it knows.
  action takeAway(c: str, v: str, gone: int): bool = {
    val p = PartitionOf.get(v)
    val by = known.get(c)
    all {
      rests.get(v).contains(gone),
      gone < number(by),
      marks.get(p) <= by,
      marks' = marks.set(p, by),
      rests' = rests.set(v, rests.get(v).exclude(Set(gone))),
      clear' = clear,
      open' = open,
      catalogs' = catalogs,
      known' = known,
      is' = is,
      gotBy' = gotBy,
      lies' = lies,
      tasks' = tasks,
    }
  }

  /// `c` finds nothing that goes by the number of a table that is gone, and has
  /// the catalog say no more of it.
  action finish(c: str, gone: int): bool = all {
    known.get(c) == catalog,
    catalog < Most,
    gone < number(catalog),
    not(clear.contains(gone)),
    Vertices.forall(v => not(rests.get(v).contains(gone))),
    clear' = clear.union(Set(gone)),
    catalogs' = catalogs.append(phase),
    known' = known.set(c, catalog + 1),
    rests' = rests,
    marks' = marks,
    open' = open,
    is' = is,
    gotBy' = gotBy,
    lies' = lies,
    tasks' = tasks,
  }

  /// `c` goes on with what another began.
  action join(c: str): bool = all {
    known.get(c) == catalog,
    Set(Declared, Leaving).contains(phase),
    not(isAt(c)),
    nondet begun = catalogs.indices().filter(n => n > 0 and isSince(n)
      and catalogs[n - 1] != phase).oneOf()
    tasks' = tasks.set(c, at(begun)),
    catalogs' = catalogs,
    known' = known,
    marks' = marks,
    open' = open,
    is' = is,
    gotBy' = gotBy,
    rests' = rests,
    clear' = clear,
    lies' = lies,
  }

  /// `c` changes the catalog for another table.
  action other(c: str): bool = all {
    known.get(c) == catalog,
    catalog < Most,
    catalogs' = catalogs.append(phase),
    known' = known.set(c, catalog + 1),
    marks' = marks,
    open' = open,
    is' = is,
    gotBy' = gotBy,
    rests' = rests,
    clear' = clear,
    lies' = lies,
    tasks' = tasks,
  }

  action step = {
    nondet c = Clients.oneOf()
    nondet p = Partitions.oneOf()
    nondet v = Vertices.oneOf()
    nondet turned = Kinds.oneOf()
    nondet said = Absent.to(Leaving).oneOf()
    nondet gone = 0.to(Most).oneOf()
    any {
      learn(c),
      write(c, v, turned),
      find(c),
      mark(c, p),
      look(c, p),
      adapt(c, v),
      advance(c, said),
      once(c, said),
      empty(c),
      takeAway(c, v, gone),
      finish(c, gone),
      join(c),
      other(c),
    }
  }

  //= docs/tables.md#what-a-table-checks
  //# A value that does not fit, a missing value in a `NOT NULL` column, or an
  //# edge between the wrong tables fails the statement, and nothing changes.
  /// Each row of a settled table keeps to it.
  val eachKeepsToIt = Set(Settled, Leaving).contains(phase) implies
    Vertices.forall(v => Set(Other, Kept).contains(is.get(v)))

  //= docs/tables.md#what-a-table-checks
  //# `DROP TABLE` takes a table away with all of its rows at one moment, however
  //# many there are.
  /// Whatever is a row got the label after the last table of it went, whatever
  /// is left of that.
  val noneIsSeen = Vertices.forall(v =>
    is.get(v) != Other implies number(gotBy.get(v)) == number(catalog))

  //= docs/tables.md#what-a-table-checks
  //# The rows of a large table that was dropped or emptied give their room back
  //# little by little, while others read and write.
  /// Nothing goes by a number that the catalog says no more of.
  val noneIsLeft = Vertices.forall(v => rests.get(v).intersect(clear) == Set())

  /// Whoever looks for rows by another number than they go by, and so finds
  /// none, learns from the mark of the partition that the catalog is old.
  val noneIsMissed = Clients.forall(c => Vertices.forall(v =>
    (is.get(v) != Other and number(gotBy.get(v)) != number(known.get(c)))
      implies marks.get(PartitionOf.get(v)) > known.get(c)))

  /// A value lies in one place: nobody leaves what they do not know of.
  val eachLiesOnce = Vertices.forall(v => lies.get(v).size() == 1)

  /// Whoever knows of no column, and so finds nothing of what is in it, learns
  /// from the mark of the partition that the catalog is old.
  val noneIsOverlooked = Clients.forall(c => Vertices.forall(v =>
    (lies.get(v).contains(Column) and not(hasColumn(known.get(c))))
      implies marks.get(PartitionOf.get(v)) > known.get(c)))

  /// Marks and what clients know are of catalogs that were.
  val noneIsAhead = and {
    Partitions.forall(p => marks.get(p) <= catalog),
    // There is a mark wherever something is.
    Vertices.forall(v => is.get(v) != Other implies open.contains(PartitionOf.get(v))),
    Clients.forall(c => known.get(c) <= catalog),
  }

  val safety = and { eachKeepsToIt, noneIsSeen, noneIsLeft, noneIsMissed, noneIsAhead,
    eachLiesOnce, noneIsOverlooked }

  // ------------------------------------------------------------------
  // Witnesses: states worth reaching, as invariants that do not hold. The
  // scenarios get to them: hardly a random run lets a table go.
  // ------------------------------------------------------------------

  /// A table that has rows is settled.
  val isSettled = not(phase == Settled and Vertices.exists(v => is.get(v) == Kept))
  /// A table is gone.
  val isGone = not(number(catalog) > 0)
}

module many {
  import tables(Clients = Set("A", "B"), PartitionOf = Map("u" -> 0, "v" -> 0, "w" -> 1),
    Most = 8).*

  /// Something was changed in both partitions.
  run changed(first: str -> int): bool = start(first)
    .then(write("A", "u", first.get("u"))).then(write("A", "w", first.get("w")))
  /// "A" has declared the table and marked both partitions.
  run begun(first: str -> int): bool = changed(first)
    .then(advance("A", Declared))
    .then(find("A"))
    .then(mark("A", 0)).then(mark("A", 1))
  /// It looked at all, and made it keep to the table.
  run settled(first: str -> int): bool = begun(first)
    .then(look("A", 0)).then(look("A", 1))
    .then(adapt("A", "u")).then(adapt("A", "v")).then(adapt("A", "w"))
    .then(advance("A", Settled))
  /// It is to go.
  run leaving(first: str -> int): bool = settled(first)
    .then(advance("A", Leaving))
    .then(find("A"))
    .then(mark("A", 0)).then(mark("A", 1))

  pure val None = Map("u" -> 0, "v" -> 0, "w" -> 0)
  pure val Some = Map("u" -> 2, "v" -> 0, "w" -> 1)

  run aTableIsMadeTest = settled(Some)
    .expect(safety and not(isSettled) and is.get("u") == Kept)

  /// Whoever has not heard of the table cannot break it.
  run anOldWriterIsRefusedTest = begun(None)
    .then(write("B", "v", Broken))
    .fail()
  /// One that knows more than the partition marks it, for those who do not.
  run aWriterMarksTest = start(None)
    .then(advance("A", Declared))
    .then(write("A", "v", Kept))
    .expect(marks.get(0) == 1)
    .then(write("B", "v", Broken))
    .fail()
  run aWriterKeepsToTheTableTest = begun(None)
    .then(learn("B"))
    .then(write("B", "v", Broken))
    .fail()
  /// It may change something else of what is no row of its making.
  run whatIsBrokenMayStaySoTest = begun(Map("u" -> 3, "v" -> 0, "w" -> 0))
    .then(learn("B"))
    .then(write("B", "u", Broken))
    .expect(safety)

  /// Where nobody changed anything there is no mark, and only who knows of the
  /// table is the first to.
  run anOldWriterIsNotTheFirstTest = start(Map("u" -> 1, "v" -> 0, "w" -> 0))
    .then(advance("A", Declared))
    .then(find("A")).then(mark("A", 0))
    .then(look("A", 0)).then(adapt("A", "u")).then(adapt("A", "v"))
    .then(advance("A", Settled))
    .expect(safety and marks.get(1) == 0)
    .then(write("B", "w", Broken))
    .fail()
  run aTableIsSettledOnlyWhereAllWasFoundTest = start(None)
    .then(advance("A", Declared))
    .then(advance("A", Settled))
    .fail()

  /// What was written before the mark is found.
  run whatWasWrittenBeforeTheMarkIsFoundTest = changed(None)
    .then(advance("A", Declared))
    .then(write("B", "v", Broken))
    .then(mark("A", 0))
    .then(look("A", 0))
    .fail()
  run aPartitionIsMarkedFirstTest = changed(None)
    .then(advance("A", Declared))
    .then(look("A", 0))
    .fail()
  run aTableIsSettledOnlyWholeTest = begun(Some)
    .then(look("A", 0)).then(look("A", 1))
    .then(adapt("A", "v")).then(adapt("A", "w"))
    .then(advance("A", Settled))
    .fail()

  /// Another goes on where one stopped, and looks for itself.
  run anotherGoesOnTest = begun(Some)
    .then(learn("B")).then(join("B")).then(find("B"))
    .then(look("B", 0)).then(look("B", 1))
    .then(adapt("B", "u")).then(adapt("B", "v")).then(adapt("B", "w"))
    .then(advance("B", Settled))
    .expect(safety)

  /// What "A" saw is of a table that was taken back: it says nothing of
  /// the one that is declared now.
  run whatWasSeenOfAnotherIsNothingTest = begun(None)
    .then(look("A", 0)).then(look("A", 1))
    .then(adapt("A", "u")).then(adapt("A", "v")).then(adapt("A", "w"))
    .then(learn("B")).then(advance("B", Absent))
    .then(write("B", "v", Broken))
    .then(advance("B", Declared))
    .then(learn("A"))
    .then(advance("A", Settled))
    .fail()

  run aTableGoesTest = leaving(None)
    .then(look("A", 0)).then(look("A", 1))
    .then(advance("A", Absent))
    .expect(safety and not(isGone))
    .then(learn("B")).then(write("B", "v", Broken))
    .expect(safety)
  /// "B" has not heard that it went, let alone of the next one.
  run whoLooksForAnotherTableIsToldTest = leaving(None)
    .then(look("A", 0)).then(look("A", 1))
    .then(advance("A", Absent)).then(advance("A", Declared))
    .then(write("A", "v", Kept))
    .expect(safety and number(gotBy.get("v")) != number(known.get("B")))
  run aTableGoesBeforeItsRowsTest = leaving(Some)
    .then(look("A", 0)).then(look("A", 1))
    .then(advance("A", Absent))
    .expect(safety and not(isGone) and Vertices.forall(v => is.get(v) == Other))
    .expect(rests.get("u") == Set(0) and rests.get("v") == Set())
    .then(finish("A", 0))
    .fail()
  /// What is left is taken away, also by another and after the next table came,
  /// whose rows stay.
  run whatIsLeftIsTakenAwayTest = leaving(Some)
    .then(look("A", 0)).then(look("A", 1))
    .then(advance("A", Absent)).then(advance("A", Declared))
    .then(write("A", "u", Kept))
    .then(takeAway("A", "u", 0))
    .then(learn("B")).then(takeAway("B", "w", 0)).then(finish("B", 0))
    .expect(safety and clear == Set(0) and is.get("u") == Kept)
    .then(finish("B", 0))
    .fail()
  /// "B" has not heard that the table went, and leaves nothing behind.
  run nothingIsAddedToWhatIsLeftTest = leaving(None)
    .then(look("A", 0)).then(look("A", 1))
    .then(advance("A", Absent)).then(finish("A", 0))
    .then(write("B", "v", Kept))
    .fail()
  run onlyWhatIsGoneIsTakenAwayTest = settled(Some)
    .then(finish("A", 0))
    .fail()
  run aTableGoesOnlyWhenAllWasLookedAtTest = leaving(None)
    .then(look("A", 0))
    .then(advance("A", Absent))
    .fail()
  run nothingGetsALabelThatGoesTest = leaving(None)
    .then(learn("B"))
    .then(write("B", "v", Kept))
    .fail()
  /// A row that there is may be changed until then, and has to be kept so.
  run aRowOfATableThatGoesIsOneTest = leaving(Some)
    .then(learn("B"))
    .then(write("B", "u", Kept))
    .then(write("B", "u", Broken))
    .fail()
  run whatWasEmptyMayNotBeTest = leaving(None)
    .then(look("A", 0)).then(look("A", 1))
    .then(learn("B")).then(advance("B", Settled))
    .then(write("B", "v", Kept))
    .then(advance("B", Leaving))
    .then(learn("A"))
    .then(advance("A", Absent))
    .fail()

  /// A transaction declares the table, and nobody writes by an older catalog.
  run aTableIsMadeAtOnceTest = start(Some)
    .then(once("A", Settled))
    .expect(safety and not(isSettled) and is.get("u") == Kept)
    .then(write("B", "v", Broken))
    .fail()
  run aTableIsNotMadeAtOnceOfWhatIsBrokenTest = start(Map("u" -> 3, "v" -> 0, "w" -> 0))
    .then(once("A", Settled))
    .fail()
  /// Whoever knows no name of the label gives it to nothing.
  run aLabelWithoutANameIsNobodysTest = begin(Nameless, None)
    .then(write("B", "u", Other))
    .then(once("A", Settled))
    .expect(marks.get(0) == 0)
    .then(write("B", "v", Other))
    .expect(safety)
    .then(write("B", "v", Kept))
    .fail()
  run aTableGoesAtOnceTest = settled(None)
    .then(once("B", Absent))
    .expect(safety and number(catalog) == 1)
    .then(write("A", "v", Kept))
    .fail()
  run aTableGoesAtOnceWithItsRowsTest = settled(Some)
    .then(once("A", Absent))
    .expect(safety and not(isGone) and Vertices.forall(v => is.get(v) == Other))
    .then(write("B", "v", Kept))
    .fail()
  /// What it had is left, by a number that is gone, and nobody adds to that.
  run aTableIsEmptiedTest = settled(Some)
    .then(empty("A"))
    .expect(safety and phase == Settled and Vertices.forall(v => is.get(v) == Other))
    .expect(rests.get("u") == Set(0) and number(catalog) == 1)
    .then(write("A", "v", Kept))
    .then(takeAway("A", "u", 0))
    .expect(safety and is.get("v") == Kept and number(gotBy.get("v")) == 1)
  run whoKnowsATableAsItWasAddsNothingToItTest = settled(Some)
    .then(learn("B"))
    .then(empty("A"))
    .then(write("B", "v", Kept))
    .fail()

  /// Whoever declares it step by step begins anew once another did it at once.
  run whatWasBegunIsNothingAfterwardsTest = begun(None)
    .then(look("A", 0)).then(look("A", 1))
    .then(adapt("A", "u")).then(adapt("A", "v")).then(adapt("A", "w"))
    .then(learn("B")).then(advance("B", Absent)).then(once("B", Settled))
    .then(learn("A")).then(advance("A", Settled))
    .fail()

  /// What was written before stays in the record, and what does not keep to
  /// the table goes into its column.
  run whatIsWrittenGoesIntoItsColumnTest = settled(Some)
    .expect(safety and lies.get("u") == Set(Column) and lies.get("w") == Set(Record))
    .then(write("A", "w", Kept))
    .expect(safety and lies.get("w") == Set(Column))
  /// The column is for its property, on whatever vertex and after the table:
  /// "B", which knows of neither, is told and cannot write beside it.
  run aColumnOutlastsItsTableTest = leaving(None)
    .then(look("A", 0)).then(look("A", 1))
    .then(advance("A", Absent))
    .then(write("A", "v", Other))
    .expect(safety and lies.get("v") == Set(Column) and not(hasColumn(known.get("B"))))
    .then(write("B", "v", Other))
    .fail()
}
