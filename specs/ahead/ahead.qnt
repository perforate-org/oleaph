// -*- mode: Bluespec; -*-

/// A call of an app across Byzantine fault tolerant shards, which take no
/// coordinator's word for what the call read or wrote
/// (`crates/storage/src/command/ahead.rs`, `KvState::run_ahead` in
/// `crates/storage/src/state/holding.rs`, driven by
/// `crates/access/client/src/across/ahead.rs`).
///
/// The coordinator sends each shard a claim of all the call read, on every
/// shard. The shard runs the call on the claim, which tells it what the call
/// writes everywhere; checks the claim against its own keys; and prepares
/// its own part. The part names the claim (`ClaimDigest`), so a proof that
/// a shard prepared its part proves for which claim. The shards decide as
/// any do on such proofs (`grounds::check`, `specs/txn`): the primary
/// commits once every other shard is shown prepared for its own claim, and
/// another shard as the primary is shown to have decided that claim.
///
/// The model is at the level of the protocol:
///
/// - Two of the shards hold one key each, a count. The call moves one from the first
///   shard to the second while the first has any, so what it writes on each
///   depends on both. It stands for whatever a call reads there, keys or
///   the graph: a claim tells both (`Scout`).
/// - A call delivers a request, which its caller signed, and may be sent
///   again by anyone: several calls deliver the same one. The shard of the
///   call's first key, its home, takes part whatever the call reads and
///   writes there: here it holds no count at all. It notes that it took the
///   request, with the reply, as its part commits (`Took`), and prepares no
///   part of a call whose request it took, or that another part prepared
///   there takes. It may also take a request alone, by a call that runs on
///   it only.
/// - A call may hand an app the answer to an outcall, or tell it that a timer
///   fired, instead of delivering a request (`Cause`). Its home is the shard
///   that awaits the answer, and awaits it no longer as its part commits. So
///   a request stands for an answer too: one taken is awaited no longer, and
///   `takeAlone` is a home that runs the handler itself, or drops an answer
///   whose handler can never run (`KvState::answer`).
/// - A signed request is proof of itself, and an answer is none: only the
///   members of the home know which they agreed on (`Owed`). So the home
///   prepares its part of no other (`Handlers::owes`), and another shard
///   prepares its own only once shown that the home did, for the same claim
///   (`grounds::heard`): an answer someone made up locks nothing anywhere.
/// - A call may draw a random value, which nobody may know before the call is
///   sure to run, nor choose, nor back out of once it is known. So the home
///   first takes the request with a value of its own (`Order::Ask`,
///   `specs/beacon`), and keeps both until the request ran: from then on it
///   prepares its part only for a claim with that value, as of an answer that
///   it owes, and another shard only once shown that it did. Whoever asked may
///   stop there, and a member of the home goes on: any call will do that
///   delivers the request. An app that fails with that value has run too: its
///   request is taken, and what it came to is that it failed.
/// - What else a call leaves besides its writes, its outcalls and what it
///   publishes (`Leaving`), goes with its part on some shard: here a call
///   asks for one thing, which the home keeps as its part commits
///   (`Procedures::leave`).
/// - No coordinator can be trusted: it sends any shard any claim, and tells
///   any shard any decision, in any order, and may stop at any time.
/// - Anyone may add one to a count that no call locks, by a write on its
///   shard alone.
/// - `serial` is a ghost: the counts as the calls and writes leave them in
///   the order they commit, a call's all at once as its primary commits.
module ahead {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The calls, each a transaction.
  const Calls: Set[str]
  /// The request each call delivers.
  const Asks: str -> str
  /// The calls that hand an app an answer, instead of a request.
  const Answers: Set[str]
  /// Those whose answer is the one the home agreed on; the others' was made
  /// up.
  const Owed: Set[str]
  /// The requests whose calls draw a random value.
  const Draws: Set[str]
  /// The most a count gets to.
  const Most: int

  /// The shard that holds the count the call takes from, which decides.
  pure val Primary: str = "A"
  /// The shard that holds the count it adds to.
  pure val Other: str = "B"
  /// The shard of the calls' first key, which takes the requests.
  pure val Home: str = "H"
  /// The shards that hold a count.
  pure val Counted: Set[str] = Set(Primary, Other)
  pure val Shards: Set[str] = Counted.union(Set(Home))

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Decision = Undecided | Commit | Abort

  /// What a coordinator says the call read (`Claim`): the count of each
  /// shard, and whether it names every shard as touched; and the value it
  /// drew, if it did.
  type Claim = { a: int, b: int, every: bool, value: int }

  /// Where a call stands on a shard (`Standing`): whether its part is
  /// prepared and undecided, for which claim, and how it was decided.
  type Standing = { locked: bool, claim: Claim, decided: Decision }

  /// A standing that a shard's committee vouched for.
  type Shown = { call: str, shard: str, standing: Standing }

  /// How a request came to be run: what its call replied, the count it took
  /// from, or `Alone` for one that ran on the home alone, or `Failed`; and the
  /// value it drew.
  type Run = { request: str, reply: int, value: int }

  pure val Alone: int = -1
  pure val Failed: int = -2
  /// What a call draws: nothing, a value that it does what it does with, or one
  /// that the app fails with.
  pure val Undrawn: int = 0
  pure val Good: int = 1
  pure val Bad: int = 2
  pure val Nothing: Claim = { a: 0, b: 0, every: false, value: Undrawn }
  pure val Unknown: Standing = { locked: false, claim: Nothing, decided: Undecided }

  /// The count of `s` that `claim` tells: none is the home's.
  pure def claimed(claim: Claim, s: str): int =
    if (s == Primary) claim.a else if (s == Other) claim.b else 0

  /// What the call leaves on `s`, as a shard finds by running it on what
  /// `claim` tells.
  pure def ran(claim: Claim, s: str): int =
    if (claim.a == 0 or claim.value == Bad) claimed(claim, s)
    else if (s == Primary) claim.a - 1
    else if (s == Other) claim.b + 1
    else 0

  /// What the call replies.
  pure def replied(claim: Claim): int = if (claim.value == Bad) Failed else claim.a

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The count each shard holds.
  var counts: str -> int
  /// Where each call stands on each shard.
  var standings: (str, str) -> Standing
  /// Every standing a shard ever had: what a proof can show.
  var shown: Set[Shown]
  /// The counts as the commits leave them, in order.
  var serial: str -> int
  /// The calls that committed on what no shard held as they did.
  var forged: Set[str]
  /// All that was ever added.
  var added: int
  /// The requests the home took, each with the reply it keeps (`Received`),
  /// and the answers it awaits no longer.
  var taken: str -> int
  /// The value the home gave each request that it keeps until it ran.
  var given: str -> int
  /// A ghost: every value a request was ever given.
  var drawn: Set[{ request: str, value: int }]
  /// How many times the home was left what each call asks for.
  var asked: str -> int
  /// A ghost: every run of a request that committed.
  var runs: Set[Run]
  /// A ghost: whether a request that ran was run again.
  var again: bool

  /// Whether a call holds the count of `s`.
  def isLocked(s: str): bool = Calls.exists(c => standings.get((c, s)).locked)

  /// Whether the home may take the request of `c`: it did not before, and
  /// no part prepared there takes it (`Locks::takes`).
  def isUntaken(c: str): bool = and {
    not(taken.keys().contains(Asks.get(c))),
    not(Calls.exists(o => Asks.get(o) == Asks.get(c) and standings.get((o, Home)).locked)),
  }

  /// Whether the home may run `c`: what it brings is signed, or the answer
  /// the home agreed on.
  def isOwed(c: str): bool = not(Answers.contains(c)) or Owed.contains(c)

  /// Whether `c` draws a random value.
  def isDrawing(c: str): bool = Draws.contains(Asks.get(c))

  /// Whether the home may run `c` with `value`: the one it gave its request,
  /// or none if it draws none.
  def isGiven(c: str, value: int): bool =
    if (isDrawing(c)) given.keys().contains(Asks.get(c)) and given.get(Asks.get(c)) == value
    else value == Undrawn

  /// `grounds::heard`: whether a shard other than the home may prepare its
  /// part of `c` for `claim`, on what some proof shows.
  def isHeard(c: str, claim: Claim): bool = claim.value == Undrawn and not(Answers.contains(c)) or shown.exists(h => and {
    h.call == c,
    h.shard == Home,
    h.standing.locked,
    h.standing.claim == claim,
  })

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  /// Where `c` stands on `s` from now on.
  action stands(c: str, s: str, standing: Standing): bool = all {
    standings' = standings.set((c, s), standing),
    shown' = shown.union(Set({ call: c, shard: s, standing: standing })),
  }

  /// `KvState::run_ahead`: `s` is sent `claim` for `c`, and prepares its
  /// part if the call reads and writes only where the claim says it did,
  /// the claim is right about its own count, and no other call holds it.
  action prepare(c: str, s: str, claim: Claim): bool = {
    val whole = claim.every
    val bears = claimed(claim, s) == counts.get(s)
    val untaken = s != Home or isUntaken(c)
    val brought = if (s == Home) isOwed(c) else isHeard(c, claim)
    val chance = s != Home or isGiven(c, claim.value)
    all {
      standings.get((c, s)) == Unknown,
      whole,
      bears,
      s == Home or not(isLocked(s)),
      untaken,
      brought,
      chance,
      stands(c, s, { locked: true, claim: claim, decided: Undecided }),
      counts' = counts,
      serial' = serial,
      forged' = forged,
      added' = added,
      taken' = taken,
      given' = given,
      drawn' = drawn,
      asked' = asked,
      runs' = runs,
      again' = again,
    }
  }

  /// `grounds::decides`: how the part prepared for `claim` is decided by
  /// `h`, a standing at the primary.
  pure def decides(h: Standing, claim: Claim): Decision = {
    val alike = h.claim == claim
    if (h.decided == Commit and alike) Commit
    else if (h.decided != Undecided or (h.locked and not(alike))) Abort
    else Undecided
  }

  /// `grounds::check`: whether `s` may decide its part of `c` as `d` on
  /// what some proof shows.
  def grounded(c: str, s: str, d: Decision): bool = {
    val claim = standings.get((c, s)).claim
    val proofs = shown.filter(h => h.call == c)
    if (s == Primary) d == Abort or not(claim.every) or
      Shards.exclude(Set(Primary)).forall(o =>
        proofs.exists(h => h.shard == o and h.standing.locked and h.standing.claim == claim))
    else proofs.exists(h => h.shard == Primary and decides(h.standing, claim) == d)
  }

  /// `s` is told to decide its part of `c` as `d`, by anyone. What it
  /// writes is what it found itself.
  action decide(c: str, s: str, d: Decision): bool = {
    val held = standings.get((c, s))
    val commits = d == Commit
    val whole = commits and s == Primary
    val now = { ...held.claim, a: serial.get(Primary), b: serial.get(Other) }
    val takes = commits and s == Home
    all {
      held.locked,
      grounded(c, s, d),
      stands(c, s, { ...held, locked: false, decided: d }),
      counts' = if (commits) counts.set(s, ran(held.claim, s)) else counts,
      serial' = if (whole) Shards.mapBy(o => ran(now, o)) else serial,
      forged' = if (whole and held.claim != now) forged.union(Set(c)) else forged,
      added' = added,
      taken' = if (takes) taken.put(Asks.get(c), replied(held.claim)) else taken,
      given' = if (takes) given.keys().exclude(Set(Asks.get(c))).mapBy(r => given.get(r)) else given,
      drawn' = drawn,
      asked' = if (takes and held.claim.value != Bad) asked.setBy(c, n => n + 1) else asked,
      runs' = if (whole) runs.union(Set({
        request: Asks.get(c), reply: replied(held.claim), value: held.claim.value
      })) else runs,
      again' = (again or (whole and runs.exists(o => o.request == Asks.get(c)))),
    }
  }

  /// The primary is told to abort `c` before it prepared its part.
  action abortUnprepared(c: str): bool = all {
    standings.get((c, Primary)) == Unknown,
    stands(c, Primary, { ...Unknown, decided: Abort }),
    counts' = counts,
    serial' = serial,
    forged' = forged,
    added' = added,
    taken' = taken,
    given' = given,
    drawn' = drawn,
    asked' = asked,
    runs' = runs,
    again' = again,
  }

  /// The home gives the request of `c` a value, as the height it has its place
  /// in opens one, and keeps both until the request ran.
  action give(c: str, value: int): bool = all {
    isDrawing(c),
    isUntaken(c),
    isOwed(c),
    not(given.keys().contains(Asks.get(c))),
    given' = given.put(Asks.get(c), value),
    drawn' = drawn.union(Set({ request: Asks.get(c), value: value })),
    standings' = standings,
    shown' = shown,
    counts' = counts,
    serial' = serial,
    forged' = forged,
    added' = added,
    taken' = taken,
    asked' = asked,
    runs' = runs,
    again' = again,
  }

  /// The home takes the request of `c` by a call that runs on it alone, and
  /// draws `value`.
  action takeAlone(c: str, value: int): bool = all {
    isUntaken(c),
    isOwed(c),
    isGiven(c, value),
    taken' = taken.put(Asks.get(c), Alone),
    given' = given.keys().exclude(Set(Asks.get(c))).mapBy(r => given.get(r)),
    drawn' = drawn,
    runs' = runs.union(Set({ request: Asks.get(c), reply: Alone, value: value })),
    asked' = asked,
    again' = (again or runs.exists(o => o.request == Asks.get(c))),
    standings' = standings,
    shown' = shown,
    counts' = counts,
    serial' = serial,
    forged' = forged,
    added' = added,
  }

  /// Someone adds one to the count of `s`, which no call holds.
  action add(s: str): bool = all {
    not(isLocked(s)),
    counts.get(s) < Most,
    counts' = counts.setBy(s, n => n + 1),
    serial' = serial.setBy(s, n => n + 1),
    added' = added + 1,
    standings' = standings,
    shown' = shown,
    forged' = forged,
    taken' = taken,
    given' = given,
    drawn' = drawn,
    asked' = asked,
    runs' = runs,
    again' = again,
  }

  action init: bool = all {
    counts' = Shards.mapBy(s => if (s == Home) 0 else 1),
    serial' = Shards.mapBy(s => if (s == Home) 0 else 1),
    added' = 2,
    standings' = tuples(Calls, Shards).mapBy(_ => Unknown),
    shown' = Set(),
    forged' = Set(),
    taken' = Map(),
    given' = Map(),
    drawn' = Set(),
    asked' = Calls.mapBy(_ => 0),
    runs' = Set(),
    again' = false,
  }

  /// `s` is sent whatever the coordinator makes up, or more often what is
  /// right about some shard.
  action claims(c: str, s: str): bool = {
    nondet a = 0.to(Most).oneOf()
    nondet b = 0.to(Most).oneOf()
    nondet right = Set(Set(), Set(Primary), Set(Other)).oneOf()
    nondet every = Set(true, false).oneOf()
    nondet value = Set(Undrawn, Good, Bad).oneOf()
    prepare(c, s, {
      a: if (right.contains(Primary)) counts.get(Primary) else a,
      b: if (right.contains(Other)) counts.get(Other) else b,
      every: every,
      value: value,
    })
  }

  /// Who makes `c` goes on with it as they ought to: it is prepared for
  /// `honest` on the home first, as a claim of a value is to be shown, then
  /// elsewhere, and then committed.
  action goesOn(c: str, honest: Claim): bool = {
    val unknown = Shards.filter(s => standings.get((c, s)) == Unknown)
    val due = if (unknown.contains(Home)) Set(Home) else unknown
    any {
      {
        nondet s = due.oneOf()
        prepare(c, s, honest)
      },
      {
        nondet s = Shards.filter(o => standings.get((c, o)).locked).oneOf()
        decide(c, s, Commit)
      },
    }
  }

  action step: bool = {
    nondet c = Calls.oneOf()
    nondet s = Shards.oneOf()
    // What is honest is there more often, for calls to commit more often.
    val request = Asks.get(c)
    val value = if (given.keys().contains(request)) given.get(request) else Undrawn
    val honest = { a: counts.get(Primary), b: counts.get(Other), every: true, value: value }
    any {
      prepare(c, s, honest),
      goesOn(c, honest),
      goesOn(c, honest),
      goesOn(c, honest),
      all { standings.get((c, s)) == Unknown, claims(c, s) },
      {
        nondet d = Set(Commit, Abort).oneOf()
        decide(c, s, d)
      },
      abortUnprepared(c),
      takeAlone(c, value),
      {
        nondet drawing = Set(Good, Bad).oneOf()
        give(c, drawing)
      },
      {
        nondet count = Counted.oneOf()
        add(count)
      },
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/apps.md#byzantine-fault-tolerant-spaces
  //# Each committee checks the values that are its own and runs the call
  //# again, so no node in between is trusted.
  /// A call commits only on what every shard held as it committed.
  val genuine: bool = forged == Set()

  /// Calls move what was added, and neither make nor lose any.
  val conserved: bool = Shards.fold(0, (sum, s) => sum + serial.get(s)) == added

  /// A shard holds what the commits left, unless it has yet to hear that a
  /// call it holds the part of committed.
  val whole: bool = Shards.forall(s => or {
    counts.get(s) == serial.get(s),
    s != Primary and Calls.exists(c => and {
      standings.get((c, s)).locked,
      decides(standings.get((c, Primary)), standings.get((c, s)).claim) == Commit,
    }),
  })

  //= docs/apps.md#call-an-app-over-http
  //# A call over prefixes on several shards runs as a transaction across them
  /// No shard commits a call that another aborted for the same claim.
  val atomic: bool = Calls.forall(c => not(and {
    standings.get((c, Primary)).decided == Abort,
    Shards.exists(s => standings.get((c, s)).decided == Commit),
  }))

  /// A request runs once at most, however many calls deliver it.
  val once: bool = not(again)

  /// The home answers a request sent again with what its one run replied,
  /// unless it has yet to hear that the call it holds the part of committed.
  val answered: bool = and {
    taken.keys().forall(r => runs.exists(o => o.request == r and o.reply == taken.get(r))),
    runs.forall(o => or {
      taken.keys().contains(o.request),
      Calls.exists(c => and {
        Asks.get(c) == o.request,
        standings.get((c, Home)).locked,
        decides(standings.get((c, Primary)), standings.get((c, Home)).claim) == Commit,
      }),
    }),
  }

  /// What a call asks for is asked for once if the call commits, unless the
  /// home has yet to hear of it, and never if it does not.
  val asksOnce: bool = Calls.forall(c => {
    val committed = standings.get((c, Primary)).decided == Commit
    val failed = standings.get((c, Primary)).claim.value == Bad
    if (asked.get(c) == 0) not(committed) or failed or standings.get((c, Home)).locked
    else committed and asked.get(c) == 1
  })

  /// An answer someone made up is prepared nowhere, and the one the home
  /// agreed on only for the claim it prepared.
  val unmoved: bool = Answers.forall(c => Shards.forall(s => {
    val claim = standings.get((c, s)).claim
    claim == Nothing or (Owed.contains(c) and isHeard(c, claim))
  }))

  /// A request that draws runs with the one value that it was given, whoever
  /// runs it and however often they try.
  val unchosen: bool = and {
    drawn.forall(one => drawn.forall(other => one.request == other.request implies one == other)),
    runs.forall(o => if (Draws.contains(o.request))
      drawn.contains({ request: o.request, value: o.value }) else o.value == Undrawn),
  }

  /// Once a request has its value, the home has it run, whatever becomes of
  /// the calls that deliver it: nobody backs out of a value they do not like.
  //= docs/apps.md#draw-random-values
  //# Whoever asked sees the value then, but cannot get another for the call, or
  //# stop it: if they do not go on, the members of that shard run it.
  val kept: bool = drawn.forall(d => or {
    given.keys().contains(d.request),
    runs.exists(o => o.request == d.request),
  })

  val safety: bool = and {
    genuine, conserved, whole, atomic, once, answered, asksOnce, unmoved, unchosen, kept,
  }

  // Witnesses: a simulation finds a state where each is false.
  val noneCommitted: bool = not(Calls.exists(c => standings.get((c, Other)).decided == Commit))
  val noneSplit: bool = not(Calls.exists(c => and {
    standings.get((c, Primary)).locked,
    standings.get((c, Other)).locked,
    standings.get((c, Primary)).claim != standings.get((c, Other)).claim,
  }))
  val noneTaken: bool = not(taken.keys().exists(r => taken.get(r) != Alone))
  val noneAsked: bool = not(Calls.exists(c => asked.get(c) > 0))
  val noneAnswered: bool = not(Answers.exists(c => standings.get((c, Other)).decided == Commit))
  val noneDrew: bool = not(runs.exists(o => o.value != Undrawn and o.reply != Alone))
  val noneFailed: bool = not(runs.exists(o => o.reply == Failed))
}

/// Two calls at a time, of two requests.
module c2 {
  import ahead(
    Calls = Set("c", "d"), Asks = Map("c" -> "q", "d" -> "r"),
    Answers = Set(), Owed = Set(), Draws = Set(), Most = 3
  ).*

  pure def reads(a: int, b: int): Claim = { a: a, b: b, every: true, value: Undrawn }

  /// An honest claim commits on both shards, each writing what it found.
  run anHonestClaimCommitsTest =
    init
      .then(prepare("c", "A", reads(1, 1)))
      .then(prepare("c", "B", reads(1, 1)))
      .then(prepare("c", "H", reads(1, 1)))
      .then(decide("c", "A", Commit))
      .then(all { assert(safety), decide("c", "B", Commit) })
      .then(all { assert(safety), decide("c", "H", Commit) })
      .then(all {
        assert(counts == Map("A" -> 0, "B" -> 2, "H" -> 0)),
        assert(asked == Map("c" -> 1, "d" -> 0)),
        assert(safety),
        add("A"),
      })

  /// A shard refuses a claim its own count does not bear out.
  run aShardRefusesALieAboutItselfTest =
    init.then(prepare("c", "B", reads(1, 0))).fail()

  /// A claim that is wrong about the other shard is prepared, and stops
  /// there: no proof of the other shard names that claim.
  run aLieAboutAnotherShardNeverCommitsTest =
    init
      .then(prepare("c", "A", reads(1, 0)))
      .then(prepare("c", "B", reads(1, 1)))
      .then(prepare("c", "H", reads(1, 0)))
      .then(all { assert(safety), decide("c", "A", Commit).fail() })

  /// The other shard lets go of its part once the primary is shown prepared
  /// for another claim: that primary never commits this one.
  run aShardLetsGoOfAnotherClaimTest =
    init
      .then(prepare("c", "B", reads(3, 1)))
      .then(prepare("c", "A", reads(1, 1)))
      .then(all { assert(safety), decide("c", "B", Abort) })
      .then(all { assert(counts == Map("A" -> 1, "B" -> 1, "H" -> 0)), assert(safety), add("B") })

  /// A shard decides nothing on the coordinator's word.
  run noShardCommitsUnprovedTest =
    init
      .then(prepare("c", "A", reads(1, 1)))
      .then(decide("c", "A", Commit))
      .fail()

  /// A claim that leaves out a shard the call touches is refused.
  run aClaimNamesEveryShardTest =
    init.then(prepare("c", "A", { ...reads(1, 3), every: false })).fail()

  /// What a prepared call read does not change until it is decided.
  run aPreparedCallHoldsWhatItReadTest =
    init
      .then(prepare("c", "A", reads(1, 1)))
      .then(all { assert(safety), add("A").fail() })

  /// Nor does another call read it.
  run aSecondCallWaitsTest =
    init
      .then(prepare("c", "A", reads(1, 1)))
      .then(prepare("d", "A", reads(1, 1)))
      .fail()
}

/// Two calls that deliver the same request.
module r2 {
  import ahead(
    Calls = Set("c", "d"), Asks = Map("c" -> "r", "d" -> "r"),
    Answers = Set(), Owed = Set(), Draws = Set(), Most = 3
  ).*

  pure def reads(a: int, b: int): Claim = { a: a, b: b, every: true, value: Undrawn }

  /// The first call, committed at the primary and the home.
  run ranOnce =
    init
      .then(prepare("c", "A", reads(1, 1)))
      .then(prepare("c", "B", reads(1, 1)))
      .then(prepare("c", "H", reads(1, 1)))
      .then(decide("c", "A", Commit))
      .then(all { assert(safety), decide("c", "H", Commit) })

  /// A request that ran is not prepared again, though its counts would
  /// let it.
  run aRequestRunsOnceTest =
    ranOnce
      .then(all { assert(safety and taken == Map("r" -> 1)), decide("c", "B", Commit) })
      .then(prepare("d", "H", reads(0, 2)))
      .fail()

  /// Nor does the home run it alone, as when its keys came together.
  run aRequestThatRanAcrossDoesNotRunAloneTest = ranOnce.then(takeAlone("d", Undrawn)).fail()

  /// Nor across, once it ran alone.
  run aRequestThatRanAloneDoesNotRunAcrossTest =
    init.then(takeAlone("c", Undrawn)).then(prepare("d", "H", reads(1, 1))).fail()

  /// While one call that delivers it is prepared, another waits: it may yet
  /// commit.
  run aRequestIsTakenByOneCallAtATimeTest =
    init.then(prepare("c", "H", reads(1, 1))).then(prepare("d", "H", reads(1, 1))).fail()

  /// A call that aborted took nothing: another delivers its request.
  run anAbortedCallTakesNothingTest =
    init
      .then(prepare("c", "H", reads(1, 1)))
      .then(abortUnprepared("c"))
      .then(decide("c", "H", Abort))
      .then(all {
        assert(safety and taken == Map() and asked.get("c") == 0),
        prepare("d", "H", reads(1, 1)),
      })

  /// The primary commits nothing the home did not prepare.
  run noCallCommitsWithoutItsHomeTest =
    init
      .then(prepare("c", "A", reads(1, 1)))
      .then(prepare("c", "B", reads(1, 1)))
      .then(decide("c", "A", Commit))
      .fail()
}

/// Two calls that hand an app the answer to the same outcall: `c` the one the
/// home agreed on, and `d` one that someone made up.
module a2 {
  import ahead(
    Calls = Set("c", "d"), Asks = Map("c" -> "r", "d" -> "r"),
    Answers = Set("c", "d"), Owed = Set("c"), Draws = Set(), Most = 3
  ).*

  pure def reads(a: int, b: int): Claim = { a: a, b: b, every: true, value: Undrawn }

  /// The home prepares first, and the others once shown that it did.
  run anAnswerIsHandedOnAcrossShardsTest =
    init
      .then(prepare("c", "H", reads(1, 1)))
      .then(prepare("c", "A", reads(1, 1)))
      .then(prepare("c", "B", reads(1, 1)))
      .then(all { assert(safety), decide("c", "A", Commit) })
      .then(decide("c", "B", Commit))
      .then(decide("c", "H", Commit))
      .then(all {
        assert(safety and counts == Map("A" -> 0, "B" -> 2, "H" -> 0)),
        prepare("c", "H", reads(0, 2)).fail(),
      })

  /// An answer someone made up is not run, across shards or alone.
  run aHomePreparesNoAnswerMadeUpTest = init.then(prepare("d", "H", reads(1, 1))).fail()
  run aHomeRunsNoAnswerMadeUpTest = init.then(takeAlone("d", Undrawn)).fail()

  /// No shard takes the coordinator's word that the home prepared.
  run aShardPreparesNoAnswerUnheardTest = init.then(prepare("c", "A", reads(1, 1))).fail()

  /// Nor that it did so for this claim.
  run aShardPreparesNoOtherClaimThanTheHomeTest =
    init
      .then(prepare("c", "H", reads(1, 1)))
      .then(prepare("c", "A", reads(1, 0)))
      .fail()
}

/// Two calls that deliver the same request, which draws a random value.
module d2 {
  import ahead(
    Calls = Set("c", "d"), Asks = Map("c" -> "r", "d" -> "r"),
    Answers = Set(), Owed = Set(), Draws = Set("r"), Most = 3
  ).*

  pure def drew(a: int, b: int, value: int): Claim = { a: a, b: b, every: true, value: value }

  /// The home prepares first, and the others once shown that it did.
  run aCallRunsWithTheValueItWasGivenTest =
    init
      .then(give("c", Good))
      .then(prepare("c", "H", drew(1, 1, Good)))
      .then(prepare("c", "A", drew(1, 1, Good)))
      .then(prepare("c", "B", drew(1, 1, Good)))
      .then(decide("c", "A", Commit))
      .then(all { assert(safety), decide("c", "B", Commit) })
      .then(all { assert(safety), decide("c", "H", Commit) })
      .then(all {
        assert(counts == Map("A" -> 0, "B" -> 2, "H" -> 0)),
        assert(given == Map() and taken == Map("r" -> 1)),
        assert(safety),
        give("d", Bad).fail(),
      })

  /// A request gets its value from the home, and no other.
  run aCallThatDrawsNeedsItsValueTest = init.then(prepare("c", "H", drew(1, 1, Good))).fail()
  run nobodyChoosesAnotherValueTest =
    init.then(give("c", Bad)).then(prepare("c", "H", drew(1, 1, Good))).fail()
  run nobodyDrawsAgainTest = init.then(give("c", Bad)).then(give("d", Good)).fail()

  /// No shard takes a coordinator's word for the value.
  run aShardPreparesNoValueUnheardTest =
    init.then(give("c", Good)).then(prepare("c", "A", drew(1, 1, Good))).fail()

  /// Whoever asked aborts as they see the value: another call runs the request
  /// with it all the same.
  run anotherGoesOnWithTheValueTest =
    init
      .then(give("c", Bad))
      .then(prepare("c", "H", drew(1, 1, Bad)))
      .then(abortUnprepared("c"))
      .then(decide("c", "H", Abort))
      .then(all { assert(safety), prepare("d", "H", drew(1, 1, Bad)) })
      .then(prepare("d", "A", drew(1, 1, Bad)))
      .then(prepare("d", "B", drew(1, 1, Bad)))
      .then(decide("d", "A", Commit))
      .then(all { assert(safety), decide("d", "H", Commit) })
      .then(all {
        // It failed, once and for all, and wrote nothing.
        assert(taken == Map("r" -> Failed) and counts.get("A") == 1 and asked.get("d") == 0),
        assert(safety and not(noneFailed)),
        decide("d", "B", Commit),
      })
}
