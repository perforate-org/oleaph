// -*- mode: Bluespec; -*-

/// Copying a bucket to places elsewhere, such as buckets of S3 servers, for
/// it to last there whatever becomes of its cluster (`crates/replication/keeper`).
///
/// A keeper reads the bucket's catalog and puts two kinds of files at each
/// place: bundles, which hold the chunks of bodies, and pages, which say what
/// each key held and which bundle has each chunk. A page may say only what
/// changed since another, its parent. Whoever restores has the files alone.
/// So:
///
/// - A page is put only where all it needs is: its bundles, and its parent.
/// - A page is as of the moment before the catalog began to be read: what was
///   written before is in it, or something later at the same key.
///
/// The places need no conditional writes, which S3 servers differ in: every
/// file has a name of its own, so keepers at work side by side, by mistake or
/// as one takes over, each put files that are whole by themselves.
///
/// What nobody needs any more is removed by a pruner, whose key may remove
/// files, as a keeper's need not. It keeps every page that shows the bucket as
/// of a moment of the last `Kept`. The two must not meet: a keeper may count
/// on a bundle that no page there names yet, or put again one that is being
/// removed. With no lock to take, they go by time:
///
/// - A pruner leaves a mark first, and removes files only between `Round` and
///   `Limit` after it.
/// - A keeper puts files only within `Round` of looking at the place, having
///   found no mark there that is younger than `Limit`. It counts on the files
///   that were there as it looked, and on those it put since.
///
/// A place may lose files, or damage them, which comes to the same once whoever
/// looks finds out: what is there is told by reading it. What a keeper puts
/// after it looked relies on nothing that was lost before: neither on a bundle,
/// nor on any page of the chain that a change goes back to. It puts what was
/// lost again, as another place has it.
///
/// Whoever moves files between places has no key to open them, so it does not
/// know what a page needs. It puts all that is at the one place at the other,
/// bundles first and pages from the oldest on. So what a page there lacks is
/// what the first place had lost.
///
/// A place where each request costs a fee takes files some at a time. They are
/// put as it takes them, which it does in order, and a keeper waits for the
/// page to be taken before it says that there is a copy.
///
/// The model has one clock. The code leaves room between `Round` and what a
/// keeper allows itself, for clocks that differ.
module keeping {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  const Keys: Set[str]
  /// The bodies that may be put: each is one chunk.
  const Bodies: Set[int]
  const Places: Set[str]
  const Keepers: Set[str]
  const Pruners: Set[str]
  /// How long a moment stays one to go back to.
  const Kept: int
  const Round: int
  const Limit: int
  /// How long the bucket's log, and the clock, may get: bounds for the
  /// checker.
  const MaxWrites: int
  const MaxClock: int

  /// No body: the key holds nothing.
  pure val None: int = 0

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// What a file is, which never changes.
  type File =
    | Bundle(Set[int])
    | Page(Says)

  type Says = {
    // The page it says what changed since: itself, when it says all.
    parent: int,
    // The parent, and all that one goes back to.
    chain: Set[int],
    // The moment it is as of.
    through: int,
    // How long the log was at that moment: to check it by.
    seen: int,
    // What each key held.
    held: str -> int,
    // The bundle that has each chunk named.
    lies: int -> int,
  }

  /// What a keeper knows of a place: when it looked, and the files there.
  /// Those that were lost by then it does not know: they are to check it by.
  type Look = { at: int, files: Set[int], lost: Set[int] }

  type Keeper = {
    // The moment it began to read the catalog, and the log's length then.
    through: int,
    seen: int,
    // What it read so far.
    read: str -> int,
    looks: str -> Look,
  }

  var now: int
  /// What the bucket held after each write.
  var log: List[str -> int]
  /// Every file there ever was, by its name: they count up.
  var files: int -> File
  /// The files at each place.
  var there: str -> Set[int]
  /// The pages that were ever put at each place.
  var once: str -> Set[int]
  /// The files that each place lost, and has not again.
  var lost: str -> Set[int]
  /// The pages that relied on what was lost before their keeper looked.
  var careless: Set[int]
  var keepers: str -> Keeper
  /// When each pruner marked each place it is at work on.
  var marks: (str, str) -> int

  // ------------------------------------------------------------------
  // What files need, and what goes back
  // ------------------------------------------------------------------

  def last: str -> int = log[log.length() - 1]

  def has(file: int, chunk: int): bool =
    match files.get(file) {
      | Bundle(chunks) => chunks.contains(chunk)
      | Page(_) => false
    }

  def isPage(file: int): bool =
    match files.get(file) {
      | Bundle(_) => false
      | Page(_) => true
    }

  /// What has to be where `file` is.
  def needs(file: int): Set[int] =
    match files.get(file) {
      | Bundle(_) => Set()
      | Page(page) =>
        page.lies.keys().map(chunk => page.lies.get(chunk))
          .union(Set(page.parent)).exclude(Set(file))
    }

  /// All it takes to restore what `file` says: the pages it goes back to too.
  def reach(file: int): Set[int] =
    match files.get(file) {
      | Bundle(_) => Set()
      | Page(page) => needs(file).union(page.chain)
    }

  def through(file: int): int =
    match files.get(file) {
      | Bundle(_) => 0
      | Page(page) => page.through
    }

  /// Whether page `one` is of a later moment than `other`.
  def newer(one: int, other: int): bool = or {
    through(one) > through(other),
    through(one) == through(other) and one > other,
  }

  /// Whether a moment still to go back to is shown by `page`, or by none of
  /// `others`: only the newest up to a moment shows it.
  def goesBack(page: int, others: Set[int]): bool =
    not(others.exists(other => newer(other, page) and through(other) <= now - Kept))

  // ------------------------------------------------------------------
  // The bucket, and time
  // ------------------------------------------------------------------

  action writes(key: str, body: int): bool = all {
    log.length() <= MaxWrites,
    last.get(key) != body,
    log' = log.append(last.set(key, body)),
    now' = now,
    files' = files,
    there' = there,
    once' = once,
    lost' = lost,
    careless' = careless,
    keepers' = keepers,
    marks' = marks,
  }

  action passes: bool = all {
    now < MaxClock,
    now' = now + 1,
    log' = log,
    files' = files,
    there' = there,
    once' = once,
    lost' = lost,
    careless' = careless,
    keepers' = keepers,
    marks' = marks,
  }

  // ------------------------------------------------------------------
  // The keepers
  // ------------------------------------------------------------------

  action becomes(k: str, after: Keeper): bool = all {
    keepers' = keepers.set(k, after),
    now' = now,
    log' = log,
    marks' = marks,
  }

  action putsNothing: bool = all {
    files' = files,
    there' = there,
    once' = once,
    lost' = lost,
    careless' = careless,
  }

  /// `place` loses `file`.
  action loses(place: str, file: int): bool = all {
    there.get(place).contains(file),
    lost.get(place).size() < 2,
    there' = there.set(place, there.get(place).exclude(Set(file))),
    lost' = lost.set(place, lost.get(place).union(Set(file))),
    careless' = careless,
    now' = now,
    log' = log,
    files' = files,
    once' = once,
    keepers' = keepers,
    marks' = marks,
  }

  /// It begins to read the catalog, from the start.
  action begins(k: str): bool = all {
    becomes(k, { ...keepers.get(k), through: now, seen: log.length() - 1, read: Map() }),
    putsNothing,
  }

  /// It reads one key: others may be written meanwhile.
  action reads(k: str, key: str): bool =
    val own = keepers.get(k)
    all {
      not(own.read.keys().contains(key)),
      becomes(k, { ...own, read: own.read.put(key, last.get(key)) }),
      putsNothing,
    }

  /// Whether no mark at `place` still counts.
  def unmarked(place: str): bool =
    marks.keys().forall(mark => mark._1 == place implies now >= marks.get(mark) + Limit)

  def seenAt(place: str): Look =
    { at: now, files: there.get(place), lost: lost.get(place) }

  /// It looks at `place`, and sees no mark that still counts.
  action looks(k: str, place: str): bool =
    val own = keepers.get(k)
    all {
      unmarked(place),
      becomes(k, { ...own, looks: own.looks.put(place, seenAt(place)) }),
      putsNothing,
    }

  /// Whether it may put files at `place` still.
  def may(k: str, place: str): bool =
    val own = keepers.get(k)
    own.looks.keys().contains(place) and now < own.looks.get(place).at + Round

  /// It puts `file`, which is `what`, at `place`, though it may need what is
  /// `lacking` elsewhere already: `place` has lost that too.
  action puts(k: str, place: str, file: int, what: File, lacking: Set[int]): bool =
    val own = keepers.get(k)
    val look = own.looks.get(place)
    all {
      may(k, place),
      files' = files.put(file, what),
      there' = there.set(place, there.get(place).union(Set(file))),
      lost' = lost.set(place, lost.get(place).union(lacking).exclude(Set(file))),
      becomes(k, { ...own,
        looks: own.looks.put(place, { ...look,
          files: look.files.union(Set(file)),
          lost: look.lost.exclude(Set(file)) }) }),
    }

  def fresh: int = files.keys().size() + 1

  /// It puts a new bundle of `chunks` it read.
  action bundles(k: str, place: str, chunks: Set[int]): bool = all {
    puts(k, place, fresh, Bundle(chunks), Set()),
    once' = once,
    careless' = careless,
  }

  /// It puts a bundle that is at another place at `place` too, as it is.
  action carries(k: str, from: str, place: str, file: int): bool = all {
    there.get(from).contains(file),
    not(isPage(file)),
    puts(k, place, file, files.get(file), Set()),
    once' = once,
    careless' = careless,
  }

  /// It puts a page of what it read, once it read it all: the change since
  /// `parent`, or, with none, everything. It relies on what it saw there.
  action turns(k: str, place: str, parent: int, lies: int -> int): bool =
    val own = keepers.get(k)
    val chain =
      if (parent == None) Set()
      else match files.get(parent) {
        | Bundle(_) => Set()
        | Page(before) => before.chain.union(Set(parent))
      }
    val page = {
      parent: if (parent == None) fresh else parent,
      chain: chain,
      through: own.through,
      seen: own.seen,
      held: own.read,
      lies: lies,
    }
    all {
      own.read.keys() == Keys,
      own.looks.keys().contains(place),
      chain.subseteq(own.looks.get(place).files),
      lies.keys().forall(chunk => own.looks.get(place).files.contains(lies.get(chunk))),
      puts(k, place, fresh, Page(page), Set()),
      once' = once.set(place, once.get(place).union(Set(fresh))),
      careless' =
        if (chain.union(lies.keys().map(chunk => lies.get(chunk)))
              .intersect(own.looks.get(place).lost) == Set()) careless
        else careless.union(Set(fresh)),
    }

  /// It copies a page of another place as it is, for `place` to have the
  /// moments that one has, after all it needs that is there.
  action moves(k: str, from: str, place: str, file: int): bool = all {
    there.get(from).contains(file),
    isPage(file),
    may(k, place),
    reach(file).intersect(there.get(from)).subseteq(keepers.get(k).looks.get(place).files),
    puts(k, place, file, files.get(file),
      reach(file).exclude(there.get(from)).exclude(there.get(place))),
    once' = once.set(place, once.get(place).union(Set(file))),
    careless' = careless,
  }

  // ------------------------------------------------------------------
  // The pruners
  // ------------------------------------------------------------------

  action prunes(place: str, left: Set[int], marked: (str, str) -> int): bool = all {
    there' = there.set(place, left),
    marks' = marked,
    now' = now,
    log' = log,
    files' = files,
    once' = once,
    lost' = lost,
    careless' = careless,
    keepers' = keepers,
  }

  action marksPlace(p: str, place: str): bool = all {
    not(marks.keys().contains((place, p))),
    prunes(place, there.get(place), marks.put((place, p), now)),
  }

  action unmarks(p: str, place: str): bool = all {
    marks.keys().contains((place, p)),
    prunes(place, there.get(place), marks.keys().exclude(Set((place, p))).mapBy(mark => marks.get(mark))),
  }

  /// It removes `file`, which nothing there needs, and which, if it is a page,
  /// shows no moment to go back to.
  action removes(p: str, place: str, file: int): bool =
    val left = there.get(place).exclude(Set(file))
    all {
      marks.keys().contains((place, p)),
      now >= marks.get((place, p)) + Round,
      now < marks.get((place, p)) + Limit,
      there.get(place).contains(file),
      not(left.exists(other => needs(other).contains(file))),
      not(isPage(file) and goesBack(file, left.filter(other => isPage(other)))),
      prunes(place, left, marks),
    }

  // ------------------------------------------------------------------
  // Runs
  // ------------------------------------------------------------------

  action init: bool = all {
    now' = 0,
    log' = [Keys.mapBy(_ => None)],
    files' = Map(),
    there' = Places.mapBy(_ => Set()),
    once' = Places.mapBy(_ => Set()),
    lost' = Places.mapBy(_ => Set()),
    careless' = Set(),
    keepers' = Keepers.mapBy(_ => { through: 0, seen: 0, read: Map(), looks: Map() }),
    marks' = Map(),
  }

  /// The chunks that `k` read.
  def chunks(k: str): Set[int] =
    val read = keepers.get(k).read
    read.keys().map(key => read.get(key)).exclude(Set(None))

  /// The files `k` counts on at `place`.
  def counted(k: str, place: str): Set[int] =
    val looks = keepers.get(k).looks
    if (looks.keys().contains(place)) looks.get(place).files else Set()

  /// The ways that the chunks `k` read lie in bundles it counts on at
  /// `place`: those with each chunk in the last bundle that has it, and in
  /// the first.
  def ways(k: str, place: str): Set[int -> int] =
    val having = chunks(k).mapBy(chunk => counted(k, place).filter(file => has(file, chunk)))
    if (having.keys().exists(chunk => having.get(chunk) == Set())) Set()
    else Set(
      having.keys().mapBy(chunk => having.get(chunk).fold(0, (a, b) => if (a > b) a else b)),
      having.keys().mapBy(chunk => having.get(chunk).fold(fresh, (a, b) => if (a < b) a else b)),
    )

  action step: bool = any {
    passes,
    nondet key = Keys.oneOf()
    nondet body = Bodies.union(Set(None)).oneOf()
    writes(key, body),
    nondet k = Keepers.oneOf()
    nondet place = Places.oneOf()
    any {
      begins(k),
      nondet key = Keys.oneOf()
      reads(k, key),
      looks(k, place),
      all {
        chunks(k) != Set(),
        nondet some = chunks(k).powerset().exclude(Set(Set())).oneOf()
        bundles(k, place, some),
      },
      all {
        ways(k, place) != Set(),
        nondet lies = ways(k, place).oneOf()
        nondet parent = counted(k, place).filter(file => isPage(file))
          .union(Set(None)).oneOf()
        turns(k, place, parent, lies),
      },
      nondet from = Places.oneOf()
      all {
        there.get(from) != Set(),
        nondet file = there.get(from).oneOf()
        any {
          carries(k, from, place, file),
          moves(k, from, place, file),
        },
      },
    },
    nondet p = Pruners.oneOf()
    nondet place = Places.oneOf()
    any {
      marksPlace(p, place),
      unmarks(p, place),
      all {
        there.get(place) != Set(),
        nondet file = there.get(place).oneOf()
        any {
          removes(p, place, file),
          loses(place, file),
        },
      },
    },
  }

  /// `k` reads the whole catalog and looks at `place`, all at one moment: what
  /// `begins`, `reads` and `looks` come to with nothing between.
  action catchesUp(k: str, place: str): bool = all {
    unmarked(place),
    becomes(k, {
      through: now,
      seen: log.length() - 1,
      read: last,
      looks: keepers.get(k).looks.put(place, seenAt(place)),
    }),
    putsNothing,
  }

  /// Runs of `step` that go straight to what matters: whole rounds, and
  /// removals once they are due.
  action briskStep: bool =
    nondet k = Keepers.oneOf()
    nondet p = Pruners.oneOf()
    nondet place = Places.oneOf()
    val lacking = chunks(k).filter(chunk => not(counted(k, place).exists(file => has(file, chunk))))
    any {
      passes,
      passes,
      nondet key = Keys.oneOf()
      nondet body = Bodies.union(Set(None)).oneOf()
      writes(key, body),
      catchesUp(k, place),
      all {
        lacking != Set(),
        bundles(k, place, lacking),
      },
      all {
        ways(k, place) != Set(),
        nondet lies = ways(k, place).oneOf()
        nondet parent = counted(k, place).filter(file => isPage(file)).union(Set(None)).oneOf()
        turns(k, place, parent, lies),
      },
      nondet from = Places.oneOf()
      all {
        there.get(from).exclude(there.get(place)) != Set(),
        nondet file = there.get(from).exclude(there.get(place)).oneOf()
        any {
          carries(k, from, place, file),
          moves(k, from, place, file),
        },
      },
      marksPlace(p, place),
      all {
        there.get(place) != Set(),
        nondet file = there.get(place).oneOf()
        removes(p, place, file),
      },
      all {
        there.get(place) != Set(),
        nondet file = there.get(place).oneOf()
        removes(p, place, file),
      },
      unmarks(p, place),
      all {
        there.get(place) != Set(),
        nondet file = there.get(place).oneOf()
        loses(place, file),
      },
    }

  // ------------------------------------------------------------------
  // What holds
  // ------------------------------------------------------------------

  //= docs/copies.md#remove-old-copies
  //# Remove what no moment of the last 90 days needs.
  /// Every page at a place can be restored from what is there, but for what
  /// the place lost.
  def whole: bool =
    Places.forall(place => there.get(place).forall(file =>
      needs(file).subseteq(there.get(place).union(lost.get(place)))))

  /// No page relied on what was lost before its keeper looked.
  def careful: bool = careless == Set()

  /// The chunks a page names are in the bundles it says.
  def said: bool =
    files.keys().forall(file => match files.get(file) {
      | Bundle(_) => true
      | Page(page) => and {
          page.held.keys().map(key => page.held.get(key)).exclude(Set(None)) == page.lies.keys(),
          page.lies.keys().forall(chunk => has(page.lies.get(chunk), chunk)),
        }
    })

  //= docs/copies.md#copy-buckets
  //# If an object changes while the copy is made, the copy has either the old
  //# or the new version of it.
  /// A page misses nothing written before its moment.
  def current: bool =
    files.keys().forall(file => match files.get(file) {
      | Bundle(_) => true
      | Page(page) => page.held.keys().forall(key =>
          log.indices().exists(i => i >= page.seen and log[i].get(key) == page.held.get(key)))
    })

  //= docs/copies.md#copy-buckets
  //# Old copies stay
  /// Every moment to go back to is shown by the page that showed it first.
  def lasting: bool =
    Places.forall(place => once.get(place).forall(page =>
      goesBack(page, once.get(place))
        implies there.get(place).union(lost.get(place)).contains(page)))

  val safety: bool = and { whole, careful, said, current, lasting }

  // ------------------------------------------------------------------
  // Witnesses: states that random runs reach
  // ------------------------------------------------------------------

  /// No page was ever removed.
  val everyPageStays: bool =
    Places.forall(place => once.get(place).subseteq(there.get(place)))

  /// Nothing is lost.
  val everyFileStays: bool = Places.forall(place => lost.get(place) == Set())

  /// No page says only what changed.
  val everyPageSaysAll: bool =
    files.keys().forall(file => match files.get(file) {
      | Bundle(_) => true
      | Page(page) => page.parent == file
    })
}

/// One of each: what a keeper and a pruner can do to each other.
module one {
  import keeping(
    Keys = Set("a"),
    Bodies = Set(1, 2),
    Places = Set("here"),
    Keepers = Set("k"),
    Pruners = Set("p"),
    Kept = 3,
    Round = 2,
    Limit = 4,
    MaxWrites = 6,
    MaxClock = 20
  ).*
}

/// Two keepers, two places and two pruners.
module two {
  import keeping(
    Keys = Set("a", "b"),
    Bodies = Set(1, 2),
    Places = Set("here", "far"),
    Keepers = Set("k", "l"),
    Pruners = Set("p", "q"),
    Kept = 4,
    Round = 2,
    Limit = 4,
    MaxWrites = 6,
    MaxClock = 12
  ).*

  action wait(n: int): bool = n.reps(_ => passes)

  /// `k` reads the whole catalog.
  action readsAll(k: str): bool =
    begins(k).then(reads(k, "a")).then(reads(k, "b"))

  /// `k` copies one object to "here": bundle 1, page 2.
  run copied = init
    .then(writes("a", 1))
    .then(readsAll("k"))
    .then(looks("k", "here"))
    .then(bundles("k", "here", Set(1)))
    .then(turns("k", "here", None, Map(1 -> 1)))

  run aPageShowsWhatWasWrittenBeforeItTest = copied
    .expect(there.get("here") == Set(1, 2) and safety)

  /// The key that was read first is written again before the last is read.
  run whatIsWrittenWhileItReadsMayBeMissedTest = init
    .then(begins("k"))
    .then(reads("k", "a"))
    .then(writes("a", 1))
    .then(reads("k", "b"))
    .then(looks("k", "here"))
    .then(turns("k", "here", None, Map()))
    .expect(safety)

  run aPageWaitsForItsBundleTest = init
    .then(writes("a", 1))
    .then(readsAll("k"))
    .then(looks("k", "here"))
    .then(looks("l", "here"))
    .then(bundles("l", "here", Set(1)))
    // It did not see that one come.
    .then(turns("k", "here", None, Map(1 -> 1)))
    .fail()

  run aChangeWaitsForWhatItChangesTest = copied
    .then(readsAll("k"))
    .then(looks("k", "far"))
    .then(carries("k", "here", "far", 1))
    .then(turns("k", "far", 2, Map(1 -> 1)))
    .fail()

  /// The other place gets the same bundle, and a page of its own.
  run theOtherPlaceGetsTheSameBundleTest = copied
    .then(looks("k", "far"))
    .then(carries("k", "here", "far", 1))
    .then(turns("k", "far", None, Map(1 -> 1)))
    .expect(there.get("far") == Set(1, 3) and safety)

  run aPlaceMovesToAnotherInOrderTest = copied
    .then(looks("l", "far"))
    .then(moves("l", "here", "far", 2))
    .fail()

  run aPlaceMovesToAnotherTest = copied
    .then(looks("l", "far"))
    .then(carries("l", "here", "far", 1))
    .then(moves("l", "here", "far", 2))
    .expect(there.get("far") == Set(1, 2) and safety)

  run whatAPlaceLostDoesNotHoldUpAMoveTest = copied
    .then(loses("here", 1))
    .then(looks("l", "far"))
    .then(moves("l", "here", "far", 2))
    .expect(there.get("far") == Set(2) and lost.get("far") == Set(1) and safety)

  /// What a place lost comes from the other, and is relied on again.
  run whatWasLostComesFromTheOtherPlaceTest = copied
    .then(looks("k", "far"))
    .then(carries("k", "here", "far", 1))
    .then(loses("here", 1))
    .then(looks("k", "here"))
    .then(carries("k", "far", "here", 1))
    .then(turns("k", "here", 2, Map(1 -> 1)))
    .expect(there.get("here") == Set(1, 2, 3) and everyFileStays and safety)

  run whatWasLostIsNotReliedOnTest = copied
    .then(loses("here", 1))
    .then(looks("k", "here"))
    .then(turns("k", "here", None, Map(1 -> 1)))
    .fail()

  /// Page 3 changes page 2, which is lost: a change of 3 would show nothing.
  run aChangeNeedsAllItGoesBackToTest = copied
    .then(turns("k", "here", 2, Map(1 -> 1)))
    .then(loses("here", 2))
    .then(looks("k", "here"))
    .then(turns("k", "here", 3, Map(1 -> 1)))
    .fail()

  /// What a page of a moment to go back to names stays, though the object is
  /// gone from the bucket.
  run replaced = copied
    .then(writes("a", 2))
    .then(readsAll("k"))
    .then(bundles("k", "here", Set(2)))
    .then(turns("k", "here", None, Map(2 -> 3)))

  run whatWasDeletedLatelyStaysTest = replaced
    .then(marksPlace("p", "here"))
    .then(wait(3))
    .then(removes("p", "here", 2))
    .fail()

  run whatWasDeletedLongAgoGoesTest = replaced
    .then(wait(2))
    .then(marksPlace("p", "here"))
    .then(wait(2))
    .then(removes("p", "here", 2))
    .then(removes("p", "here", 1))
    .expect(there.get("here") == Set(3, 4) and safety)

  run theNewestPageAlwaysStaysTest = copied
    .then(wait(6))
    .then(marksPlace("p", "here"))
    .then(wait(2))
    .then(removes("p", "here", 2))
    .fail()

  run aPageStaysWhileAnotherSaysWhatChangedSinceTest = copied
    .then(readsAll("k"))
    .then(turns("k", "here", 2, Map(1 -> 1)))
    .then(wait(2))
    .then(marksPlace("p", "here"))
    .then(wait(2))
    .then(removes("p", "here", 2))
    .fail()

  /// A bundle that no page names yet, for a page about to be put.
  run aPrunerLetsTheRoundsBeforeItEndTest = init
    .then(writes("a", 1))
    .then(readsAll("k"))
    .then(looks("k", "here"))
    .then(bundles("k", "here", Set(1)))
    .then(marksPlace("p", "here"))
    .then(wait(1))
    .then(removes("p", "here", 1))
    .fail()

  run aKeeperKeepsOffWhileAPrunerIsAtWorkTest = copied
    .then(marksPlace("p", "here"))
    .then(wait(3))
    .then(looks("k", "here"))
    .fail()

  run aKeeperStopsAWhileAfterItLookedTest = copied
    .then(wait(2))
    .then(bundles("k", "here", Set(1)))
    .fail()

  run aMarkLeftBehindWearsOffTest = copied
    .then(marksPlace("p", "here"))
    .then(wait(4))
    .then(looks("k", "here"))
    .then(bundles("k", "here", Set(1)))
    .expect(safety)

  run aPrunerStopsWhenItsMarkWearsOffTest = init
    .then(writes("a", 1))
    .then(readsAll("k"))
    .then(looks("k", "here"))
    .then(bundles("k", "here", Set(1)))
    .then(marksPlace("p", "here"))
    .then(wait(4))
    .then(removes("p", "here", 1))
    .fail()

  run onePrunerEndsAndTheOtherGoesOnTest = copied
    .then(marksPlace("p", "here"))
    .then(marksPlace("q", "here"))
    .then(unmarks("p", "here"))
    .then(looks("k", "here"))
    .fail()
}
