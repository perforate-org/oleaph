// -*- mode: Bluespec; -*-

/// Giving a new version of an app to some people first, in a `bft` space:
/// each shard's ledger decides for itself, as its committee takes no word of a
/// meta shard, and still they all come to the same.
///
/// The ledger's part is `crates/replication/bft/src/replica/rules/apps/versions/rollouts.rs`.
/// What a member says is decided in `crates/node/src/chores/install`.
///
/// The rules:
///
/// - A controller signs the plan once, and tells each shard. A rollout has a
///   turn, a version, and a base: the version that the others get meanwhile and
///   that everybody goes back to. A shard begins one only if its turn is later
///   than that of any it had, and gives the base to everybody first where the
///   last one left it with another. So all go back to the same.
/// - A controller may begin the next one while this one is on its way. A shard
///   that has the next one says no more how this one ended there, but its base
///   does: with the version of this one, everybody has that there, and with
///   any other, this one is given up.
/// - A member of a shard says four things of a rollout there, each in a
///   command that it signs. A ledger acts on what `FAULTS + 1` members say, so
///   that an honest one is among them.
/// - `Onward`, of a step: that every other shard of the space has that step, or
///   is past it, and that nothing speaks against the next. The ledger takes
///   the next step once enough say so and the time of this one is over.
/// - `Failing`: that the version fails people. The ledger stops it, as long as
///   not everybody has it.
/// - `Elsewhere`: that another shard stopped it. The ledger stops it even once
///   everybody has it, and goes back to the version of before.
/// - `All`: that everybody has the version in every other shard too. Once enough
///   say so, nothing takes the shard back to the version before. So only from
///   then on does the app write a format that the version before cannot read.
/// - A member believes of another shard what that shard's committee certified,
///   however old that is. Asking its members until `FAULTS + 1` say alike does
///   as well: one of them is honest, so the ledger was so once.
/// - A member looks at the other shards until it saw each of them give the
///   version to everybody. None can stop it after that.
///
/// The model is of one app. That the members of a committee agree on the
/// ledger is `specs/dag`, so a shard here is its ledger. How a ledger picks the
/// version of a person is in `rollout.qnt`, which this one does not repeat.
module ledgers {
  const Shards: Set[str]
  const Bodies: Set[str]
  /// The members of each committee, and those of them that lie.
  const Members: Set[str]
  const Liars: Set[str]
  /// How many members of a committee may lie.
  const FAULTS: int
  /// How many steps a plan has, before everybody gets the version.
  const STEPS: int
  /// The last turn of a rollout.
  const TURNS: int

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// A rollout: its version, and the one that everybody goes back to. Two
  /// controllers at once may give two the same turn.
  type Id = { turn: int, body: str, base: str }

  /// How far a rollout is.
  type Phase =
    // None began here.
    | Never
    // Some people get it: at which step, whether the time of the step is
    // over, and whether a controller holds it there.
    | Underway({ step: int, ripe: bool, held: bool })
    // Everybody gets it, or got it until a controller chose another version.
    | Through
    // So do all in every other shard: the app goes on to the format of the
    // version.
    | Everywhere
    // Nobody gets it any more.
    | Stopped

  /// The ledger of a shard: the version for everybody, the last rollout and
  /// how far it is, and what its members said of it.
  type Ledger = {
    live: str, last: Id, phase: Phase,
    onward: Set[str], failing: Set[str], elsewhere: Set[str], everywhere: Set[str],
  }

  /// What a controller signs, for every shard.
  type Order =
    | Begin(Id)
    | Next({ id: Id, step: int })
    | Hold(Id)
    | Resume(Id)
    | Stop(Id)
    // This version for everybody, now.
    | Now(str)

  type Say =
    | Onward(int)
    | Failing
    | Elsewhere
    | All

  /// What a member of a shard signs.
  type Word = { shard: str, member: str, id: Id, say: Say }

  /// Ghost: why a ledger stopped a rollout.
  type Reason = ByOrder | ByWords

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  var ledgers: str -> Ledger
  /// Every state of each ledger so far. Its committee certified each, and
  /// whoever has a certificate may show it for ever.
  var certified: str -> Set[Ledger]
  /// Orders and words on their way, for ever.
  var orders: Set[Order]
  var words: Set[Word]

  /// Ghosts: which rollouts failed people, by a shard and a member that saw
  /// it; steps taken without an order, and whether every other shard had
  /// the one before, and its time was over, and nobody held it; and which
  /// rollouts were stopped, where and why, and whether each shard had given the
  /// version to everybody by then, and none had stopped it.
  var saw: Set[{ shard: str, member: str, id: Id }]
  var alone: Set[{ shard: str, id: Id, step: int, tried: bool, ripe: bool, held: bool }]
  var stops: Set[{ shard: str, id: Id, why: Reason, late: bool }]
  /// Ghost: the rollouts that a controller stopped somewhere, or ended by choosing
  /// another version.
  var ended: Set[Id]
  /// Ghost: the rollouts whose version everybody had in some shard when a
  /// controller began the next one there from another version.
  var left: Set[Id]

  // ------------------------------------------------------------------
  // What a ledger says of a rollout
  // ------------------------------------------------------------------

  /// Whether `ledger` has a rollout later than `id`.
  pure def isPast(ledger: Ledger, id: Id): bool = ledger.last.turn > id.turn

  /// Whether `ledger` has a later one that set out from the version of `id`.
  pure def wentOnFrom(ledger: Ledger, id: Id): bool =
    isPast(ledger, id) and ledger.last.base == id.body

  /// Whether `ledger` has step `step` of `id`, or is past it.
  pure def reached(ledger: Ledger, id: Id, step: int): bool = or {
    wentOnFrom(ledger, id),
    and {
      ledger.last == id,
      match ledger.phase {
        | Never => false
        | Underway(u) => u.step >= step
        | Through => true
        | Everywhere => true
        | Stopped => false
      },
    },
  }

  /// Whether `ledger` gave the version of `id` to everybody.
  pure def gaveToAll(ledger: Ledger, id: Id): bool =
    wentOnFrom(ledger, id) or (ledger.last == id and ledger.phase == Through)

  /// Whether `ledger` has a later one that set out from another version.
  pure def leftIt(ledger: Ledger, id: Id): bool =
    isPast(ledger, id) and ledger.last.base != id.body

  pure def gaveUp(ledger: Ledger, id: Id): bool =
    leftIt(ledger, id) or (ledger.last == id and ledger.phase == Stopped)

  pure def isUnderway(ledger: Ledger): bool = match ledger.phase {
    | Underway(_) => true
    | _ => false
  }

  pure def enough(said: Set[str]): bool = said.size() > FAULTS

  pure def unsaid(ledger: Ledger): Ledger =
    { ...ledger, onward: Set(), failing: Set(), elsewhere: Set(), everywhere: Set() }

  /// `ledger` once its rollout is stopped. One that everybody has goes back to
  /// the base, unless a controller chose another since.
  pure def stopped(ledger: Ledger): Ledger = {
    val live = if (ledger.phase == Through and ledger.live == ledger.last.body) ledger.last.base
      else ledger.live
    unsaid({ ...ledger, live: live, phase: Stopped })
  }

  /// `ledger` at the step after `step`.
  pure def further(ledger: Ledger, step: int, held: bool): Ledger =
    if (step + 1 < STEPS)
      // What they said of the step is of no use any more; that it fails is.
      { ...ledger, onward: Set(), phase: Underway({ step: step + 1, ripe: false, held: held }) }
    else
      { ...ledger, onward: Set(), failing: Set(), live: ledger.last.body, phase: Through }

  /// Whether `ledger`, where everybody has another version, may give `base` to
  /// everybody to begin a rollout from: the last one is not over everywhere, and
  /// `base` is where it ends either way. A version that a controller chose since
  /// stays, and so does one that the app writes the format of.
  pure def turnsTo(ledger: Ledger, base: str): bool = match ledger.phase {
    | Underway(_) => base == ledger.last.body
    | Through => ledger.live == ledger.last.body and base == ledger.last.base
    | _ => false
  }

  // ------------------------------------------------------------------
  // A ledger changes
  // ------------------------------------------------------------------

  action becomes(s: str, after: Ledger): bool = all {
    after != ledgers.get(s),
    ledgers' = ledgers.set(s, after),
    certified' = certified.setBy(s, had => had.union(Set(after))),
    orders' = orders, words' = words, saw' = saw,
  }

  action quietly: bool = all { alone' = alone, stops' = stops, ended' = ended, left' = left }

  /// The rollout of `s` stops there, for `why`.
  action stopsFor(s: str, why: Reason): bool = {
    val id = ledgers.get(s).last
    val late = Shards.forall(o => and {
      certified.get(o).exists(l => gaveToAll(l, id)),
      not(certified.get(o).exists(l => l.last == id and l.phase == Stopped)),
    })
    stops' = stops.union(Set({ shard: s, id: id, why: why, late: late }))
  }

  /// The rollout of `s` ends by an order.
  action endsBy(s: str): bool = all {
    alone' = alone,
    stopsFor(s, ByOrder),
    ended' = ended.union(Set(ledgers.get(s).last)),
    left' = left,
  }

  /// The last rollout of `s` makes room for one with the base `base`.
  action makesRoom(s: str, base: str): bool = {
    val here = ledgers.get(s)
    // Everybody has its version there from now on, or nobody had it any more.
    if (base == here.last.body or Set(Never, Stopped).contains(here.phase)) quietly
    else all {
      alone' = alone,
      stopsFor(s, ByOrder),
      ended' = ended,
      left' = if (isUnderway(here)) left else left.union(Set(here.last)),
    }
  }

  /// The ledger of `s` applies `order`, if it is about what is still so.
  action obey(s: str, order: Order): bool = {
    val here = ledgers.get(s)
    all {
      orders.contains(order),
      match order {
        | Begin(id) => all {
            id.turn > here.last.turn,
            id.base == here.live or turnsTo(here, id.base),
            becomes(s, unsaid({ ...here, live: id.base, last: id,
              phase: Underway({ step: 0, ripe: false, held: false }) })),
            makesRoom(s, id.base),
          }
        | Now(body) => all {
            becomes(s, if (isUnderway(here))
                { ...unsaid(here), live: body, phase: Stopped }
              else { ...here, live: body }),
            if (isUnderway(here)) endsBy(s) else quietly,
          }
        | Stop(id) => all {
            here.last == id, isUnderway(here),
            becomes(s, stopped(here)), endsBy(s),
          }
        | Next(o) => all {
            here.last == o.id,
            match here.phase {
              | Underway(u) => all { u.step == o.step, becomes(s, further(here, u.step, u.held)) }
              | _ => all { false, becomes(s, here) }
            },
            quietly,
          }
        | Hold(id) => all { here.last == id, paced(s, true), quietly }
        | Resume(id) => all { here.last == id, paced(s, false), quietly }
      },
    }
  }

  action paced(s: str, held: bool): bool = {
    val here = ledgers.get(s)
    match here.phase {
      | Underway(u) => becomes(s, { ...here, phase: Underway({ ...u, held: held }) })
      | _ => all { false, becomes(s, here) }
    }
  }

  /// The time of the step is over by the ledger's clock.
  action ripen(s: str): bool = {
    val here = ledgers.get(s)
    all {
      match here.phase {
        | Underway(u) => becomes(s, { ...here, phase: Underway({ ...u, ripe: true }) })
        | _ => all { false, becomes(s, here) }
      },
      quietly,
    }
  }

  /// The ledger of `word.shard` counts it, if it is of the rollout and the
  /// step that it is at.
  action count(word: Word): bool = {
    val here = ledgers.get(word.shard)
    val by = Set(word.member)
    all {
      words.contains(word),
      here.last == word.id,
      match word.say {
        | Onward(step) => all {
            match here.phase { | Underway(u) => u.step == step | _ => false },
            becomes(word.shard, { ...here, onward: here.onward.union(by) }),
          }
        | Failing => all {
            isUnderway(here),
            becomes(word.shard, { ...here, failing: here.failing.union(by) }),
          }
        | Elsewhere => all {
            isUnderway(here) or here.phase == Through,
            becomes(word.shard, { ...here, elsewhere: here.elsewhere.union(by) }),
          }
        | All => all {
            here.phase == Through,
            becomes(word.shard, { ...here, everywhere: here.everywhere.union(by) }),
          }
      },
      quietly,
    }
  }

  /// At its next height, the ledger of `s` acts on what its members said. That
  /// it is to stop goes first.
  action act(s: str): bool = {
    val here = ledgers.get(s)
    if (enough(here.failing.union(here.elsewhere))) all {
      becomes(s, stopped(here)),
      alone' = alone, ended' = ended, left' = left,
      stopsFor(s, ByWords),
    } else match here.phase {
      | Underway(u) => all {
          u.ripe, not(u.held), enough(here.onward),
          becomes(s, further(here, u.step, false)),
          alone' = alone.union(Set({
            shard: s, id: here.last, step: u.step, ripe: u.ripe, held: u.held,
            tried: Shards.exclude(Set(s)).forall(o =>
              certified.get(o).exists(l => reached(l, here.last, u.step))),
          })),
          stops' = stops, ended' = ended, left' = left,
        }
      | Through => all {
          enough(here.everywhere),
          becomes(s, unsaid({ ...here, phase: Everywhere })), quietly,
        }
      | _ => all { false, becomes(s, here), quietly }
    }
  }

  // ------------------------------------------------------------------
  // Controllers and members
  // ------------------------------------------------------------------

  action ledgersSame: bool = all { ledgers' = ledgers, certified' = certified, quietly }

  /// A controller signs `order`.
  action order(it: Order): bool = all {
    not(orders.contains(it)),
    orders' = orders.union(Set(it)),
    words' = words, saw' = saw, ledgersSame,
  }

  /// A controller begins a rollout with the turn after the last that it was
  /// told of by some shard, from the version that everybody has there, or
  /// would go back to. The other shards may have come further meanwhile.
  action begin(asked: str, body: str): bool = {
    val here = ledgers.get(asked)
    nondet base = Set(here.live, here.last.base).oneOf()
    all {
      here.last.turn < TURNS, body != base,
      order(Begin({ turn: here.last.turn + 1, body: body, base: base })),
    }
  }

  /// A controller who looks at the rollout of `s` wants something of it.
  action want(s: str, what: str): bool = {
    val here = ledgers.get(s)
    val step = match here.phase { | Underway(u) => u.step | _ => 0 }
    all {
      isUnderway(here),
      order(if (what == "next") Next({ id: here.last, step: step })
        else if (what == "hold") Hold(here.last)
        else if (what == "resume") Resume(here.last)
        else Stop(here.last)),
    }
  }

  action say(word: Word): bool = all {
    not(words.contains(word)),
    words' = words.union(Set(word)),
    orders' = orders, saw' = saw, ledgersSame,
  }

  /// The version that is on its way fails enough people for `m` to see it.
  action fails(s: str, m: str): bool = {
    val sight = { shard: s, member: m, id: ledgers.get(s).last }
    all {
      isUnderway(ledgers.get(s)),
      not(saw.contains(sight)),
      saw' = saw.union(Set(sight)),
      orders' = orders, words' = words, ledgersSame,
    }
  }

  /// An honest member that saw it says so.
  action complain(s: str, m: str): bool = {
    val here = ledgers.get(s)
    all {
      isUnderway(here),
      saw.contains({ shard: s, member: m, id: here.last }),
      say({ shard: s, member: m, id: here.last, say: Failing }),
    }
  }

  /// An honest member finds that every other shard has the step, and that its
  /// time is over.
  action agree(s: str, m: str): bool = {
    val here = ledgers.get(s)
    match here.phase {
      | Underway(u) => all {
          u.ripe,
          not(saw.contains({ shard: s, member: m, id: here.last })),
          Shards.exclude(Set(s)).forall(o =>
            certified.get(o).exists(l => reached(l, here.last, u.step))),
          say({ shard: s, member: m, id: here.last, say: Onward(u.step) }),
        }
      | _ => all { false, say({ shard: s, member: m, id: here.last, say: Failing }) }
    }
  }

  /// An honest member finds that `other` stopped it.
  action hear(s: str, m: str, other: str): bool = {
    val here = ledgers.get(s)
    all {
      other != s,
      isUnderway(here) or here.phase == Through,
      certified.get(other).exists(l => gaveUp(l, here.last)),
      say({ shard: s, member: m, id: here.last, say: Elsewhere }),
    }
  }

  /// An honest member finds that every shard gave it to everybody.
  action conclude(s: str, m: str): bool = {
    val here = ledgers.get(s)
    all {
      here.phase == Through,
      Shards.exclude(Set(s)).forall(o =>
        certified.get(o).exists(l => gaveToAll(l, here.last))),
      say({ shard: s, member: m, id: here.last, say: All }),
    }
  }

  // ------------------------------------------------------------------
  // Runs
  // ------------------------------------------------------------------

  /// Everybody gets `body`.
  action from(body: str): bool = {
    val first = {
      live: body, last: { turn: 0, body: body, base: body }, phase: Never,
      onward: Set(), failing: Set(), elsewhere: Set(), everywhere: Set(),
    }
    all {
      ledgers' = Shards.mapBy(_ => first),
      certified' = Shards.mapBy(_ => Set(first)),
      orders' = Set(), words' = Set(),
      saw' = Set(), alone' = Set(), stops' = Set(), ended' = Set(), left' = Set(),
    }
  }

  action init: bool = {
    nondet body = Bodies.oneOf()
    from(body)
  }

  action step: bool = {
    nondet s = Shards.oneOf()
    nondet other = Shards.oneOf()
    nondet body = Bodies.oneOf()
    nondet m = Members.exclude(Liars).oneOf()
    nondet what = Set("next", "hold", "resume", "stop").oneOf()
    any {
      begin(s, body),
      order(Now(body)),
      want(s, what),
      { nondet it = orders.oneOf() obey(s, it) },
      honestly(s, m, other),
      fails(s, m),
      lie(s),
    }
  }

  /// What goes on by itself.
  action honestly(s: str, m: str, other: str): bool = any {
    ripen(s),
    { nondet word = words.oneOf() count(word) },
    act(s),
    complain(s, m),
    agree(s, m),
    hear(s, m, other),
    conclude(s, m),
  }

  /// A liar says anything of the rollout.
  action lie(s: str): bool = {
    nondet m = Liars.oneOf()
    nondet it = 0.to(STEPS - 1).map(n => Onward(n)).union(Set(Failing, Elsewhere, All)).oneOf()
    say({ shard: s, member: m, id: ledgers.get(s).last, say: it })
  }

  /// A run of `step`s in which controllers seldom change their mind.
  action hurry: bool = {
    nondet s = Shards.oneOf()
    nondet other = Shards.oneOf()
    nondet body = Bodies.oneOf()
    nondet m = Members.exclude(Liars).oneOf()
    any {
      all { orders == Set(), begin(s, body) },
      { nondet it = orders.oneOf() obey(s, it) },
      honestly(s, m, other),
      all { ledgers.get(s).phase != Underway({ step: 0, ripe: false, held: false }), fails(s, m) },
    }
  }

  /// A run of `step`s in which nothing fails, so that a random one often sees
  /// a version go all the way.
  action calm: bool = {
    nondet s = Shards.oneOf()
    nondet body = Bodies.oneOf()
    nondet m = Members.exclude(Liars).oneOf()
    any {
      all { orders == Set(), begin(s, body) },
      { nondet it = orders.oneOf() obey(s, it) },
      ripen(s),
      { nondet word = words.oneOf() count(word) },
      act(s),
      agree(s, m),
      conclude(s, m),
    }
  }

  // ------------------------------------------------------------------
  // What must hold
  // ------------------------------------------------------------------

  /// A rollout that a shard stopped is over there: it gets to nobody again.
  val over: bool = stops.forall(stop => {
    val here = ledgers.get(stop.shard)
    here.last == stop.id implies here.phase == Stopped
  })

  //= docs/apps.md#in-a-bft-space
  //# A shard takes a step, or goes back, once `f + 1` of its members say so.
  /// The liars alone stop none: a member saw it fail people somewhere, or a
  /// controller ended it somewhere, or began a later one from another version.
  val grounded: bool = stops.forall(stop => or {
    ended.contains(stop.id),
    Shards.exists(s => certified.get(s).exists(l => leftIt(l, stop.id))),
    saw.exists(sight => sight.id == stop.id and not(Liars.contains(sight.member))),
  })

  //= docs/apps.md#in-a-bft-space
  //# No shard is more than one step ahead of another.
  /// No ledger takes a step by itself before each other shard had this one,
  /// before its time is over, or while a controller holds it.
  val careful: bool = alone.forall(a => a.tried and a.ripe and not(a.held))

  /// Once each shard gave the version to everybody, none stops it, unless a
  /// controller begins the next from another version: a member that saw that
  /// need look no more.
  val settled: bool = stops.forall(stop => not(stop.late) or left.contains(stop.id))

  //= docs/apps.md#in-a-bft-space
  //# also those that gave the version to everybody already
  /// Whoever gave it to everybody and has it still, while another stopped it,
  /// has members who can say so: that one's ledger tells still, as it is now,
  /// unless everybody has the version there after all.
  val told: bool = Shards.forall(s => {
    val here = ledgers.get(s)
    here.phase == Through implies stops.filter(stop => stop.id == here.last).forall(stop => {
      val there = ledgers.get(stop.shard)
      gaveUp(there, here.last) or wentOnFrom(there, here.last)
    })
  })

  //= docs/apps.md#in-a-bft-space
  //# All go back to the same version, however far each was.
  /// Shards that are as far with a rollout run the same version: its own once
  /// everybody has it, and else its base, unless a controller chose another.
  val alike: bool = Shards.forall(s => {
    val here = ledgers.get(s)
    match here.phase {
      | Never => true
      | Underway(_) => here.live == here.last.base
      | Stopped => here.live == here.last.base or orders.contains(Now(here.live))
      | Through => here.live == here.last.body or orders.contains(Now(here.live))
      | Everywhere => here.live == here.last.body or orders.contains(Now(here.live))
    }
  })

  //= docs/apps.md#in-a-bft-space
  //# a shard writes the new format
  //# only once every shard gave the version to everybody.
  /// An app writes what only the version reads once nothing takes any shard
  /// back to the version before: everybody has it in every shard, also where
  /// it was stopped once, unless a controller begins the next from another.
  val lasting: bool = Shards.forall(s => {
    val here = ledgers.get(s)
    here.phase == Everywhere implies and {
      Shards.forall(o => certified.get(o).exists(l => gaveToAll(l, here.last))),
      left.contains(here.last) or stops.filter(stop => stop.id == here.last).forall(stop =>
        certified.get(stop.shard).exists(l => wentOnFrom(l, here.last))),
    }
  })

  val safety: bool = and { over, grounded, careful, settled, told, alike, lasting }

  // Witnesses: a simulation finds a state where each is false.

  /// No version gets to everybody in every shard.
  val neverThrough: bool = not(Shards.forall(s =>
    ledgers.get(s).phase == Through and ledgers.get(s).last.turn > 0))
  /// No shard learns that a version is everywhere.
  val neverEverywhere: bool = not(Shards.exists(s => ledgers.get(s).phase == Everywhere))
  /// No shard stops one because its members said so.
  val neverStopped: bool = stops.forall(stop => stop.why == ByOrder)
}

/// Two shards, whose committees have four members of whom one lies.
module four {
  import ledgers(Shards = Set("s", "t"), Bodies = Set("x", "y", "z"),
    Members = Set("a", "b", "c", "d"), Liars = Set("d"), FAULTS = 1,
    STEPS = 2, TURNS = 2).*

  pure val y1: Id = { turn: 1, body: "y", base: "x" }
  /// The next one, from the version of before `y1`, and from that of `y1`.
  pure val z2: Id = { turn: 2, body: "z", base: "x" }
  pure val z2FromY: Id = { turn: 2, body: "z", base: "y" }

  /// A controller has every shard do `it`.
  run both(it: Order): bool = order(it).then(obey("s", it)).then(obey("t", it))

  /// `m` says `it` of the rollout to `s`, which counts it.
  run counted(s: str, m: str, it: Say): bool = {
    val word = { shard: s, member: m, id: ledgers.get(s).last, say: it }
    say(word).then(count(word))
  }

  /// `m` finds that `s` may take the step after `at`, and is counted.
  run agreed(s: str, m: str, at: int): bool =
    agree(s, m).then(count({ shard: s, member: m, id: ledgers.get(s).last, say: Onward(at) }))

  /// `s` takes the step after `at` by itself.
  run onward(s: str, at: int): bool =
    ripen(s).then(agreed(s, "a", at)).then(agreed(s, "b", at)).then(act(s))

  /// `m` hears that `other` stopped it, and is counted by `s`.
  run heard(s: str, m: str, other: str): bool =
    hear(s, m, other).then(count({ shard: s, member: m, id: ledgers.get(s).last, say: Elsewhere }))

  /// Two members of `s` see it fail, and are counted.
  run failed(s: str): bool =
    fails(s, "a").then(fails(s, "b"))
      .then(complain(s, "a")).then(count({ shard: s, member: "a", id: ledgers.get(s).last, say: Failing }))
      .then(complain(s, "b")).then(count({ shard: s, member: "b", id: ledgers.get(s).last, say: Failing }))

  run aVersionGoesAllTheWayTest =
    from("x").then(both(Begin(y1)))
      .then(onward("s", 0)).then(onward("t", 0))
      .then(all { assert(safety and ledgers.get("s").live == "x"), onward("s", 1) })
      .then(onward("t", 1))
      .expect(safety and Shards.forall(s => ledgers.get(s).live == "y"))

  /// `m` finds that all have it in every shard, and is counted by `s`.
  run concluded(s: str, m: str): bool =
    conclude(s, m).then(count({ shard: s, member: m, id: ledgers.get(s).last, say: All }))

  /// Both shards gave it to everybody.
  run bothThrough: bool =
    from("x").then(both(Begin(y1))).then(onward("s", 0)).then(onward("t", 0))
      .then(onward("s", 1)).then(onward("t", 1))

  /// Once all have it everywhere, the app goes on to its format in each shard.
  run anAppGoesOnToTheFormatTest =
    bothThrough
      .then(concluded("s", "a")).then(concluded("s", "b")).then(act("s"))
      .then(concluded("t", "a")).then(concluded("t", "b")).then(act("t"))
      .expect(safety and Shards.forall(s =>
        ledgers.get(s).phase == Everywhere and ledgers.get(s).live == "y"))

  /// Not while another shard may stop it still, nor by the word of a liar.
  run anotherShardMayStopItTest =
    from("x").then(both(Begin(y1))).then(onward("s", 0)).then(onward("t", 0))
      .then(onward("s", 1)).then(conclude("s", "a"))
      .fail()
  run aLiarConcludesNothingTest = bothThrough.then(counted("s", "d", All)).then(act("s")).fail()

  /// Nothing that a member says takes it back after that.
  run noWayBackTest =
    bothThrough.then(concluded("s", "a")).then(concluded("s", "b")).then(act("s"))
      .then(counted("s", "d", Elsewhere))
      .fail()

  /// The time of a step alone takes nobody on, nor do words alone.
  run theTimeAloneTest = from("x").then(both(Begin(y1))).then(ripen("s")).then(act("s")).fail()
  run wordsAloneTest =
    from("x").then(both(Begin(y1))).then(counted("s", "a", Onward(0)))
      .then(counted("s", "b", Onward(0))).then(act("s"))
      .fail()

  /// Nor does one member, who may be the liar.
  run aLiarAloneTest =
    from("x").then(both(Begin(y1))).then(ripen("s")).then(counted("s", "d", Onward(0)))
      .then(act("s"))
      .fail()
  run aLiarStopsNoneTest =
    from("x").then(both(Begin(y1))).then(counted("s", "d", Failing)).then(act("s")).fail()

  /// What a member said of the step before does not count for this one.
  run aLateWordTest =
    from("x").then(both(Begin(y1))).then(onward("s", 0))
      .then(count({ shard: "s", member: "a", id: y1, say: Onward(0) }))
      .fail()

  /// A shard that a controller did not reach holds the others.
  run aShardNotToldTest =
    from("x").then(order(Begin(y1))).then(obey("s", Begin(y1))).then(ripen("s"))
      .then(agree("s", "a"))
      .fail()

  /// So does one that lags a step.
  run aShardThatLagsTest =
    from("x").then(both(Begin(y1))).then(onward("s", 0)).then(ripen("s"))
      .then(agree("s", "a"))
      .fail()

  /// One that is held stays, whatever its members say.
  run aHeldOneStaysTest =
    from("x").then(both(Begin(y1))).then(both(Hold(y1))).then(ripen("s"))
      .then(agreed("s", "a", 0)).then(agreed("s", "b", 0)).then(act("s"))
      .fail()

  /// It fails in one shard, and both stop.
  run itFailsInOneShardTest =
    from("x").then(both(Begin(y1))).then(failed("s")).then(act("s"))
      .then(heard("t", "a", "s")).then(heard("t", "b", "s")).then(act("t"))
      .expect(safety and Shards.forall(s => ledgers.get(s).phase == Stopped)
        and Shards.forall(s => ledgers.get(s).live == "x"))

  /// One shard gave it to everybody just before the other stopped it, and
  /// goes back.
  run oneGoesBackTest =
    from("x").then(both(Begin(y1))).then(onward("s", 0)).then(onward("t", 0))
      .then(onward("s", 1))
      .then(all { assert(ledgers.get("s").live == "y"), failed("t") }).then(act("t"))
      .then(heard("s", "a", "t")).then(heard("s", "b", "t")).then(act("s"))
      .expect(safety and Shards.forall(s => ledgers.get(s).live == "x"))

  /// Not if a controller chose another version meanwhile.
  run anotherWasChosenTest =
    from("x").then(both(Begin(y1))).then(onward("s", 0)).then(onward("t", 0))
      .then(onward("s", 1)).then(failed("t")).then(act("t"))
      .then(both(Now("z")))
      .then(heard("s", "a", "t")).then(heard("s", "b", "t")).then(act("s"))
      .expect(safety and ledgers.get("s").live == "z")

  /// `s` gave it to everybody by itself, and `t` is a step behind, when a
  /// controller begins the next one, which reaches `t` first.
  run cutShort(later: Id): bool =
    from("x").then(both(Begin(y1))).then(onward("s", 0)).then(onward("t", 0))
      .then(onward("s", 1)).then(order(Begin(later))).then(obey("t", Begin(later)))

  /// `s` learns that this one was given up, though `t` tells only of the next,
  /// and goes back by itself.
  run theNextCutsItShortTest =
    cutShort(z2)
      .then(all { assert(safety and ledgers.get("s").live == "y"), heard("s", "a", "t") })
      .then(heard("s", "b", "t")).then(act("s"))
      .expect(safety and Shards.forall(s => ledgers.get(s).live == "x"))

  /// The next one reaches `s` before that, and is stopped: both run the same.
  run bothGoBackToTheSameTest =
    cutShort(z2).then(obey("s", Begin(z2)))
      .then(all { assert(safety and ledgers.get("s").live == "x"), both(Stop(z2)) })
      .expect(safety and Shards.forall(s => ledgers.get(s).live == "x"))

  /// One that sets out from the version of this one has everybody get that.
  run theNextGoesOnFromItTest =
    cutShort(z2FromY)
      .then(concluded("s", "a")).then(concluded("s", "b")).then(act("s"))
      .expect(safety and ledgers.get("s").phase == Everywhere
        and Shards.forall(s => ledgers.get(s).live == "y"))
  run theNextGoesOnFromItAndNoneGoesBackTest =
    cutShort(z2FromY).then(hear("s", "a", "t")).fail()

  /// Once the app writes what the version before cannot read, none sets out
  /// from that.
  run noNextFromBeforeTheFormatTest =
    bothThrough.then(concluded("s", "a")).then(concluded("s", "b")).then(act("s"))
      .then(order(Begin(z2))).then(obey("s", Begin(z2)))
      .fail()

  /// Once everybody has it in a shard, that it fails there is for a controller
  /// to act on: the other shards may look no more.
  run tooLateToFailTest =
    from("x").then(both(Begin(y1))).then(onward("s", 0)).then(onward("t", 0))
      .then(fails("s", "a")).then(complain("s", "a"))
      .then(ripen("s")).then(agreed("s", "b", 1)).then(agreed("s", "c", 1)).then(act("s"))
      .then(count({ shard: "s", member: "a", id: y1, say: Failing }))
      .fail()

  /// An order that comes late to a shard brings back none that ended there.
  run aLateBeginTest =
    from("x").then(both(Begin(y1))).then(both(Stop(y1))).then(obey("s", Begin(y1))).fail()

  /// A version for everybody at once ends it, and a plan that comes later than
  /// that begins nothing.
  run aVersionForAllEndsItTest =
    from("x").then(order(Begin(y1))).then(obey("s", Begin(y1))).then(both(Now("z")))
      .expect(safety and Shards.forall(s => ledgers.get(s).live == "z")
        and Shards.forall(s => not(isUnderway(ledgers.get(s)))))
  run aPlanThatComesTooLateTest =
    aVersionForAllEndsItTest.then(obey("t", Begin(y1))).fail()

  /// Two of the same turn hold each other, until one of a later turn comes.
  run twoAtOnceTest = {
    val z1 = { turn: 1, body: "z", base: "x" }
    from("x").then(order(Begin(y1))).then(order(Begin(z1)))
      .then(obey("s", Begin(y1))).then(obey("t", Begin(z1)))
      .then(ripen("s")).then(agree("s", "a"))
      .fail()
  }

  /// The next step that a controller asks for twice is one step.
  run aNextGivenTwiceTest =
    from("x").then(both(Begin(y1))).then(both(Next({ id: y1, step: 0 })))
      .then(all { assert(safety), obey("s", Next({ id: y1, step: 0 })) })
      .fail()
}
