// -*- mode: Bluespec; -*-

/// How a replica that is behind takes its leader's image: in spans side by
/// side, over what is there of an older one, and without what it has.
///
/// The leader keeps the state of its shard at some moment, its image, and may
/// take a newer one at any time. It offers the image by the keys that part it
/// into spans. The replica asks for what comes next in each span, and names the
/// chunks it has at hand by their hashes: those that came in with an older
/// image, and those of an image of its own. The leader answers with the next
/// chunk, or with its hash alone if the replica named it, or that nothing comes
/// up to the end of the span.
///
/// The replica puts what comes in a stage, beside its own state. Once every
/// span is done, the stage takes the place of its state. So the stage must be
/// the image then, key by key: nothing would tell the replica later that it is
/// not.
///
/// The model:
///
/// - An image is a value for some of the keys. A chunk goes from one key to the
///   next with an odd value, or to the last of its span: like the chunks of the
///   code, it ends where what it holds says.
/// - A hash is the chunk's content.
/// - Everything sent may come at any time, any number of times, or never.
module images {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The keys are those from 1 to this one.
  const Last: int
  /// How many images the leader takes.
  const MaxImages: int

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// The value of each key, 0 where there is none.
  type Image = int -> int

  /// What a chunk holds: its keys, each with its value.
  type Held = Set[(int, int)]

  /// A chunk that lies after a key, up to its end.
  type Chunk = { after: int, end: int, held: Held }

  /// The keys after one, up to another.
  type Span = { after: int, until: int }

  /// What comes next in a span.
  type Next = Full(Chunk) | Known(Chunk) | Nothing

  type Want = { image: int, span: Span, holds: Set[Held] }

  type Answer = { image: int, after: int, next: Next }

  /// A chunk in the stage: what it held as it came, and after which key it is
  /// still there. It is `short` if the image on its way in may have taken some
  /// of it away.
  type Staged = { after: int, end: int, held: Held, short: bool }

  /// What a replica does as it takes an image: the image's number, or 0 while
  /// it takes none; the `stage`, the new state so far; the chunks that it knows
  /// to be `staged`; the `lanes`, what is not in yet; and the chunks of its own
  /// image that it `named`.
  type Taking = {
    image: int,
    stage: Image,
    staged: Set[Staged],
    lanes: Set[Span],
    named: Set[Chunk],
  }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The leader's images, the newest last, with the keys that part each.
  var images: List[{ holds: Image, parts: Set[int] }]
  /// The replica's own image.
  var own: Image
  var taking: Taking
  /// The number of the image that the replica's state is, once it took one.
  var taken: int
  /// Its state then.
  var state: Image
  var wants: Set[Want]
  var answers: Set[Answer]
  /// What the replica did not fetch: chunks that were in its stage, and in its
  /// own image.
  var spared: Set[str]

  // ------------------------------------------------------------------
  // Rules
  // ------------------------------------------------------------------

  pure val Keys: Set[int] = 1.to(Last)

  pure val Empty: Image = Keys.mapBy(_ => 0)

  pure val Idle: Taking =
    { image: 0, stage: Empty, staged: Set(), lanes: Set(), named: Set() }

  pure def least(some: Set[int]): int = some.fold(Last + 1, (a, b) => if (a < b) a else b)

  pure def most(some: Set[int]): int = some.fold(0, (a, b) => if (a > b) a else b)

  /// What `image` holds after a key, up to another.
  pure def within(image: Image, after: int, until: int): Held =
    Keys.filter(k => after < k and k <= until and image.get(k) != 0).map(k => (k, image.get(k)))

  /// The first chunk of `span` in `image`: none if it ends at 0.
  pure def first(image: Image, span: Span): Chunk = {
    val held = within(image, span.after, span.until)
    val there = held.map(p => p._1)
    val cuts = there.filter(k => image.get(k) % 2 == 1).union(Set(most(there)))
    val end = if (there == Set()) 0 else least(cuts)
    { after: span.after, end: end, held: held.filter(p => p._1 <= end) }
  }

  /// `image` with `held`, and nothing else, after a key up to another.
  pure def putting(image: Image, span: Span, held: Held): Image =
    Keys.mapBy(k =>
      if (span.after < k and k <= span.until) most(held.filter(p => p._1 == k).map(p => p._2))
      else image.get(k)
    )

  /// What is left of `staged` once a span holds something else: of a chunk that
  /// ends later, what lies after the span. An image may have that chunk right
  /// after the span, and the leader may have said already that the replica has
  /// it.
  pure def besides(staged: Set[Staged], span: Span): Set[Staged] =
    staged.filter(c => c.end <= span.after or c.end > span.until).map(c =>
      if (c.end > span.until and c.after < span.until) { ...c, after: span.until, short: true }
      else c
    )

  /// `chunk`, all of which is in the stage.
  pure def allOf(chunk: Chunk): Staged =
    { after: chunk.after, end: chunk.end, held: chunk.held, short: false }

  /// The stage with nothing in `span`.
  pure def clearing(t: Taking, span: Span): Taking =
    if (span.after >= span.until) t else {
      ...t,
      stage: putting(t.stage, span, Set()),
      staged: besides(t.staged, span),
    }

  /// The stage with `chunk`.
  pure def filling(t: Taking, chunk: Chunk): Taking = {
    val span = { after: chunk.after, until: chunk.end }
    {
      ...t,
      stage: putting(t.stage, span, chunk.held),
      staged: besides(t.staged, span).union(Set(allOf(chunk))),
    }
  }

  /// The chunks the replica has in its stage that lie in `lane`.
  pure def inside(t: Taking, lane: Span): Set[Staged] =
    t.staged.filter(c => c.after >= lane.after and c.end <= lane.until)

  /// `lane` once what it holds is in up to `end`.
  pure def past(t: Taking, lane: Span, end: int): Taking = {
    val rest = if (end == lane.until) Set() else Set({ ...lane, after: end })
    { ...t, lanes: t.lanes.exclude(Set(lane)).union(rest) }
  }

  /// The spans between `parts`.
  pure def lanesOf(parts: Set[int]): Set[Span] =
    parts.union(Set(0)).map(a =>
      { after: a, until: least(parts.union(Set(Last)).filter(k => k > a)) }
    )

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action init: bool = {
    nondet start = Keys.setOfMaps(0.to(2)).oneOf()
    nondet parts = 1.to(Last - 1).powerset().oneOf()
    nondet before = Keys.setOfMaps(0.to(2)).oneOf()
    all {
      images' = [{ holds: start, parts: parts }],
      own' = before,
      taking' = Idle,
      taken' = 0,
      state' = Empty,
      wants' = Set(),
      answers' = Set(),
      spared' = Set(),
    }
  }

  action leaderStays: bool = all { images' = images, answers' = answers }

  action replicaStays: bool = all {
    own' = own, taking' = taking, taken' = taken, state' = state, wants' = wants, spared' = spared,
  }

  /// The leader takes a newer image, in which a key changed.
  action image: bool = {
    nondet key = Keys.oneOf()
    nondet value = 0.to(2).oneOf()
    nondet parts = 1.to(Last - 1).powerset().oneOf()
    val holds = images[images.length() - 1].holds
    all {
      images.length() < MaxImages,
      images' = images.append({
        holds: holds.set(key, value),
        parts: parts,
      }),
      answers' = answers,
      replicaStays,
    }
  }

  /// The replica takes an image of its own meanwhile, of a state that the leader
  /// had too.
  action ownImage: bool = {
    nondet number = 1.to(images.length()).oneOf()
    val holds = images[number - 1].holds
    all {
      holds != own,
      own' = holds,
      taking' = taking,
      taken' = taken,
      state' = state,
      wants' = wants,
      spared' = spared,
      leaderStays,
    }
  }

  /// An offer of the image `number` arrives. The one that is on its way in goes
  /// on; a newer one comes in over the stage, in which only what lies up to
  /// some key stays; an older one starts a stage of its own. A chunk that the
  /// one before cut short does not count as there: the newer image may have all
  /// of it again.
  action offered(number: int, stays: int): bool = {
    val lanes = lanesOf(images[number - 1].parts)
    val gone = { after: stays, until: Last }
    val begun =
      if (number > taking.image) clearing(taking, gone)
      else Idle
    all {
      number > taken,
      number != taking.image,
      taking' = {
        image: number,
        stage: begun.stage,
        staged: begun.staged.filter(c => not(c.short)),
        lanes: lanes,
        named: Set(),
      },
      own' = own,
      taken' = taken,
      state' = state,
      wants' = wants,
      spared' = spared,
      leaderStays,
    }
  }

  /// The replica asks for what comes next in `lane`.
  action ask(lane: Span): bool = {
    val mine = first(own, lane)
    val named = if (mine.end == 0) Set() else Set(mine)
    val holds = inside(taking, lane).map(c => c.held).union(named.map(c => c.held))
    all {
      wants' = wants.union(Set({ image: taking.image, span: lane, holds: holds })),
      taking' = { ...taking, named: taking.named.union(named) },
      own' = own,
      taken' = taken,
      state' = state,
      spared' = spared,
      leaderStays,
    }
  }

  /// The replica reads what the stage has in `lane`, and names the first chunk
  /// of that: the others that it knows of stay, as the stage does.
  action name(lane: Span): bool = {
    val chunk = first(taking.stage, lane)
    all {
      chunk.end != 0,
      not(taking.staged.contains(allOf(chunk))),
      taking' = {
        ...taking,
        staged: taking.staged.filter(c => c.end != chunk.end).union(Set(allOf(chunk))),
      },
      own' = own,
      taken' = taken,
      state' = state,
      wants' = wants,
      spared' = spared,
      leaderStays,
    }
  }

  /// The replica starts again: what it put in its stage is there, and no more.
  action restarts: bool = all {
    taking.image != 0,
    taking' = { ...Idle, stage: taking.stage },
    own' = own,
    taken' = taken,
    state' = state,
    wants' = wants,
    spared' = spared,
    leaderStays,
  }

  /// What comes first in `span` of the leader's image, to a replica that has
  /// the chunks in `holds`.
  def comes(span: Span, holds: Set[Held]): Next = {
    val chunk = first(images[images.length() - 1].holds, span)
    if (chunk.end == 0) Nothing
    else if (holds.contains(chunk.held)) Known(chunk)
    else Full(chunk)
  }

  pure def endOf(it: Next): int = match it {
    | Full(chunk) => chunk.end
    | Known(chunk) => chunk.end
    | Nothing => 0
  }

  /// The leader's answer to `want`, of up to two chunks.
  def answersTo(want: Want): Set[Answer] = {
    val one = comes(want.span, want.holds)
    val rest = { ...want.span, after: endOf(one) }
    val more = if (one == Nothing or rest.after == rest.until) Set() else
      Set({ image: want.image, after: rest.after, next: comes(rest, want.holds) })
    more.union(Set({ image: want.image, after: want.span.after, next: one }))
  }

  /// The leader answers `want`, if it still has that image.
  action answer(want: Want): bool = all {
    want.image == images.length(),
    answers' = answers.union(answersTo(want)),
    images' = images,
    replicaStays,
  }

  /// The replica once `it` came in `lane`, or as it was if it does not have
  /// a chunk that the leader says it has: it starts again then.
  def going(lane: Span, it: Next): { taking: Taking, spares: Set[str] } = match it {
    | Nothing => { taking: past(clearing(taking, lane), lane, lane.until), spares: Set() }
    | Full(chunk) => {
        taking: past(filling(taking, chunk), lane, chunk.end),
        spares: Set(),
      }
    | Known(chunk) => {
        val there = inside(taking, lane)
          .filter(c => c.end == chunk.end and c.held == chunk.held)
        val mine = taking.named
          .filter(c => c.held == chunk.held and within(own, c.after, c.end) == c.held)
        if (there != Set()) {
          val gap = { after: lane.after, until: least(there.map(c => c.after)) }
          { taking: past(clearing(taking, gap), lane, chunk.end), spares: Set("stage") }
        } else if (mine != Set()) {
          taking: past(filling(taking, chunk), lane, chunk.end),
          spares: Set("own"),
        } else { taking: Idle, spares: Set() }
      }
  }

  /// An answer arrives. Late ones, and those of another image, change nothing.
  action arrives(answer: Answer): bool = {
    val lanes = taking.lanes.filter(l => l.after == answer.after)
    all {
      taking.image == answer.image,
      lanes != Set(),
      nondet lane = lanes.oneOf()
      val gone = going(lane, answer.next)
      val whole = gone.taking.image != 0 and gone.taking.lanes == Set()
      all {
        endOf(answer.next) <= lane.until,
        taking' = if (whole) Idle else gone.taking,
        taken' = if (whole) taking.image else taken,
        state' = if (whole) gone.taking.stage else state,
        spared' = spared.union(gone.spares),
      },
      own' = own,
      wants' = wants,
      leaderStays,
    }
  }

  action step: bool = any {
    image,
    ownImage,
    {
      nondet number = 1.to(images.length())
        .filter(n => n > taken and n != taking.image)
        .oneOf()
      nondet stays = 0.to(Last).oneOf()
      offered(number, stays)
    },
    {
      // The same again is the same message, which may come twice anyway.
      nondet lane = taking.lanes
        .filter(l => not(wants.exists(w => w.image == taking.image and w.span == l)))
        .oneOf()
      ask(lane)
    },
    {
      nondet lane = taking.lanes.oneOf()
      name(lane)
    },
    restarts,
    {
      nondet want = wants
        .filter(w => w.image == images.length() and not(answersTo(w).subseteq(answers)))
        .oneOf()
      answer(want)
    },
    {
      // The others change nothing.
      nondet answer = answers.filter(a => and {
        a.image == taking.image,
        taking.lanes.exists(l => l.after == a.after),
      }).oneOf()
      arrives(answer)
    },
  }

  // ------------------------------------------------------------------
  // Invariants
  // ------------------------------------------------------------------

  /// A state that a replica took is the leader's image.
  val whole = taken == 0 or state == images[taken - 1].holds

  /// What no lane holds is in the stage as in the image.
  val settled = taking.image == 0 or Keys.forall(k => or {
    taking.lanes.exists(l => l.after < k and k <= l.until),
    taking.stage.get(k) == images[taking.image - 1].holds.get(k),
  })

  /// The chunks that the replica says are in the stage are, or what is left of
  /// them.
  val noted = taking.staged.forall(c => and {
    within(taking.stage, c.after, c.end) == c.held.filter(p => p._1 > c.after),
    c.short or c.held.forall(p => p._1 > c.after),
  })

  val safety = and { whole, settled, noted }

  // ------------------------------------------------------------------
  // Witnesses
  // ------------------------------------------------------------------

  val noneTaken = taken == 0
  /// A newer image came in over an older one.
  val noneOver = not(taken > 0 and spared.contains("stage"))
  val noneOwn = not(taken > 0 and spared.contains("own"))

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  action begin(start: Image, parts: Set[int], before: Image): bool = all {
    images' = [{ holds: start, parts: parts }],
    own' = before,
    taking' = Idle,
    taken' = 0,
    state' = Empty,
    wants' = Set(),
    answers' = Set(),
    spared' = Set(),
  }

  action imaged(holds: Image, parts: Set[int]): bool = all {
    images' = images.append({ holds: holds, parts: parts }),
    answers' = answers,
    replicaStays,
  }

  /// The replica asks for what comes after a key.
  action asksAfter(after: int): bool =
    ask(taking.lanes.filter(l => l.after == after).fold({ after: 0, until: 0 }, (_, l) => l))

  /// The leader answers that.
  action answersAfter(after: int): bool = all {
    wants.exists(w => w.image == taking.image and w.span.after == after),
    answer(wants.filter(w => w.image == taking.image and w.span.after == after)
      .fold({ image: 0, span: { after: 0, until: 0 }, holds: Set() }, (_, w) => w)),
  }

  /// The answer comes.
  action arrivesAfter(after: int): bool =
    arrives(answers.filter(a => a.image == taking.image and a.after == after)
      .fold({ image: 0, after: 0, next: Nothing }, (_, a) => a))

  /// The replica asks for what comes after a key, and that comes.
  run fetch(after: int): bool = asksAfter(after).then(answersAfter(after)).then(arrivesAfter(after))
}

/// Five keys and three images.
module k5 {
  import images(Last = 5, MaxImages = 3).*

  pure def five(one: int, two: int, three: int, four: int, five: int): Image =
    Map(1 -> one, 2 -> two, 3 -> three, 4 -> four, 5 -> five)

  /// Spans come in in any order, and the state is the image once all did.
  run spansComeInAnyOrderTest =
    begin(five(1, 1, 0, 1, 1), Set(2), five(0, 2, 2, 0, 0))
      .then(offered(1, 0))
      .then(fetch(2))
      .then(fetch(0))
      .expect(taken == 0)
      .then(fetch(4))
      .expect(taken == 0)
      .then(arrivesAfter(1))
      .expect(taken == 1 and state == five(1, 1, 0, 1, 1) and safety)

  /// A newer image comes in over an older one: what did not change stays, by
  /// its hash alone, and keys that are gone go.
  run aNewerImageComesInOverTheStageTest =
    begin(five(1, 2, 1, 2, 3), Set(), five(0, 0, 0, 0, 0))
      .then(offered(1, 0))
      .then(fetch(0))
      .then(arrivesAfter(1))
      .expect(taking.stage == five(1, 2, 1, 0, 0))
      .then(imaged(five(0, 2, 1, 2, 1), Set()))
      .then(offered(2, 5))
      .expect(taking.stage == five(1, 2, 1, 0, 0) and safety)
      .then(fetch(0))
      .expect(taking.stage == five(0, 2, 1, 0, 0) and safety)
      .then(fetch(3))
      .expect(taken == 2 and state == five(0, 2, 1, 2, 1) and safety)

  /// The stage has a chunk of the newer image, after a key that is gone.
  run aKeyThatIsGoneBeforeAKnownChunkGoesTest =
    begin(five(1, 2, 1, 0, 0), Set(1), five(0, 0, 0, 0, 0))
      .then(offered(1, 0))
      .then(fetch(0))
      .then(fetch(1))
      .expect(taking.staged.size() == 2)
      .then(imaged(five(0, 2, 1, 0, 0), Set()))
      .then(offered(2, 3))
      .then(fetch(0))
      .expect(taking.stage == five(0, 2, 1, 0, 0) and spared == Set("stage") and safety)
      .then(fetch(3))
      .expect(taken == 2 and state == five(0, 2, 1, 0, 0) and safety)

  /// The replica reads its own image rather than fetch what it has.
  run whatTheReplicaHasIsNotSentTest =
    begin(five(2, 1, 2, 2, 2), Set(), five(2, 1, 1, 0, 0))
      .then(offered(1, 0))
      .then(fetch(0))
      .expect(spared == Set("own") and taking.stage == five(2, 1, 0, 0, 0) and safety)

  /// Its own image changed since it named a chunk of it: the image starts
  /// again.
  run aChunkThatIsNoMoreStartsTheImageAgainTest =
    begin(five(2, 1, 0, 0, 0), Set(), five(2, 1, 0, 0, 0))
      .then(offered(1, 0))
      .then(asksAfter(0))
      .then(answersAfter(0))
      .then(all {
        own' = five(2, 3, 0, 0, 0),
        taking' = taking, taken' = taken, state' = state, wants' = wants, spared' = spared,
        leaderStays,
      })
      .then(arrivesAfter(0))
      .expect(taking == Idle and safety)

  /// Of a chunk that another took the place of in part, the rest is in the stage.
  run aChunkThatAnotherLiesOverIsCutShortTest =
    begin(five(2, 1, 0, 0, 0), Set(), five(0, 0, 0, 0, 0))
      .then(offered(1, 0))
      .then(fetch(0))
      .then(imaged(five(1, 1, 0, 0, 0), Set()))
      .then(offered(2, 5))
      .then(fetch(0))
      .expect(taking.staged == Set(
        { after: 0, end: 1, held: Set((1, 1)), short: false },
        { after: 1, end: 2, held: Set((1, 2), (2, 1)), short: true },
      ) and safety)

  /// One image cuts a chunk of the one before short, and the next has all of it
  /// again.
  run aChunkThatWasCutShortIsFetchedAgainTest =
    begin(five(2, 1, 1, 0, 0), Set(), five(0, 0, 0, 0, 0))
      .then(offered(1, 0))
      .then(fetch(0))
      .then(imaged(five(2, 1, 1, 0, 0), Set(1)))
      .then(offered(2, 5))
      .then(fetch(0))
      .then(imaged(five(2, 1, 1, 0, 0), Set()))
      .then(offered(3, 5))
      .then(fetch(0))
      .expect(taking.stage == five(2, 1, 0, 0, 0) and safety)

  /// The image has a chunk that the stage has, and a key before it that came in
  /// since the leader said so.
  run aChunkThatTheLeaderSaidIsThereStaysTest =
    begin(five(0, 2, 1, 0, 0), Set(), five(0, 0, 0, 0, 0))
      .then(offered(1, 0))
      .then(fetch(0))
      .then(imaged(five(1, 2, 1, 0, 0), Set()))
      .then(offered(2, 5))
      .then(fetch(0))
      .then(arrivesAfter(1))
      .expect(taking.stage == five(1, 2, 1, 0, 0) and spared == Set("stage") and safety)

  /// A replica that started again names what its stage has, and fetches the
  /// rest.
  run whatTheStageHadAtAStartIsNotSentTest =
    begin(five(2, 1, 2, 1, 1), Set(), five(0, 0, 0, 0, 0))
      .then(offered(1, 0))
      .then(fetch(0))
      .then(restarts)
      .then(offered(1, 5))
      .then(name({ after: 0, until: 5 }))
      .then(fetch(0))
      .expect(spared == Set("stage") and taking.stage == five(2, 1, 0, 0, 0) and safety)

  /// To name what the stage has takes nothing from the chunks that are there,
  /// where they overlap.
  run aNamedChunkTakesNothingFromAnotherTest =
    begin(five(0, 2, 2, 1, 0), Set(1), five(0, 0, 0, 0, 0))
      .then(offered(1, 0))
      .then(fetch(1))
      .then(imaged(five(0, 2, 2, 1, 0), Set(3)))
      .then(offered(2, 5))
      .then(name({ after: 0, until: 3 }))
      .expect(taking.staged == Set(
        { after: 0, end: 3, held: Set((2, 2), (3, 2)), short: false },
        { after: 1, end: 4, held: Set((2, 2), (3, 2), (4, 1)), short: false },
      ) and safety)

  /// An answer about an image that the replica left changes nothing.
  run anAnswerAboutAnOlderImageTest =
    begin(five(1, 1, 0, 0, 0), Set(), five(0, 0, 0, 0, 0))
      .then(offered(1, 0))
      .then(asksAfter(0))
      .then(answersAfter(0))
      .then(imaged(five(2, 1, 0, 0, 0), Set()))
      .then(offered(2, 5))
      .then(arrives({ image: 1, after: 0, next: Full(first(images[0].holds, { after: 0, until: 5 })) }))
      .fail()

  /// What comes twice changes nothing.
  run anAnswerThatComesTwiceTest =
    begin(five(1, 2, 2, 2, 1), Set(), five(0, 0, 0, 0, 0))
      .then(offered(1, 0))
      .then(fetch(0))
      .then(arrivesAfter(0))
      .fail()

  /// An image that ends before the older one did leaves nothing of that behind.
  run nothingIsLeftPastTheEndTest =
    begin(five(1, 1, 1, 1, 0), Set(), five(0, 0, 0, 0, 0))
      .then(offered(1, 0))
      .then(fetch(0))
      .then(arrivesAfter(1))
      .then(imaged(five(1, 0, 0, 0, 0), Set()))
      .then(offered(2, 5))
      .then(fetch(0))
      .then(arrivesAfter(1))
      .expect(taken == 2 and state == five(1, 0, 0, 0, 0) and safety)
}

/// Four keys: random runs get further.
module k4 {
  import images(Last = 4, MaxImages = 3).*
}
