// -*- mode: Bluespec; -*-

/// What a model writes for an app of a `bft` shard: worked out by several of
/// its committee, and taken once `F + 1` of them came to the same, bit for bit.
///
/// A request has one right answer: the model, the text, and the random value
/// that picks among likely words are in the ledger, and each step of the
/// calculation is fixed to the last bit. One member writes the answer, and
/// others work it out again as it comes. What a member comes to is its result:
/// the answer, and a proof of work, a hash of every number that the model kept
/// on the way. The proof is salted with the request and the committee, so none
/// is of use for another.
///
/// - A member says in the ledger what it came to, but hidden: a hash of the
///   result and the member's own number. Only who has the same result can tell
///   that it does, and a copy counts for nobody.
/// - A member that finds `F + 1` hidden ones of its own result in the ledger,
///   its own among them, shows the result there.
/// - A result shown is taken if `F + 1` members of the committee hid it before.
///   One of them is honest, and worked it out. All who read the ledger see that
///   at the same place. Else it changes nothing.
/// - Once a new committee takes over, what the old one hid counts no more, and
///   its members work the answer out anew. So too in each half of a split.
/// - If none is taken by the deadline, by the clock of the ledger, the app is
///   told that there is no answer.
///
/// Hashes are perfect here. How the members agree on the ledger is in `dag`,
/// and how the random value is made in `beacon`. Here it is kept as what it says
/// so far, which each entry changes in the same way for all who read it, and a
/// committee differs from the next in its number alone.
module recount {
  const Members: Set[int]
  /// The members that lie. They tell each other all that they know.
  const Liars: Set[int]
  const F: int
  /// How many committees there are, one after the other.
  const Committees: int

  pure val Honest = Members.exclude(Liars)

  /// What the model writes, or something else.
  type Answer = Right | Wrong

  /// An answer and the proof of the work on it by one of `committee`.
  type Result = { answer: Answer, committee: int }

  /// The hash of a result with the number of the member that hid it.
  type Hidden = { result: Result, by: int }

  type Entry =
    // `member` wrote this hash.
    | Hides({ member: int, hidden: Hidden })
    | Shows(Result)
    // The next committee takes over.
    | Changed
    // The ledger's clock passed the deadline.
    | Late

  /// What the app is told.
  type Told = Waits | Takes(Answer) | None

  /// What the ledger says, read from its start.
  type Reading = {
    committee: int,
    hidden: Set[{ member: int, hidden: Hidden }],
    told: Told,
    // Whose hashes the result taken had.
    by: Set[int],
  }

  /// What the ledger says so far.
  var now: Reading
  /// The results that each member knows. A liar knows what any liar does.
  var knows: int -> Set[Result]
  /// Who hid a result of the committee without knowing it.
  var blind: Set[{ member: int, hidden: Hidden }]

  // ------------------------------------------------------------------
  // What the ledger says
  // ------------------------------------------------------------------

  pure val Blank: Reading = { committee: 1, hidden: Set(), told: Waits, by: Set() }

  /// Who hid `result`.
  pure def hiding(reading: Reading, result: Result): Set[int] =
    reading.hidden
      .filter(h => h.hidden == { result: result, by: h.member })
      .map(h => h.member)

  pure def read(reading: Reading, entry: Entry): Reading =
    if (reading.told != Waits) reading
    else match entry {
      | Hides(h) => { ...reading, hidden: reading.hidden.union(Set(h)) }
      | Shows(result) =>
        val by = hiding(reading, result)
        if (by.size() >= F + 1)
          { ...reading, told: Takes(result.answer), by: by }
        else reading
      | Changed => { ...reading, committee: reading.committee + 1, hidden: Set() }
      | Late => { ...reading, told: None }
    }

  // ------------------------------------------------------------------
  // Steps
  // ------------------------------------------------------------------

  action init = all {
    now' = Blank,
    knows' = Members.mapBy(_ => Set()),
    blind' = Set(),
  }

  action write(entry: Entry): bool = all {
    now.told == Waits,
    now' = read(now, entry),
  }

  /// All that learn what `member` does.
  pure def told(member: int): Set[int] = if (Liars.contains(member)) Liars else Set(member)

  pure def learn(
    known: int -> Set[Result], members: Set[int], result: Result
  ): int -> Set[Result] =
    members.fold(known, (all_, member) => all_.setBy(member, before => before.union(Set(result))))

  /// `member` works the answer out, whatever the one that writes it says: who
  /// finds a wrong word goes on alone from there.
  action work(member: int): bool = {
    val result = { answer: Right, committee: now.committee }
    all {
      not(knows.get(member).contains(result)),
      knows' = knows.learn(told(member), result),
      now' = now,
      blind' = blind,
    }
  }

  /// A liar makes up a result.
  action makeUp(member: int): bool = all {
    Liars.contains(member),
    knows' = knows.learn(Liars, { answer: Wrong, committee: now.committee }),
    now' = now,
    blind' = blind,
  }

  /// An honest `member` hides what it came to, once.
  action hide(member: int, result: Result): bool = {
    val entry = { member: member, hidden: { result: result, by: member } }
    all {
      knows.get(member).contains(result),
      result.answer == Right,
      result.committee == now.committee,
      not(now.hidden.contains(entry)),
      write(Hides(entry)),
      knows' = knows,
      blind' = blind,
    }
  }

  /// A liar writes a hash: its own of a result that it knows, or a copy. Any
  /// other counts for nobody.
  action copy(member: int, hidden: Hidden): bool = {
    val entry = { member: member, hidden: hidden }
    val blindly = not(knows.get(member).contains(hidden.result))
    all {
      Liars.contains(member),
      (not(blindly) and hidden.by == member) or now.hidden.exists(h => h.hidden == hidden),
      not(now.hidden.contains(entry)),
      write(Hides(entry)),
      blind' = if (blindly) blind.union(Set(entry)) else blind,
      knows' = knows,
    }
  }

  /// `member` shows a result: an honest one only when it will be taken, as far
  /// as it can tell. Then all know it.
  action show(member: int, result: Result): bool = all {
    knows.get(member).contains(result),
    Honest.contains(member) implies now.hiding(result).size() >= F + 1,
    write(Shows(result)),
    knows' = knows.learn(Members, result),
    blind' = blind,
  }

  /// What an honest member wrote for the committee before gets its place only
  /// now, after the change.
  action straggle(member: int, result: Result): bool = all {
    Honest.contains(member),
    knows.get(member).contains(result),
    result.committee < now.committee,
    write(Shows(result)),
    knows' = knows.learn(Members, result),
    blind' = blind,
  }

  action change: bool = all {
    now.committee < Committees,
    write(Changed),
    knows' = knows,
    blind' = blind,
  }

  action expire: bool = all { write(Late), knows' = knows, blind' = blind }

  pure val Results =
    tuples(Set(Right, Wrong), 1.to(Committees)).map(((answer, committee)) =>
      { answer: answer, committee: committee })

  action step = any {
    { nondet member = Members.oneOf() work(member) },
    { nondet member = Liars.oneOf() makeUp(member) },
    {
      nondet member = Honest.oneOf()
      hide(member, { answer: Right, committee: now.committee })
    },
    {
      nondet member = Liars.oneOf()
      nondet result = Results.oneOf()
      copy(member, { result: result, by: member })
    },
    {
      nondet member = Liars.oneOf()
      nondet copied = now.hidden.oneOf()
      copy(member, copied.hidden)
    },
    {
      nondet member = Members.oneOf()
      nondet result = Results.oneOf()
      show(member, result)
    },
    {
      nondet member = Honest.oneOf()
      nondet result = Results.oneOf()
      straggle(member, result)
    },
    change,
    expire,
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// An app is told what the model writes, or nothing.
  val right = now.told != Takes(Wrong)

  /// Each hash that an answer was taken by is of one who knew the result as it
  /// wrote it: nobody can count as having checked an answer by a copy.
  val earned = now.by.forall(member => not(blind.contains({
    member: member,
    hidden: { result: { answer: Right, committee: now.committee }, by: member },
  })))

  /// Once `F + 1` honest members hid what they came to, any of them has it
  /// taken, whatever the liars wrote.
  val settles = {
    val result = { answer: Right, committee: now.committee }
    val honest = now.hiding(result).intersect(Honest)
    and { now.told == Waits, honest.size() >= F + 1 } implies
      read(now, Shows(result)).told == Takes(Right)
  }

  val safety = all { right, earned, settles }

  // Witnesses: each is false in some run.

  /// No answer was taken.
  val taken = now.told != Takes(Right)
  /// No answer was taken of a later committee.
  val later = taken or now.committee == 1
  /// No liar's hash was among those that an answer was taken by.
  val helped = now.by.intersect(Liars) == Set()

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  pure def rightOf(committee: int): Result = { answer: Right, committee: committee }
  pure def wrongOf(committee: int): Result = { answer: Wrong, committee: committee }

  run works(member: int, committee: int): bool =
    work(member).then(hide(member, rightOf(committee)))

  /// One writes, one checks: that is enough.
  run takenTest =
    init.then(works(1, 1)).then(works(2, 1))
      .then(show(1, rightOf(1)))
      .expect(safety and not(taken))

  /// One alone is not, and does not show what it has.
  run aloneTest = init.then(works(1, 1)).then(show(1, rightOf(1)).fail())

  /// A liar that copies the hash of another has no part in it.
  run copiedTest =
    init.then(works(1, 1))
      .then(copy(4, { result: rightOf(1), by: 1 }))
      .then(work(4))
      .then(show(4, rightOf(1)))
      .expect(taken and safety)
      .then(hide(2, rightOf(1)))
      .then(show(2, rightOf(1)))
      .expect(not(taken) and helped and safety)

  /// Liars cannot have their own answer taken.
  run madeUpTest =
    init.then(makeUp(4))
      .then(copy(4, { result: wrongOf(1), by: 4 }))
      .then(show(4, wrongOf(1)))
      .expect(taken and safety)
      .then(hide(1, wrongOf(1)).fail())

  /// A liar that checked counts like any other.
  run helpedTest =
    init.then(works(1, 1)).then(work(4))
      .then(copy(4, { result: rightOf(1), by: 4 }))
      .then(show(1, rightOf(1)))
      .expect(not(taken) and not(helped) and safety)

  /// What the committee before came to, shown late, neither counts nor tells
  /// the next what to hide.
  run changedTest =
    init.then(works(1, 1)).then(works(2, 1))
      .then(change)
      .then(straggle(1, rightOf(1)))
      .expect(taken and safety)
      .then(copy(4, { result: rightOf(1), by: 4 }))
      .then(works(3, 2))
      .then(show(3, rightOf(2)).fail())
  run laterTest =
    init.then(works(1, 1)).then(change)
      .then(works(1, 2)).then(works(3, 2))
      .then(show(3, rightOf(2)))
      .expect(not(later) and safety)

  /// Nothing is taken after the deadline.
  run lateTest =
    init.then(works(1, 1)).then(works(2, 1)).then(expire)
      .then(show(1, rightOf(1)).fail())

  run anythingTest = init.then(20.reps(_ => step)).expect(safety)
}

module n4f1 {
  import recount(Members = Set(1, 2, 3, 4), Liars = Set(4), F = 1, Committees = 2).*
}

module n7f2 {
  import recount(
    Members = Set(1, 2, 3, 4, 5, 6, 7), Liars = Set(6, 7), F = 2, Committees = 2
  ).*
}
