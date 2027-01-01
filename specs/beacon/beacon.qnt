// -*- mode: Bluespec; -*-

/// The random values of a `bft` shard: made by its committee, known to nobody
/// before the calls that use them have their place in the ledger, and the
/// same for every member.
///
/// Members deal secrets ahead of time, many at once. A dealer cuts each
/// secret into shares, of which any `F + 1` make it, gives one to each member,
/// and puts one hash over all of them, the root, in the ledger. A member that
/// checked its shares against the root says so in the ledger. From the ledger
/// alone, all then follow the same rules:
///
/// - A dealing is held once `2F + 1` members said so: `F + 1` of them are
///   honest, and can open it whatever the others do.
/// - The first `F + 1` dealings held make a batch. One of the dealers is
///   honest, and tells nobody its secrets.
/// - A block that asks for a value takes the next place of the batch as it
///   gets its own place in the ledger, whatever its calls come to. One that
///   finds no batch gets none: its calls fail, and are made again.
/// - An honest member shows its shares of a place once a block has taken it.
/// - Whoever has `F + 1` shares of a secret makes all the others from it, and
///   the root. If that is not the root in the ledger, the dealer lied, and its
///   secret counts as none, for everyone.
/// - A ledger that goes on apart from another, as each half of a split does and
///   a shard restored to an earlier moment, starts with a cut: no dealing from
///   before it makes a value after it.
///
/// The value of a block is a hash of the secrets at its place. What a call
/// draws is made of that value and the call's own number, by each member, so a
/// block waits once however much its calls draw.
///
/// Hashes are perfect here: a secret is known to whoever dealt it or has
/// `F + 1` of its shares, and to nobody else. How the members agree on the
/// ledger is in `dag`; here a ledger is a list that only grows, of which each
/// member has seen some beginning.
module beacon {
  const Members: Set[int]
  /// The members that lie. The others follow the rules.
  const Liars: Set[int]
  const F: int
  /// The places in a batch.
  const Places: int
  /// The most entries of a ledger, and the most ledgers.
  const Most: int
  const Ledgers: int

  pure val Honest = Members.exclude(Liars)

  /// The dealing of a member, for a batch of a ledger: the first ledger that
  /// it was in, the cuts before it there, and the batch since the last.
  type Dealing = { ledger: int, cut: int, batch: int, dealer: int }

  type Entry =
    // A dealing's root. It is crooked if its shares do not all fit one
    // secret, which nobody can tell from fewer than `F + 1` of them.
    | Dealt({ dealing: Dealing, crooked: bool })
    // `member` says that it holds its shares of `dealing`.
    | Held({ dealing: Dealing, member: int })
    // A block of calls, which asks for a value or not.
    | Block(bool)
    // What comes after goes on apart from another ledger.
    | Cut

  /// A share of the secret at `place` that `member` shows. One that does not
  /// go with the root is forged.
  type Share = { dealing: Dealing, place: int, member: int, forged: bool }

  /// What a dealer's secret at a place counts for: itself, or none. A member
  /// that did not check would have what some shares happen to make.
  type Part = Secret | Nothing | Made(Set[Share])

  /// What a ledger says, read from its start.
  type Reading = {
    // The cuts so far.
    cuts: int,
    // Every dealing since the last cut, and whether it is crooked.
    dealt: Set[{ dealing: Dealing, crooked: bool }],
    // Who holds which of them.
    held: Set[{ dealing: Dealing, member: int }],
    // The dealings of each batch since then, and those of the next so far.
    batches: List[Set[Dealing]],
    next: Set[Dealing],
    // The places taken since then.
    taken: int,
    // Of each block, in order, the dealings and the place of its value.
    values: List[{ from: Set[Dealing], place: int }],
  }

  /// What each ledger holds.
  var ledgers: int -> List[Entry]
  /// How many of its entries each honest member has seen.
  var seen: { member: int, ledger: int } -> int
  /// Who has the shares of a dealing that its dealer gives them.
  var given: Set[{ dealing: Dealing, member: int }]
  /// The shares that were shown.
  var shown: Set[Share]
  /// What the liars could tell of a value before the block that has it got
  /// its place: whether that ever was.
  var foreseen: bool

  // ------------------------------------------------------------------
  // What a ledger says
  // ------------------------------------------------------------------

  pure val Blank: Reading = {
    cuts: 0, dealt: Set(), held: Set(), batches: [], next: Set(), taken: 0, values: [],
  }

  pure def holders(reading: Reading, dealing: Dealing): Set[int] =
    reading.held.filter(h => h.dealing == dealing).map(h => h.member)

  /// The value of a block that asks for one now.
  pure def due(reading: Reading): { from: Set[Dealing], place: int } = {
    val batch = reading.taken / Places
    if (batch < reading.batches.length())
      { from: reading.batches[batch], place: reading.taken % Places }
    else
      { from: Set(), place: 0 }
  }

  pure def read(reading: Reading, entry: Entry): Reading =
    match entry {
      | Dealt(d) =>
        val again = reading.dealt.exists(other => other.dealing == d.dealing)
        val current = and {
          d.dealing.cut == reading.cuts,
          d.dealing.batch == reading.batches.length(),
        }
        if (current and not(again)) { ...reading, dealt: reading.dealt.union(Set(d)) }
        else reading
      | Held(h) =>
        if (not(reading.dealt.exists(d => d.dealing == h.dealing))) reading
        else {
          val now = { ...reading, held: reading.held.union(Set(h)) }
          val ready = and {
            h.dealing.batch == reading.batches.length(),
            holders(now, h.dealing).size() >= 2 * F + 1,
          }
          val coming = if (ready) reading.next.union(Set(h.dealing)) else reading.next
          if (coming.size() >= F + 1)
            { ...now, batches: reading.batches.append(coming), next: Set() }
          else
            { ...now, next: coming }
        }
      | Block(asks) =>
        val value = if (asks) due(reading) else { from: Set(), place: 0 }
        val takes = value.from != Set()
        {
          ...reading,
          taken: if (takes) reading.taken + 1 else reading.taken,
          values: reading.values.append(value),
        }
      | Cut => { ...Blank, cuts: reading.cuts + 1, values: reading.values }
    }

  pure def reading(entries: List[Entry]): Reading =
    entries.foldl(Blank, (sofar, entry) => read(sofar, entry))

  /// What `member` has seen of `ledger`, as it reads it.
  def view(member: int, ledger: int): Reading =
    reading(ledgers.get(ledger).slice(0, seen.get({ member: member, ledger: ledger })))

  // ------------------------------------------------------------------
  // Shares
  // ------------------------------------------------------------------

  /// The shares shown of a secret, as a member keeps them: those that go with
  /// the root.
  def showing(dealing: Dealing, place: int): Set[Share] =
    shown.filter(s => s.dealing == dealing and s.place == place).filter(s => not(s.forged))

  def isCrooked(dealing: Dealing): bool =
    ledgers.keys().exists(l => reading(ledgers.get(l)).dealt.exists(d => d.dealing == dealing and d.crooked))

  /// What a secret of `dealing` counts for, for one who makes it of `some`
  /// shares, and all the others from it: none, unless they go with the root.
  def made(dealing: Dealing, some: Set[Share]): Part =
    if (some.exists(s => s.forged)) Nothing
    else if (isCrooked(dealing)) Nothing
    else Secret

  /// All that a value may come to, as members have the shares of some.
  def comesTo(value: { from: Set[Dealing], place: int }): Set[Set[(Dealing, Part)]] = {
    val each = value.from.map(dealing => {
      val enough = showing(dealing, value.place).powerset().filter(some => some.size() == F + 1)
      enough.map(some => (dealing, made(dealing, some)))
    })
    if (each.contains(Set())) Set()
    else each.flatten().powerset().filter(parts => and {
      parts.size() == value.from.size(),
      parts.map(part => part._1) == value.from,
    })
  }

  /// Whether the liars can work out the secret at `place` of `dealing`.
  def isKnown(dealing: Dealing, place: int): bool = or {
    Liars.contains(dealing.dealer),
    showing(dealing, place).map(s => s.member).union(Liars).size() >= F + 1,
  }

  // ------------------------------------------------------------------
  // Steps
  // ------------------------------------------------------------------

  action init = all {
    ledgers' = Map(1 -> []),
    seen' = Honest.map(member => { member: member, ledger: 1 }).mapBy(_ => 0),
    given' = Set(),
    shown' = Set(),
    foreseen' = false,
  }

  action write(ledger: int, entry: Entry): bool = all {
    ledgers.get(ledger).length() < Most,
    ledgers' = ledgers.setBy(ledger, entries => entries.append(entry)),
    seen' = seen,
  }

  /// `dealer` deals for the next batch of `ledger`. A liar's shares may fit no
  /// one secret.
  action deal(ledger: int, dealer: int, crooked: bool): bool = {
    val now = reading(ledgers.get(ledger))
    val dealing = {
      ledger: ledger, cut: now.cuts, batch: now.batches.length(), dealer: dealer,
    }
    all {
      crooked implies Liars.contains(dealer),
      not(now.dealt.exists(d => d.dealing == dealing)),
      // One batch ahead of the one in use is enough.
      now.batches.length() <= now.taken / Places + 1,
      write(ledger, Dealt({ dealing: dealing, crooked: crooked })),
      given' = given,
      shown' = shown,
      foreseen' = foreseen,
    }
  }

  /// `member` gets its shares of `dealing`, which go with the root. A liar may
  /// give them to some alone.
  action give(dealing: Dealing, member: int): bool = all {
    not(given.contains({ dealing: dealing, member: member })),
    given' = given.union(Set({ dealing: dealing, member: member })),
    ledgers' = ledgers,
    seen' = seen,
    shown' = shown,
    foreseen' = foreseen,
  }

  /// `member` says it holds its shares of `dealing`: once it does, if it is
  /// honest.
  action hold(ledger: int, dealing: Dealing, member: int): bool = {
    val now = reading(ledgers.get(ledger))
    all {
      now.dealt.exists(d => d.dealing == dealing),
      not(now.held.contains({ dealing: dealing, member: member })),
      Honest.contains(member) implies given.contains({ dealing: dealing, member: member }),
      write(ledger, Held({ dealing: dealing, member: member })),
      given' = given,
      shown' = shown,
      foreseen' = foreseen,
    }
  }

  /// A block gets its place in `ledger`.
  action place(ledger: int, asks: bool): bool = {
    val value = due(reading(ledgers.get(ledger)))
    val known = value.from.forall(dealing => isKnown(dealing, value.place))
    all {
      write(ledger, Block(asks)),
      foreseen' = or { foreseen, asks and value.from != Set() and known },
      given' = given,
      shown' = shown,
    }
  }

  /// `member` hears of the next entry of `ledger`.
  action hear(member: int, ledger: int): bool = {
    val at = { member: member, ledger: ledger }
    all {
      seen.get(at) < ledgers.get(ledger).length(),
      seen' = seen.setBy(at, before => before + 1),
      ledgers' = ledgers,
      given' = given,
      shown' = shown,
      foreseen' = foreseen,
    }
  }

  /// An honest `member` shows its shares of `value`, which a block it saw has.
  action show(member: int, ledger: int, value: { from: Set[Dealing], place: int }): bool = {
    val mine = value.from
      .filter(dealing => given.contains({ dealing: dealing, member: member }))
      .map(dealing => { dealing: dealing, place: value.place, member: member, forged: false })
    all {
      view(member, ledger).values.indices().exists(i => view(member, ledger).values[i] == value),
      not(mine.subseteq(shown)),
      shown' = shown.union(mine),
      ledgers' = ledgers,
      seen' = seen,
      given' = given,
      foreseen' = foreseen,
    }
  }

  /// A liar shows a share, whenever it likes: its own, or one it made up.
  action lie(share: Share): bool = all {
    not(share.forged) implies given.contains({ dealing: share.dealing, member: share.member }),
    not(shown.contains(share)),
    shown' = shown.union(Set(share)),
    ledgers' = ledgers,
    seen' = seen,
    given' = given,
    foreseen' = foreseen,
  }

  /// A new ledger goes on from the first `count` entries of `ledger`: the half
  /// of a split, or the shard as it was then.
  action part(ledger: int, count: int): bool = {
    val id = ledgers.keys().size() + 1
    val start = ledgers.get(ledger).slice(0, count).append(Cut)
    all {
      id <= Ledgers,
      ledgers' = ledgers.put(id, start),
      // Its members had all of it when it started.
      seen' = Honest.fold(seen, (all_, member) => all_.put({ member: member, ledger: id }, start.length())),
      given' = given,
      shown' = shown,
      foreseen' = foreseen,
    }
  }

  /// A step of the dealers and holders of `ledger`, which says `now`: only
  /// those that change something.
  action supply(ledger: int, now: Reading): bool = {
    val current = now.dealt.map(d => d.dealing)
      .filter(dealing => dealing.batch == now.batches.length())
    val lacking = tuples(current, Members)
      .map(pair => { dealing: pair._1, member: pair._2 })
      .filter(h => not(now.held.contains(h)))
    val ungiven = lacking.filter(h => not(given.contains(h)))
    val ready = lacking.filter(h => given.contains(h) or Liars.contains(h.member))
    any {
      nondet dealer = Members.oneOf()
      nondet crooked = Set(true, false).oneOf()
      deal(ledger, dealer, crooked),
      all { ungiven != Set(), { nondet h = ungiven.oneOf() give(h.dealing, h.member) } },
      all { ready != Set(), { nondet h = ready.oneOf() hold(ledger, h.dealing, h.member) } },
    }
  }

  action step = {
    nondet ledger = ledgers.keys().oneOf()
    val now = reading(ledgers.get(ledger))
    any {
      supply(ledger, now),
      { nondet asks = Set(true, false).oneOf() place(ledger, asks) },
      {
        nondet member = Honest.oneOf()
        val seen_ = view(member, ledger).values.foldl(Set(), (all_, value) => all_.union(Set(value)))
        any {
          hear(member, ledger),
          all { seen_ != Set(), { nondet value = seen_.oneOf() show(member, ledger, value) } },
        }
      },
      {
        val mine = given.filter(h => Liars.contains(h.member))
        all {
          mine != Set(),
          {
            nondet h = mine.oneOf()
            nondet at = 0.to(Places - 1).oneOf()
            nondet forged = Set(true, false).oneOf()
            lie({ dealing: h.dealing, place: at, member: h.member, forged: forged })
          },
        }
      },
      {
        nondet count = 0.to(ledgers.get(ledger).length()).oneOf()
        part(ledger, count)
      },
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Every value that a block of some ledger has.
  def values: Set[{ from: Set[Dealing], place: int }] =
    ledgers.keys().map(l => {
      val all_ = reading(ledgers.get(l)).values
      all_.indices().map(i => all_[i])
    }).flatten().filter(value => value.from != Set())

  //= docs/apps.md#draw-random-values
  //# No `f` members can know it earlier, or choose it.
  /// No one could tell a value before its block had its place.
  val unforeseen = not(foreseen)

  //= docs/apps.md#draw-random-values
  //# No `f` members can know it earlier, or choose it.
  /// Whoever opens a value finds the same, whoever's shares they have.
  val agreed = values.forall(value => comesTo(value).size() <= 1)

  /// Honest members can open every value a block has, though every liar is
  /// silent.
  val opens = values.forall(value => value.from.forall(dealing =>
    Honest.filter(member => given.contains({ dealing: dealing, member: member })).size() >= F + 1))

  val safety = all { unforeseen, agreed, opens }

  // Witnesses: each is false in some run.

  /// No value was opened.
  val opened = values.forall(value => comesTo(value) == Set())
  /// No liar's crooked dealing was in a value that was opened.
  val lied = values.forall(value => or {
    comesTo(value) == Set(),
    not(value.from.exists(dealing => isCrooked(dealing))),
  })
  /// No ledger that went on from another has a value of its own.
  val apart = values.forall(value => value.from.forall(dealing => dealing.cut == 0))

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  pure def dealingOf(ledger: int, cut: int, batch: int, dealer: int): Dealing =
    { ledger: ledger, cut: cut, batch: batch, dealer: dealer }

  /// `dealing` is dealt and held by `members`.
  run deals(ledger: int, dealing: Dealing, crooked: bool, members: List[int]): bool =
    deal(ledger, dealing.dealer, crooked)
      .then(members.length().reps(i => give(dealing, members[i])))
      .then(members.length().reps(i => hold(ledger, dealing, members[i])))

  /// The dealings of 1 and of the liar, 4, make the first batch.
  run batchRun =
    init
      .then(deals(1, dealingOf(1, 0, 0, 1), false, [1, 2, 3]))
      .then(deals(1, dealingOf(1, 0, 0, 4), true, [1, 2, 4]))

  pure def firstValue(place: int): { from: Set[Dealing], place: int } =
    { from: Set(dealingOf(1, 0, 0, 1), dealingOf(1, 0, 0, 4)), place: place }

  action catchUp(member: int, ledger: int): bool = all {
    seen' = seen.set({ member: member, ledger: ledger }, ledgers.get(ledger).length()),
    ledgers' = ledgers,
    given' = given,
    shown' = shown,
    foreseen' = foreseen,
  }

  /// Where [`batchRun`] ends, for random runs to start from: few come to a
  /// batch on their own.
  action dealt: bool = {
    val honest = dealingOf(1, 0, 0, 1)
    val crooked = dealingOf(1, 0, 0, 4)
    val holding = [
      { dealing: honest, member: 1 }, { dealing: honest, member: 2 },
      { dealing: honest, member: 3 }, { dealing: crooked, member: 1 },
      { dealing: crooked, member: 2 }, { dealing: crooked, member: 4 },
    ]
    val roots = [
      Dealt({ dealing: honest, crooked: false }), Dealt({ dealing: crooked, crooked: true }),
    ]
    all {
      ledgers' = Map(1 -> holding.foldl(roots, (sofar, h) => sofar.append(Held(h)))),
      seen' = Honest.map(member => { member: member, ledger: 1 }).mapBy(_ => 8),
      given' = holding.foldl(Set(), (sofar, h) => sofar.union(Set(h))),
      shown' = Set(),
      foreseen' = false,
    }
  }

  run dealtTest = dealt.expect(safety and reading(ledgers.get(1)).batches.length() == 1)

  /// A block's value opens with the shares of two, and with more comes to the
  /// same, though the liar's shares fit no one secret.
  run openTest =
    batchRun
      .then(place(1, true))
      .expect(values == Set(firstValue(0)) and opened)
      .then(catchUp(1, 1))
      .then(show(1, 1, firstValue(0)))
      .expect(opened)
      .then(catchUp(2, 1))
      .then(show(2, 1, firstValue(0)))
      .expect(not(opened) and not(lied) and safety)
      .then(lie({ dealing: dealingOf(1, 0, 0, 1), place: 0, member: 4, forged: true }))
      .then(lie({ dealing: dealingOf(1, 0, 0, 4), place: 0, member: 4, forged: false }))
      .expect(safety)

  /// The next block has a value of its own, which the first tells nothing of.
  run nextTest =
    batchRun
      .then(place(1, true))
      .then(catchUp(1, 1))
      .then(show(1, 1, firstValue(0)))
      .then(place(1, true))
      .expect(safety and values == Set(firstValue(0), firstValue(1)))

  /// A block that asks for none leaves the place to the next.
  run asksNoneTest =
    batchRun
      .then(place(1, false))
      .then(place(1, true))
      .expect(values == Set(firstValue(0)))

  /// No member shows shares of a place that no block has taken.
  run earlyTest =
    batchRun
      .then(catchUp(1, 1))
      .then(show(1, 1, firstValue(0)).fail())

  /// A batch that is used up gives no more, until there is another.
  run usedUpTest =
    batchRun
      .then(Places.reps(_ => place(1, true)))
      .then(place(1, true))
      .expect(values.size() == Places and safety)

  /// Two say that they hold a dealing, of whom one may lie: that is not enough.
  run heldTest =
    init
      .then(deals(1, dealingOf(1, 0, 0, 1), false, [1, 2, 3]))
      .then(deal(1, 4, false))
      .then(give(dealingOf(1, 0, 0, 4), 1))
      .then(hold(1, dealingOf(1, 0, 0, 4), 1))
      .then(hold(1, dealingOf(1, 0, 0, 4), 4))
      .then(place(1, true))
      .expect(safety)

  /// The liar's dealing alone makes no value.
  run aloneTest =
    init
      .then(deals(1, dealingOf(1, 0, 0, 4), false, [1, 2, 4]))
      .then(place(1, true))
      .expect(safety and values == Set())

  /// A ledger that goes on from before a block had its value does not give the
  /// same to a block of its own.
  run apartTest =
    batchRun
      .then(part(1, ledgers.get(1).length()))
      .then(place(1, true))
      .then(catchUp(1, 1))
      .then(show(1, 1, firstValue(0)))
      .then(place(2, true))
      .expect(safety and values == Set(firstValue(0)))
      .then(deals(2, dealingOf(2, 1, 0, 2), false, [1, 2, 3]))
      .then(deals(2, dealingOf(2, 1, 0, 3), false, [1, 2, 3]))
      .then(place(2, true))
      .expect(safety and not(apart))

  run anythingTest = init.then(30.reps(_ => step)).expect(safety)
}

module n4f1 {
  import beacon(
    Members = Set(1, 2, 3, 4), Liars = Set(4), F = 1, Places = 2, Most = 24, Ledgers = 2
  ).*
}
