// -*- mode: Bluespec; -*-

/// The pages a node keeps of what an app's HTTP handler drew (ISR), and
/// serves again until what they were drawn from changes.
///
/// An app names what a page shows by tags. A tag is a number among the
/// app's own keys, and a call that changes what a tag stands for adds to it, by
/// chance, in the same commit (`invalidate`): it comes to a number that it
/// never had, which is taken here to be certain. A page carries the numbers its tags
/// had as it was drawn. This spec checks that a view of the page is never
/// answered with one drawn before what it shows was changed, if the change
/// was answered before the view came; and that it is no other visitor's.
/// It is about one address, on one node.
///
/// - A view has the node read the numbers of the page kept, and which
///   version of the app is installed, from the leaders of the shards that
///   hold them: each the newest one committed, though not all as of one
///   moment. Views that come together share a check, but none takes part in
///   one that began before it came: what was read may be older than it.
/// - A page that does not check out is drawn again, once for all views that
///   were there when the drawing began. One that came later waits for it and
///   checks what it left.
/// - While the node holds no page of an address, either it takes the page to
///   be one that may be kept, as others like it were, and has it drawn to
///   keep at once, for all views there; or each view has its own drawn, from
///   all of its request: cookies, languages, and what else a
///   visitor sends. If the app says that the page may be kept, the node has
///   it drawn once more to keep, from a request that says nothing but the
///   address, so that nothing of one visitor shows to another,
///   whatever the app reads.
/// - If the page drawn to keep may not be kept after all, the node holds
///   none, and those who waited for it have their own drawn.
/// - A view that looked again as often as the node lets it, while the page
///   kept changing, has its own drawn too: that shows all there is by then,
///   and so no view looks forever.
/// - A page may also be drawn again though it checks out, as it is old, and
///   be forgotten at any time.
/// - What is drawn to keep is kept on the node's disk too, and outlasts the
///   node there. A node that holds no page takes what is on disk for it, and
///   checks it as any other. That may be any page that was drawn once.
/// - The app's shards may go back to what they were: a space need not
///   outlast a crash of all its members. A page on disk may then show what is
///   not so any more, or never will be.
/// - Some people may get another version of the app before everybody does
///   (`specs/rollout`). The node keeps the pages of each version apart, by
///   which version it takes a visitor to get. It may be late to learn of
///   that, so a call that draws a page, and a check, may find either version
///   running; but none finds one that nobody gets any more.
/// - If drawing fails, those who wait for it are answered with the page
///   kept, if any, old as it is. This is the one way to be answered with a
///   page out of date, and `safety` leaves it out.
///
/// The calls that draw pages are taken to read one state of the app's keys,
/// as `specs/txn` and `specs/glance` check.
module pages {
  /// The views, each of which comes again and again.
  const Views: Set[str]
  const Tags: Set[str]
  /// The most often tags are changed, and the most versions installed after the
  /// first.
  const Changes: int
  const Installs: int

  /// Who may be answered with a page.
  type Audience = Everyone | Only(str)

  /// A page: the tags it named, which change of what each stands for it
  /// shows, the numbers it carries, and the version that drew it.
  type Page = {
    shows: str -> int,
    carries: str -> int,
    version: int,
    audience: Audience,
  }

  /// What the node knows of the address.
  type Kept = Nothing | Holds(Page)

  /// A check of the page the node held as it began, for the views there
  /// were: the numbers read, and the version.
  type Checking = {
    page: Page,
    group: Set[str],
    numbers: str -> int,
    versions: Set[int],
  }

  /// The drawing of a page to keep: the views that were there as it began,
  /// and the page once the call ran.
  type Drawing = {
    present: Set[str],
    drawn: Set[Page],
  }

  /// Where a view is: `Checks` takes part in a check, `Waits` waits for a
  /// drawing, and `Failed` was answered with a page out of date, or none,
  /// as drawing failed.
  type Stage = Away | Come | Checks | Waits | Answered(Page) | Failed

  /// How often anything was changed, the last change there is of what each
  /// tag stands for, and the tags' numbers.
  var changes: int
  var changed: str -> int
  var numbers: str -> int
  /// What the two were when the shards were last saved.
  var saved: { changed: str -> int, numbers: str -> int }
  /// How many versions were installed after the first.
  var installs: int
  /// The version that some people get beside the one installed, if any.
  var beside: Set[int]

  var kept: Kept
  /// What is on the node's disk.
  var disk: Kept
  var check: Set[Checking]
  var drawing: Set[Drawing]

  var stage: str -> Stage
  /// What each tag stood for since each view came, and the versions installed
  /// since.
  var seen: str -> (str -> Set[int])
  var since: str -> Set[int]

  /// The digest of what was installed: the first version comes back.
  pure def digest(n: int): int = n % 2

  /// The versions that calls run.
  val running: Set[int] = beside.union(Set(digest(installs)))

  val present: Set[str] = Views.filter(v => stage.get(v) == Come or stage.get(v) == Checks or stage.get(v) == Waits)
  val come: Set[str] = Views.filter(v => stage.get(v) == Come)

  /// The stages once each of `group` is at `there`.
  def moved(group: Set[str], there: Stage): str -> Stage =
    Views.mapBy(v => if (group.contains(v)) there else stage.get(v))

  /// The page a call of the app draws now, run by `version`, naming `tags`.
  def draws(version: int, tags: Set[str], audience: Audience): Page = {
    shows: tags.mapBy(t => changed.get(t)),
    carries: tags.mapBy(t => numbers.get(t)),
    version: version,
    audience: audience,
  }

  action init = all {
    changes' = 0,
    changed' = Tags.mapBy(_ => 0),
    numbers' = Tags.mapBy(_ => 0),
    saved' = { changed: Tags.mapBy(_ => 0), numbers: Tags.mapBy(_ => 0) },
    installs' = 0,
    beside' = Set(),
    kept' = Nothing,
    disk' = Nothing,
    check' = Set(),
    drawing' = Set(),
    stage' = Views.mapBy(_ => Away),
    seen' = Views.mapBy(_ => Tags.mapBy(_ => Set())),
    since' = Views.mapBy(_ => Set()),
  }

  action tagsSame = all {
    changes' = changes,
    changed' = changed,
    numbers' = numbers,
    saved' = saved,
  }

  action dataSame = all {
    tagsSame,
    installs' = installs,
    beside' = beside,
    seen' = seen,
    since' = since,
  }

  action nodeSame = all {
    kept' = kept,
    disk' = disk,
    check' = check,
    drawing' = drawing,
    stage' = stage,
  }

  // ------------------------------------------------------------------
  // The app's shards
  // ------------------------------------------------------------------

  /// What the views see once the tags stand for `now`.
  def sees(now: str -> int): str -> (str -> Set[int]) =
    Views.mapBy(v => Tags.mapBy(t => seen.get(v).get(t).union(Set(now.get(t)))))

  /// A call changes what `t` stands for, and tells so.
  action change(t: str): bool = all {
    changes < Changes,
    changes' = changes + 1,
    changed' = changed.set(t, changes + 1),
    numbers' = numbers.set(t, changes + 1),
    saved' = saved,
    seen' = sees(changed.set(t, changes + 1)),
    installs' = installs,
    beside' = beside,
    since' = since,
    nodeSame,
  }

  /// The shards save what they hold.
  action save: bool = all {
    saved.numbers != numbers,
    saved' = { changed: changed, numbers: numbers },
    changes' = changes,
    changed' = changed,
    numbers' = numbers,
    seen' = seen,
    installs' = installs,
    beside' = beside,
    since' = since,
    nodeSame,
  }

  /// The shards go back to what they saved.
  action lose: bool = all {
    saved.numbers != numbers,
    changed' = saved.changed,
    numbers' = saved.numbers,
    seen' = sees(saved.changed),
    changes' = changes,
    saved' = saved,
    installs' = installs,
    beside' = beside,
    since' = since,
    nodeSame,
  }

  /// Another version of the app is installed, the one that some people got
  /// or not.
  action install: bool = all {
    installs < Installs,
    installs' = installs + 1,
    beside' = Set(),
    since' = since.keys().mapBy(v => since.get(v).union(Set(digest(installs + 1)))),
    tagsSame,
    seen' = seen,
    nodeSame,
  }

  /// Some people get the next version of the app.
  action widen: bool = all {
    installs < Installs,
    beside == Set(),
    beside' = Set(digest(installs + 1)),
    since' = since.keys().mapBy(v => since.get(v).union(Set(digest(installs + 1)))),
    installs' = installs,
    tagsSame,
    seen' = seen,
    nodeSame,
  }

  /// Nobody gets it any more.
  action stop: bool = all {
    beside != Set(),
    beside' = Set(),
    since' = since,
    installs' = installs,
    tagsSame,
    seen' = seen,
    nodeSame,
  }

  // ------------------------------------------------------------------
  // The views
  // ------------------------------------------------------------------

  action come_(v: str): bool = all {
    stage.get(v) == Away,
    stage' = stage.set(v, Come),
    seen' = seen.set(v, Tags.mapBy(t => Set(changed.get(t)))),
    since' = since.set(v, running),
    tagsSame,
    installs' = installs,
    beside' = beside,
    kept' = kept,
    disk' = disk,
    check' = check,
    drawing' = drawing,
  }

  /// `v` is done, and what comes under its name next is another view: it was
  /// not there as the drawing that is on began.
  action leave(v: str): bool = all {
    not(Set(Away, Come, Checks, Waits).contains(stage.get(v))),
    stage' = stage.set(v, Away),
    kept' = kept,
    disk' = disk,
    check' = check,
    drawing' = drawing.map(d => { ...d, present: d.present.exclude(Set(v)) }),
    dataSame,
  }

  // ------------------------------------------------------------------
  // The node checks the page it holds
  // ------------------------------------------------------------------

  action beginCheck: bool = all {
    check == Set(),
    come != Set(),
    match kept {
      | Holds(page) => all {
          check' = Set({ page: page, group: come, numbers: Map(), versions: Set() }),
          stage' = moved(come, Checks),
        }
      | _ => all { false, check' = check, stage' = stage }
    },
    kept' = kept,
    disk' = disk,
    drawing' = drawing,
    dataSame,
  }

  /// The number of `t` is read.
  action readNumber(t: str): bool = all {
    check.exists(c => c.page.carries.keys().contains(t) and not(c.numbers.keys().contains(t))),
    check' = check.map(c => { ...c, numbers: c.numbers.put(t, numbers.get(t)) }),
    kept' = kept,
    disk' = disk,
    drawing' = drawing,
    stage' = stage,
    dataSame,
  }

  /// Which version is installed is read.
  action readVersion: bool = readVersionOf(digest(installs))

  /// Which version a visitor gets is read: `version`.
  action readVersionOf(version: int): bool = all {
    running.contains(version),
    check.exists(c => c.versions == Set()),
    check' = check.map(c => { ...c, versions: Set(version) }),
    kept' = kept,
    disk' = disk,
    drawing' = drawing,
    stage' = stage,
    dataSame,
  }

  /// Those of the group are answered with the page, or wait for a drawing:
  /// the one that is on, or one that begins.
  action endCheck: bool = {
    nondet c = check.oneOf()
    val holds = and {
      c.numbers == c.page.carries,
      c.versions == Set(c.page.version),
    }
    all {
      c.numbers.keys() == c.page.carries.keys(),
      c.versions != Set(),
      check' = Set(),
      kept' = kept,
      disk' = disk,
      stage' = moved(c.group, if (holds) Answered(c.page) else Waits),
      drawing' =
        if (holds or drawing != Set()) drawing
        else Set({ present: present, drawn: Set() }),
      dataSame,
    }
  }

  // ------------------------------------------------------------------
  // The node has pages drawn
  // ------------------------------------------------------------------

  /// `v` has its own page drawn: the node holds none of the address, or `v`
  /// has looked often enough. If the app says that it may be kept, it is
  /// drawn to keep, unless a drawing is on. How often is enough is left open,
  /// as any view may take this.
  action drawOwn(v: str, tags: Set[str], may: bool): bool = drawOwnBy(digest(installs), v, tags, may)

  /// So it is by `version`, which `v` gets.
  action drawOwnBy(version: int, v: str, tags: Set[str], may: bool): bool = all {
    running.contains(version),
    stage.get(v) == Come,
    stage' = stage.set(v, Answered(draws(version, tags, Only(v)))),
    kept' = kept,
    disk' = disk,
    drawing' = if (may and drawing == Set()) Set({ present: present, drawn: Set() }) else drawing,
    check' = check,
    dataSame,
  }

  /// `v` waits for the first page of an address to keep.
  action awaitDrawing(v: str): bool = all {
    kept == Nothing,
    drawing != Set(),
    stage.get(v) == Come,
    stage' = stage.set(v, Waits),
    kept' = kept,
    disk' = disk,
    check' = check,
    drawing' = drawing,
    dataSame,
  }

  /// `v` has the first page of an address drawn to keep, as the node expects
  /// that it may be. Whether it does so is left open, as a guess may be wrong
  /// either way.
  action drawFirst(v: str): bool = all {
    kept == Nothing,
    drawing == Set(),
    stage.get(v) == Come,
    stage' = stage.set(v, Waits),
    kept' = kept,
    disk' = disk,
    check' = check,
    drawing' = Set({ present: present, drawn: Set() }),
    dataSame,
  }

  /// A page held is drawn again as it is old: nobody waits for it yet.
  action refresh: bool = all {
    match kept { | Holds(_) => true | _ => false },
    drawing == Set(),
    drawing' = Set({ present: present, drawn: Set() }),
    kept' = kept,
    disk' = disk,
    check' = check,
    stage' = stage,
    dataSame,
  }

  /// The call that draws runs.
  action draw(tags: Set[str]): bool = drawBy(digest(installs), tags)

  /// It runs by `version`, which the visitor it is drawn for gets.
  action drawBy(version: int, tags: Set[str]): bool = all {
    running.contains(version),
    drawing.exists(d => d.drawn == Set()),
    drawing' = drawing.map(d => { ...d, drawn: Set(draws(version, tags, Everyone)) }),
    kept' = kept,
    disk' = disk,
    check' = check,
    stage' = stage,
    dataSame,
  }

  /// The page came, and may be kept: it answers those who waited for it and
  /// were there as its drawing began. The others look again.
  action keep: bool = {
    nondet d = drawing.oneOf()
    nondet page = d.drawn.oneOf()
    all {
      kept' = Holds(page),
      disk' = Holds(page),
      drawing' = Set(),
      stage' = Views.mapBy(v =>
        if (stage.get(v) != Waits) stage.get(v)
        else if (d.present.contains(v)) Answered(page)
        else Come),
      check' = check,
      dataSame,
    }
  }

  /// The page came, and may not be kept: whoever waited for it has their own
  /// drawn.
  action pass: bool = all {
    drawing.exists(d => d.drawn != Set()),
    kept' = Nothing,
    disk' = Nothing,
    drawing' = Set(),
    stage' = Views.mapBy(v => if (stage.get(v) == Waits) Come else stage.get(v)),
    check' = check,
    dataSame,
  }

  /// Drawing failed.
  action fail_: bool = {
    nondet d = drawing.oneOf()
    all {
      drawing' = Set(),
      stage' = Views.mapBy(v =>
        if (stage.get(v) != Waits) stage.get(v)
        else if (d.present.contains(v)) Failed
        else Come),
      kept' = kept,
      disk' = disk,
      check' = check,
      dataSame,
    }
  }

  /// The node makes room.
  action forget: bool = all {
    kept != Nothing,
    kept' = Nothing,
    disk' = disk,
    check' = check,
    drawing' = drawing,
    stage' = stage,
    dataSame,
  }

  /// What is on disk is held again. If the node came to hold a page
  /// meanwhile, that stays.
  action recall: bool = all {
    kept == Nothing,
    disk != Nothing,
    kept' = disk,
    disk' = disk,
    check' = check,
    drawing' = drawing,
    stage' = stage,
    dataSame,
  }

  /// The disk makes room, or a page could not be written.
  action forgetOnDisk: bool = all {
    disk != Nothing,
    kept' = kept,
    disk' = Nothing,
    check' = check,
    drawing' = drawing,
    stage' = stage,
    dataSame,
  }

  /// The node stops and starts again: the views it was answering are gone.
  action restart: bool = all {
    kept' = Nothing,
    disk' = disk,
    check' = Set(),
    drawing' = Set(),
    stage' = Views.mapBy(_ => Away),
    dataSame,
  }

  action step = any {
    install,
    widen,
    stop,
    beginCheck,
    endCheck,
    refresh,
    keep,
    pass,
    fail_,
    forget,
    recall,
    forgetOnDisk,
    restart,
    save,
    lose,
    nondet t = Tags.oneOf()
    any { change(t), readNumber(t) },
    nondet tags = Tags.powerset().oneOf()
    nondet v = Views.oneOf()
    nondet may = Set(true, false).oneOf()
    nondet version = running.oneOf()
    any {
      readVersionOf(version),
      come_(v),
      leave(v),
      awaitDrawing(v),
      drawFirst(v),
      drawBy(version, tags),
      drawOwnBy(version, v, tags, may),
    },
  }

  // ------------------------------------------------------------------
  // What holds
  // ------------------------------------------------------------------

  /// What `v` is answered with.
  def answers(v: str, holds: Page => bool): bool =
    match stage.get(v) {
      | Answered(page) => holds(page)
      | _ => true
    }

  //= docs/apps.md#kept-pages
  //# Before every answer the node checks that the data and the app are still
  //# the same, so a change shows on the next view.
  /// All that a page shows was so when the view came, or since.
  val current = Views.forall(v =>
    answers(v, page => page.shows.keys().forall(t => seen.get(v).get(t).contains(page.shows.get(t)))))

  //= docs/apps.md#kept-pages
  //# Before every answer the node checks that the data and the app are still
  //# the same, so a change shows on the next view.
  /// A page was drawn by a version that calls ran when the view came or since.
  val ofVersion = Views.forall(v => answers(v, page => since.get(v).contains(page.version)))

  /// A page that is not for everyone is the view's own.
  val own = Views.forall(v =>
    answers(v, page => page.audience == Everyone or page.audience == Only(v)))

  /// What is kept is for everyone.
  val keptForAll = Set(kept, disk).forall(there => match there {
    | Holds(page) => page.audience == Everyone
    | _ => true
  })

  /// Nobody waits for a drawing that is not on.
  val noneLeft = drawing != Set() or Views.forall(v => stage.get(v) != Waits)

  val safety = and { current, ofVersion, own, keptForAll, noneLeft }

  // ------------------------------------------------------------------
  // Witnesses: states worth reaching, as invariants that do not hold.
  // ------------------------------------------------------------------

  /// A page kept answers a view after something changed.
  val neverServedAgain = not(Views.exists(v => and {
    match kept { | Holds(page) => stage.get(v) == Answered(page) | _ => false },
    drawing == Set(),
    Tags.exists(t => changed.get(t) > 0),
  }))
  /// Two views are answered with one drawing.
  val neverShared = not(tuples(Views, Views).exists(((v, w)) => and {
    v != w,
    match stage.get(v) { | Answered(page) => page.shows.keys() != Set() and stage.get(w) == Answered(page) | _ => false },
  }))
  /// A page answers a view though the shards lost what it shows, and the tag
  /// was changed again.
  val neverRestored = not(Views.exists(v => and {
    match kept { | Holds(page) => stage.get(v) == Answered(page) | _ => false },
    disk == kept,
    changed == saved.changed,
    Tags.exists(t => changed.get(t) > 0),
    Tags.forall(t => changed.get(t) < changes),
  }))
  /// A page of the version that only some get is kept and answers a view.
  val neverForSome = not(Views.exists(v => and {
    beside != Set(),
    match kept {
      | Holds(page) => stage.get(v) == Answered(page) and beside.contains(page.version)
      | _ => false
    },
  }))
  /// A view waits for a drawing that began before it came.
  val neverBehind = not(drawing.exists(d =>
    Views.exists(v => stage.get(v) == Waits and not(d.present.contains(v)))))
}

module two {
  import pages(Views = Set("v", "w"), Tags = Set("a", "b"), Changes = 3, Installs = 2).*

  /// `v` has the page drawn and kept, naming `a`, and leaves.
  run keptOnce =
    init
      .then(come_("v"))
      .then(drawOwn("v", Set("a"), true))
      .then(leave("v"))
      .then(draw(Set("a")))
      .then(keep)

  /// A page kept is served again while nothing it names changed.
  run servedAgainTest =
    keptOnce
      .then(change("b"))
      .then(come_("w"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(endCheck)
      .expect(safety and drawing == Set() and stage.get("w") != Waits)

  /// Once `a` changed, it is drawn again.
  run drawnAgainTest =
    keptOnce
      .then(change("a"))
      .then(come_("w"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(endCheck)
      .expect(safety and stage.get("w") == Waits)
      .then(draw(Set("a")))
      .then(keep)
      .expect(safety and answers("w", page => page.shows.get("a") == 1))

  /// A page on disk is served again once the node started again.
  run keptOnDiskTest =
    keptOnce
      .then(restart)
      .then(recall)
      .then(come_("w"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(endCheck)
      .expect(safety and drawing == Set() and stage.get("w") != Waits)

  /// One that shows a change that was lost is not, though as many were made
  /// since.
  run aLostChangeIsNotShownTest =
    init
      .then(change("a"))
      .then(come_("v"))
      .then(drawFirst("v"))
      .then(draw(Set("a")))
      .then(keep)
      .then(restart)
      .then(lose)
      .then(change("a"))
      .then(recall)
      .then(come_("w"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(endCheck)
      .expect(safety and stage.get("w") == Waits)

  /// So it is once another version is installed.
  run drawnByTheNewVersionTest =
    keptOnce
      .then(install)
      .then(come_("w"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(endCheck)
      .expect(safety and stage.get("w") == Waits)

  /// A page of a version that some people got answers nobody once that
  /// stopped, nor does one that a check found while it ran.
  run aStoppedVersionIsNotShownTest =
    init
      .then(widen)
      .then(come_("v"))
      .then(drawFirst("v"))
      .then(drawBy(1, Set("a")))
      .then(keep)
      .expect(safety and answers("v", page => page.version == 1))
      .then(leave("v"))
      .then(come_("v"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersionOf(1))
      .then(stop)
      .then(come_("w"))
      .then(endCheck)
      .expect(safety and stage.get("w") == Come and stage.get("v") != Waits)
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(endCheck)
      .expect(safety and stage.get("w") == Waits)

  /// It answers all once it is installed.
  run aVersionForAllKeepsItsPagesTest =
    init
      .then(widen)
      .then(come_("v"))
      .then(drawFirst("v"))
      .then(drawBy(1, Set("a")))
      .then(keep)
      .then(install)
      .then(come_("w"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(endCheck)
      .expect(safety and drawing == Set() and stage.get("w") != Waits)

  /// A view that comes during a check waits for one of its own, as what the
  /// first read changed since.
  run aCheckIsNotJoinedTest =
    keptOnce
      .then(come_("v"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(change("a"))
      .then(come_("w"))
      .then(endCheck)
      .expect(safety and stage.get("w") == Come and stage.get("v") != Waits)

  /// A view that comes during a drawing looks again after it.
  run aDrawingIsNotJoinedTest =
    init
      .then(come_("v"))
      .then(drawOwn("v", Set("a"), true))
      .then(draw(Set("a")))
      .then(change("a"))
      .then(come_("w"))
      .then(awaitDrawing("w"))
      .then(keep)
      .expect(safety and stage.get("w") == Come and kept != Nothing)

  /// Those there as a drawing began share it.
  run aDrawingIsSharedTest =
    keptOnce
      .then(change("a"))
      .then(come_("v"))
      .then(come_("w"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(endCheck)
      .then(draw(Set("a")))
      .then(keep)
      .expect(safety and stage.get("w") == stage.get("v") and answers("v", page => page.shows.get("a") == 1))

  /// A change between the call that drew a page and its end shows in the
  /// next check.
  run aChangeAsItIsDrawnTest =
    init
      .then(come_("v"))
      .then(drawOwn("v", Set("a"), true))
      .then(draw(Set("a")))
      .then(change("a"))
      .then(keep)
      .then(come_("w"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(endCheck)
      .expect(safety and stage.get("w") == Waits)

  /// So does an installation.
  run anInstallationAsItIsDrawnTest =
    init
      .then(come_("v"))
      .then(drawOwn("v", Set("a"), true))
      .then(draw(Set("a")))
      .then(install)
      .then(keep)
      .then(come_("w"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(endCheck)
      .expect(safety and stage.get("w") == Waits)

  /// What was drawn for one visitor answers no other, though it may be kept.
  run aPageOfOnesOwnTest =
    init
      .then(come_("v"))
      .then(come_("w"))
      .then(drawOwn("v", Set("a"), true))
      .then(awaitDrawing("w"))
      .expect(safety and kept == Nothing and stage.get("w") == Waits)
      .then(draw(Set("a")))
      .then(pass)
      .expect(safety and stage.get("w") == Come)
      .then(drawOwn("w", Set("a"), false))
      .expect(safety and drawing == Set())

  /// A page expected to be one that may be kept is drawn once, for all there.
  run aFirstDrawingIsSharedTest =
    init
      .then(come_("v"))
      .then(come_("w"))
      .then(drawFirst("v"))
      .then(awaitDrawing("w"))
      .then(draw(Set("a")))
      .then(keep)
      .expect(and {
        safety,
        kept != Nothing,
        stage.get("v") != Come,
        stage.get("w") == stage.get("v"),
      })

  /// If it may not be, each has its own drawn after all.
  run aFirstDrawingInVainTest =
    init
      .then(come_("v"))
      .then(drawFirst("v"))
      .then(draw(Set("a")))
      .then(pass)
      .expect(safety and kept == Nothing and stage.get("v") == Come)
      .then(drawOwn("v", Set("a"), false))
      .expect(safety and drawing == Set())

  /// If drawing fails, those there are told, or given the old page, and the
  /// next view has it drawn again.
  run aFailureTest =
    keptOnce
      .then(change("a"))
      .then(come_("v"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(endCheck)
      .then(fail_)
      .expect(safety and stage.get("v") == Failed)
      .then(come_("w"))
      .then(beginCheck)
      .then(readNumber("a"))
      .then(readVersion)
      .then(endCheck)
      .expect(safety and stage.get("w") == Waits)
}
