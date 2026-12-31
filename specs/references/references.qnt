// -*- mode: Bluespec; -*-

/// How the rows of one table come to name only rows of another that are there,
/// while everyone changes both by catalogs that may be old.
///
/// A reference is declared first, and each partition that anyone changed is
/// marked with a catalog that says so, as for a table (`specs/tables`): the
/// first to change another goes by the newest. From there on whoever writes a
/// row that names another reads that this is there, and whoever takes a row
/// away looks for those that name it: they are in its way, go with it, or name
/// nothing from then on. Both are one transaction with what they read, so that
/// of two such that meet one comes first, and the other fails (`specs/txn`).
///
/// The mark that counts is that of the partition where something is written:
/// of who names, and of what is named. So one look at the rows that were there
/// before is enough once *all* of those are marked, not only those that it
/// looks at: a row that was named may otherwise go after the look, by someone
/// who has not heard of the reference.
///
/// A reference may also bind only what is written from then on (`NOT VALID`): it is
/// declared, and nobody looks. When all rows are to keep to it after all, that is
/// declared as if it were new, with marks and a look of its own. If a row does not,
/// it is as before.
///
/// Rows that name some are found by an index. Where none is ready by the
/// catalog that a transaction goes by, it looks at all of them; that nothing is
/// missed by an index that is ready is what `specs/indexes` checks.
///
/// The code is `crates/access/query/src/tabling.rs` (`Tabling::refer` and
/// `Tabling::prove`, who build) and `crates/access/gql/src/run/change/refer.rs`: `follow`, which is
/// `name` and `remove`, and `hold`, which is `look`.
module references {
  /// Those who read catalogs and go by them: nodes, and whoever builds.
  const Clients: Set[str]
  /// The rows that name others, each in its partition.
  const Naming: str -> int
  /// The rows that are named, each in its partition.
  const Named: str -> int
  /// How often the catalog changes.
  const Most: int

  pure val Children = Naming.keys()
  pure val Parents = Named.keys()
  pure val Partitions =
    Children.map(v => Naming.get(v)).union(Parents.map(v => Named.get(v)))

  /// What a row names that names nothing, or is not there.
  pure val Nothing = ""

  /// What a version of the catalog says of the reference: that there is none.
  pure val Absent = 0
  /// Writers keep to it, and what was there before is looked at.
  pure val Declared = 1
  /// Each row that names something names what is there.
  pure val Settled = 2
  /// Writers keep to it, and nobody looks at what was there before.
  pure val Unproven = 3

  /// What becomes of the rows that name one that goes.
  /// They are in its way.
  pure val Refuse = 0
  /// They go with it, or name nothing any more: neither names it.
  pure val LetGo = 1

  /// What each version of the catalog says, the last being the catalog.
  var catalogs: List[int]
  /// The version each client knows.
  var known: str -> int
  /// The mark of each partition.
  var marks: int -> int
  /// The partitions that anyone changed, which alone have a mark.
  var open: Set[int]
  /// What each row names.
  var names: str -> str
  /// The rows to be named that are there.
  var there: Set[str]
  /// What each client is at.
  var tasks: str -> Task

  /// The version that began it, 0 for nothing; the partitions that were found
  /// changed since, if they were looked for, and those that were looked at.
  type Task = { begun: int, found: Found, seen: Set[int] }
  type Found = Unsought | Places(Set[int])

  pure def at(version: int): Task = { begun: version, found: Unsought, seen: Set() }
  pure val Idle = at(0)

  /// Whether what was found is all `within` some.
  pure def isAll(found: Found, within: Set[int]): bool = match found {
    | Unsought => false
    | Places(places) => places.subseteq(within)
  }

  /// The version of the catalog, and what it says.
  val catalog = catalogs.length() - 1
  val phase = catalogs[catalog]

  /// Whether `c` is at what the catalog says now, and not at one before.
  def isAt(c: str): bool = {
    val begun = tasks.get(c).begun
    begun > 0 and catalogs.indices().forall(n => n >= begun implies catalogs[n] == phase)
  }

  /// No reference yet, whatever the rows name.
  action start(first: str -> str, are: Set[str]): bool = all {
    catalogs' = [Absent],
    known' = Clients.mapBy(_ => 0),
    marks' = Partitions.mapBy(_ => 0),
    open' = Children.filter(v => first.get(v) != Nothing).map(v => Naming.get(v))
      .union(are.map(v => Named.get(v))),
    names' = first,
    there' = are,
    tasks' = Clients.mapBy(_ => Idle),
  }

  action init = {
    nondet first = Children.setOfMaps(Parents.union(Set(Nothing))).oneOf()
    nondet are = Parents.powerset().oneOf()
    start(first, are)
  }

  /// `c` reads the catalog.
  action learn(c: str): bool = all {
    known' = known.set(c, catalog),
    catalogs' = catalogs,
    marks' = marks,
    open' = open,
    names' = names,
    there' = there,
    tasks' = tasks,
  }

  /// `c` commits a transaction that has `child` name `parent`, or nothing.
  action name(c: str, child: str, parent: str): bool = {
    val p = Naming.get(child)
    val by = known.get(c)
    all {
      marks.get(p) <= by,
      open.contains(p) or by == catalog,
      catalogs[by] == Absent or parent == Nothing or there.contains(parent),
      marks' = marks.set(p, by),
      open' = open.union(Set(p)),
      names' = names.set(child, parent),
      there' = there,
      catalogs' = catalogs,
      known' = known,
      tasks' = tasks,
    }
  }

  /// `c` commits one that adds `parent`.
  action add(c: str, parent: str): bool = {
    val p = Named.get(parent)
    all {
      marks.get(p) <= known.get(c),
      open.contains(p) or known.get(c) == catalog,
      marks' = marks.set(p, known.get(c)),
      open' = open.union(Set(p)),
      there' = there.union(Set(parent)),
      names' = names,
      catalogs' = catalogs,
      known' = known,
      tasks' = tasks,
    }
  }

  /// `c` commits one that takes `parent` away, and does what `action` says with
  /// the rows that name it.
  action remove(c: str, parent: str, what: int): bool = {
    val by = known.get(c)
    val who = Children.filter(v => catalogs[by] != Absent and names.get(v) == parent)
    val written = Set(Named.get(parent)).union(who.map(v => Naming.get(v)))
    all {
      what == LetGo or who == Set(),
      written.forall(p => marks.get(p) <= by),
      written.subseteq(open) or by == catalog,
      marks' = Partitions.mapBy(p => if (written.contains(p)) by else marks.get(p)),
      open' = open.union(written),
      names' = Children.mapBy(v => if (who.contains(v)) Nothing else names.get(v)),
      there' = there.exclude(Set(parent)),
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
    names' = names,
    there' = there,
  }

  /// `c` marks a partition with the version it knows.
  action mark(c: str, p: int): bool = all {
    open.contains(p),
    marks.get(p) < known.get(c),
    marks' = marks.set(p, known.get(c)),
    open' = open,
    catalogs' = catalogs,
    known' = known,
    names' = names,
    there' = there,
    tasks' = tasks,
  }

  /// `c` looks at the rows in a partition that name others for what it is at,
  /// and finds all of these.
  action look(c: str, p: int): bool = {
    val task = tasks.get(c)
    val here = Children.filter(v => Naming.get(v) == p and names.get(v) != Nothing)
    all {
      task.begun > 0,
      isAll(task.found, Partitions.filter(q => marks.get(q) >= task.begun)),
      here.forall(v => there.contains(names.get(v))),
      tasks' = tasks.set(c, task.with("seen", task.seen.union(Set(p)))),
      catalogs' = catalogs,
      known' = known,
      marks' = marks,
      open' = open,
      names' = names,
      there' = there,
    }
  }

  /// `c` makes the next catalog from the one it knows, if that is the last.
  action advance(c: str, said: int): bool = all {
    known.get(c) == catalog,
    catalog < Most,
    or {
      phase == Absent and Set(Declared, Unproven).contains(said),
      phase == Unproven and said == Declared,
      // Some row names what is not there, and it is as before.
      phase == Declared and said == Unproven,
      and {
        phase == Declared,
        said == Settled,
        isAt(c),
        isAll(tasks.get(c).found, tasks.get(c).seen),
      },
      // Some row names what is not there, or nobody wants it any more.
      phase != Absent and said == Absent,
    },
    catalogs' = catalogs.append(said),
    known' = known.set(c, catalog + 1),
    tasks' = tasks.set(c, if (said == Declared) at(catalog + 1) else Idle),
    marks' = marks,
    open' = open,
    names' = names,
    there' = there,
  }

  action step = {
    nondet c = Clients.oneOf()
    nondet p = Partitions.oneOf()
    nondet child = Children.oneOf()
    nondet parent = Parents.oneOf()
    nondet none = Set(parent, Nothing).oneOf()
    nondet what = Set(Refuse, LetGo).oneOf()
    nondet said = Absent.to(Unproven).oneOf()
    any {
      learn(c),
      name(c, child, none),
      add(c, parent),
      remove(c, parent, what),
      find(c),
      mark(c, p),
      look(c, p),
      advance(c, said),
    }
  }

  //= docs/tables.md#keys-and-references
  //# allow only values that the other table has
  /// Each row names what is there, or nothing, once the reference is settled.
  val eachIsThere = phase == Settled implies
    Children.forall(v => names.get(v) == Nothing or there.contains(names.get(v)))

  /// So does each that was looked at for a reference that is to be.
  val eachSeenIsThere = Clients.forall(c => (phase == Declared and isAt(c)) implies
    Children.forall(v => tasks.get(c).seen.contains(Naming.get(v)) implies
      (names.get(v) == Nothing or there.contains(names.get(v)))))

  /// Marks and what clients know are of catalogs that were.
  val noneIsAhead = and {
    Partitions.forall(p => marks.get(p) <= catalog),
    // There is a mark wherever something is.
    Children.forall(v => names.get(v) != Nothing implies open.contains(Naming.get(v))),
    there.forall(v => open.contains(Named.get(v))),
    Clients.forall(c => known.get(c) <= catalog),
  }

  val safety = and { eachIsThere, eachSeenIsThere, noneIsAhead }

  /// A reference is settled that a row has: a state worth reaching, as an
  /// invariant that does not hold.
  val isSettled = not(phase == Settled and Children.exists(v => names.get(v) != Nothing))
}

module many {
  import references(Clients = Set("A", "B"), Naming = Map("u" -> 0, "v" -> 1),
    Named = Map("x" -> 1, "y" -> 2), Most = 6).*

  pure val Fine = Map("u" -> "x", "v" -> "")
  pure val Both = Set("x", "y")

  /// Something was changed in all partitions.
  run changed(first: str -> str, are: Set[str]): bool = start(first, are)
    .then(name("A", "u", first.get("u"))).then(name("A", "v", first.get("v")))
    .then(add("A", "y"))
  /// "A" has declared the reference and marked all partitions.
  run begun(first: str -> str, are: Set[str]): bool = changed(first, are)
    .then(if (are.contains("y")) learn("A") else remove("A", "y", Refuse))
    .then(advance("A", Declared))
    .then(find("A"))
    .then(mark("A", 0)).then(mark("A", 1)).then(mark("A", 2))
  /// It looked at all.
  run settled(first: str -> str, are: Set[str]): bool = begun(first, are)
    .then(look("A", 0)).then(look("A", 1)).then(look("A", 2))
    .then(advance("A", Settled))

  run aReferenceIsMadeTest = settled(Fine, Both)
    .expect(safety and not(isSettled))
  run aRowThatNamesNothingThereIsFoundTest = begun(Fine, Set("y"))
    .then(look("A", 0))
    .fail()

  run aReferenceIsSettledOnlyWholeTest = begun(Fine, Both)
    .then(look("A", 0)).then(look("A", 1))
    .then(advance("A", Settled))
    .fail()

  run whatIsNotThereIsNotNamedTest = settled(Fine, Set("x"))
    .then(name("A", "v", "y"))
    .fail()
  run whatIsNamedStaysTest = settled(Fine, Both)
    .then(remove("A", "x", Refuse))
    .fail()
  run whatNobodyNamesGoesTest = settled(Fine, Both)
    .then(remove("A", "y", Refuse))
    .expect(safety and not(there.contains("y")))
  run whoNamesItLetsGoTest = settled(Fine, Both)
    .then(remove("A", "x", LetGo))
    .expect(safety and names.get("u") == Nothing)

  /// Whoever has not heard of the reference changes neither side.
  run anOldWriterNamesNothingTest = settled(Fine, Set("x"))
    .then(name("B", "v", "y"))
    .fail()
  run anOldWriterTakesNothingAwayTest = settled(Fine, Both)
    .then(remove("B", "x", Refuse))
    .fail()

  /// What is named is in a partition that nobody marked: the look has to wait.
  run whatIsNamedIsMarkedFirstTest = changed(Map("u" -> "y", "v" -> ""), Both)
    .then(advance("A", Declared))
    .then(find("A"))
    .then(mark("A", 0)).then(mark("A", 1))
    .then(look("A", 0))
    .fail()

  /// Where nobody changed anything there is no mark, and whoever has not heard
  /// of the reference is not the first to.
  run anOldWriterIsNotTheFirstTest = start(Map("u" -> "", "v" -> ""), Set("x"))
    .then(advance("A", Declared))
    .then(find("A")).then(mark("A", 1)).then(look("A", 1))
    .then(advance("A", Settled))
    .expect(safety and marks.get(0) == 0)
    .then(name("B", "u", "y"))
    .fail()
  run aLookWaitsForWhatIsFoundTest = start(Fine, Both)
    .then(advance("A", Declared))
    .then(look("A", 0))
    .fail()

  /// Nobody looks at what names nothing there, but more of it does not come.
  run aReferenceBindsWhatIsWrittenTest = changed(Fine, Set("y"))
    .then(advance("A", Unproven))
    .then(mark("A", 0))
    .expect(safety and names.get("u") == "x")
    .then(name("A", "v", "x"))
    .fail()
  run whatIsLookedAtLaterIsFoundTest = changed(Fine, Set("y"))
    .then(advance("A", Unproven)).then(advance("A", Declared))
    .then(find("A"))
    .then(mark("A", 0)).then(mark("A", 1)).then(mark("A", 2))
    .then(look("A", 0))
    .fail()
  run aReferenceComesToBindAllTest = changed(Fine, Both)
    .then(advance("A", Unproven)).then(advance("A", Declared))
    .then(find("A"))
    .then(mark("A", 0)).then(mark("A", 1)).then(mark("A", 2))
    .then(look("A", 0)).then(look("A", 1)).then(look("A", 2))
    .then(advance("A", Settled))
    .expect(safety and not(isSettled))
  run whatBindsSomeIsNotSettledTest = changed(Fine, Both)
    .then(advance("A", Unproven))
    .then(advance("A", Settled))
    .fail()

  /// What "A" saw is of a reference that was taken back.
  run whatWasSeenOfAnotherIsNothingTest = begun(Fine, Both)
    .then(look("A", 0)).then(look("A", 1)).then(look("A", 2))
    .then(learn("B")).then(advance("B", Absent))
    .then(remove("B", "x", Refuse))
    .then(advance("B", Declared))
    .then(learn("A"))
    .then(advance("A", Settled))
    .fail()
}
