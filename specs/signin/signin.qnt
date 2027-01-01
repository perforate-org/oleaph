// -*- mode: Bluespec; -*-

/// Signing in with an app that vouches for people, as Oleaph ID does.
///
/// An *issuer* is an app that checks who someone is and then records, in
/// the state its shard's committee vouches for, that a session key speaks
/// for one of its people in one space until a moment: a *pass*. The
/// session key signs requests to the apps of that space, with the pass and
/// its proof the first time. The shard that takes them
///
/// - takes a pass only from the holder of its session key, of an issuer
///   that the space trusts, for this space, that has not ended and was not
///   taken back;
/// - keeps whom the key speaks for, and asks for no proof again until then;
/// - is told by the issuer when a key is signed out, and keeps that for as
///   long as a pass of the key could still be shown.
///
/// The last rule is there because a committee vouches for every state its
/// shard went through: the proof of a pass from before the key was signed
/// out checks out as well after.
///
/// The model:
///
/// - Two issuers. The first is honest. The second, which the space may
///   trust too, is an operator's own, and records whatever it likes: whom
///   it names is someone else than any of the first's, as a caller's
///   principal is made of the issuer and the person.
/// - One space with two shards, of which one at a time holds the keys that
///   requests are for, and another space for which passes are made too.
/// - An adversary, who holds a session key of its own, sees every pass and
///   every proof, and shows them in any order as often as it likes. What it
///   cannot do is sign with a key it does not hold, or forge a committee's
///   word.
/// - An issuer's clock and a shard's, with any skew between them. The clock
///   of the shard the keys go to is not behind that of the one they come
///   from, as in `letters/letters.qnt`.
///
/// The properties are that no one speaks as someone else, in either
/// direction: an adversary not as another person, and no person unawares as
/// the adversary, who would then read what they write. And that a key
/// speaks for no one once the shard was told that it is signed out, or its
/// pass ended, or the space trusts its issuer no more.
module signin {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// How long a pass lasts from when it is made.
  const Life: int
  /// The latest moment a clock reaches.
  const MaxClock: int

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// That `key` speaks for `person` of `issuer` in `space` until `until`.
  type Pass = { issuer: int, person: int, space: int, key: int, until: int }

  /// That no pass of `key` from `issuer` is to be taken, of which the last
  /// ends at `until`.
  type Farewell = { issuer: int, key: int, until: int }

  /// Whom a shard keeps that a key speaks for.
  type Session = { issuer: int, person: int, until: int }

  /// A request a shard ran: whose key signed it, and whom the app was told
  /// called.
  type Call = { key: int, issuer: int, person: int, at: int }

  /// The issuer that is honest, and the one that need not be.
  pure val Honest = 1
  pure val Other = 2
  /// The people: the adversary, and two others.
  pure val Mallory = 0
  pure val People = Set(0, 1, 2)
  /// Each session key's holder: every person has one.
  pure val Keys = Set(10, 11, 12)
  pure def holder(key: int): int = key - 10
  /// The space of the app, and another.
  pure val Here = 1
  pure val Spaces = Set(1, 2)
  pure val Shards = Set(1, 2)

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The honest issuer's clock.
  var issuing: int
  /// The clock of the shard that holds the keys.
  var clock: int
  /// The passes that some state of their issuer's shard attests.
  var passes: Set[Pass]
  /// The keys the honest issuer signed out, which it makes no pass for again.
  var out: Set[int]
  /// The farewells that some state of their issuer's shard attests.
  var farewells: Set[Farewell]
  /// The issuers the space trusts.
  var trusted: Set[int]
  /// The shard that holds the keys requests are for.
  var home: int
  /// Whom each shard keeps that each key speaks for.
  var sessions: int -> (int -> Session)
  /// The farewells each shard keeps.
  var ended: int -> Set[Farewell]
  /// History: the farewells that a shard took while it held the keys.
  var heard: Set[(int, int)]
  /// History: what the app was told, and whether a key spoke after the
  /// shard had heard that the honest issuer signed it out, or while its
  /// issuer was not trusted. The other may vouch for a key again that it
  /// signed out.
  var calls: Set[Call]
  var spokeAfter: bool

  /// What is as it was unless an action says otherwise.
  action issuerRests: bool = all {
    issuing' = issuing,
    passes' = passes,
    out' = out,
    farewells' = farewells,
  }
  action shardRests: bool = all {
    clock' = clock,
    trusted' = trusted,
    home' = home,
    sessions' = sessions,
    ended' = ended,
    heard' = heard,
  }
  action historyRests: bool = all {
    calls' = calls,
    spokeAfter' = spokeAfter,
  }

  // ------------------------------------------------------------------
  // The issuers
  // ------------------------------------------------------------------

  /// `person` signs in to `space` at the honest issuer, with `key`, which
  /// signs what asks for it. A key speaks for one person in one space, so
  /// that no two spaces see the same.
  action signIn(person: int, space: int, key: int): bool = all {
    holder(key) == person,
    not(out.contains(key)),
    passes.forall(pass =>
      pass.issuer == Honest and pass.key == key implies
        pass.person == person and pass.space == space),
    passes' = passes.union(Set({
      issuer: Honest, person: person, space: space, key: key, until: issuing + Life
    })),
    issuing' = issuing,
    out' = out,
    farewells' = farewells,
    shardRests,
    historyRests,
  }

  /// `key` is signed out at the honest issuer, which tells the space.
  action signOut(key: int): bool = {
    val made = passes.filter(pass => pass.issuer == Honest and pass.key == key)
    all {
      made != Set(),
      not(out.contains(key)),
      out' = out.union(Set(key)),
      farewells' = farewells.union(Set({
        issuer: Honest, key: key,
        until: made.map(pass => pass.until).fold(0, (a, b) => if (a > b) a else b)
      })),
      passes' = passes,
      issuing' = issuing,
      shardRests,
      historyRests,
    }
  }

  /// The other issuer records a pass or a farewell of its own, true or not.
  action invent(person: int, space: int, key: int, until: int): bool = all {
    passes' = passes.union(Set({
      issuer: Other, person: person, space: space, key: key, until: until
    })),
    issuing' = issuing,
    out' = out,
    farewells' = farewells,
    shardRests,
    historyRests,
  }
  action dismiss(key: int, until: int): bool = all {
    farewells' = farewells.union(Set({ issuer: Other, key: key, until: until })),
    passes' = passes,
    issuing' = issuing,
    out' = out,
    shardRests,
    historyRests,
  }

  // ------------------------------------------------------------------
  // The shards
  // ------------------------------------------------------------------

  /// The farewells of `kept` that still matter at `moment`.
  def lasting(kept: Set[Farewell], moment: int): Set[Farewell] =
    kept.filter(farewell => moment <= farewell.until)

  /// Whether `kept` takes back the passes of `key` from `issuer`.
  def takenBack(kept: Set[Farewell], issuer: int, key: int): bool =
    kept.exists(farewell => farewell.issuer == issuer and farewell.key == key)

  /// `by` sends a request with `pass`, whose proof checks out, signed by the
  /// key it names. People show what they were given when they signed in.
  action show(by: int, pass: Pass): bool = all {
    by != Mallory implies pass.issuer == Honest and pass.person == by,
    passes.contains(pass),
    holder(pass.key) == by,
    pass.space == Here,
    trusted.contains(pass.issuer),
    clock <= pass.until,
    not(takenBack(ended.get(home), pass.issuer, pass.key)),
    sessions' = sessions.setBy(home, kept => kept.put(pass.key, {
      issuer: pass.issuer, person: pass.person, until: pass.until
    })),
    ended' = ended,
    clock' = clock,
    trusted' = trusted,
    home' = home,
    heard' = heard,
    issuerRests,
    historyRests,
  }

  /// The shard is brought `farewell`, with its proof.
  action hear(farewell: Farewell): bool = all {
    farewells.contains(farewell),
    trusted.contains(farewell.issuer),
    clock <= farewell.until,
    ended' = ended.setBy(home, kept => lasting(kept, clock).union(Set(farewell))),
    sessions' = sessions.setBy(home, kept => without(kept, Set(farewell))),
    heard' = heard.union(Set((farewell.issuer, farewell.key))),
    clock' = clock,
    trusted' = trusted,
    home' = home,
    issuerRests,
    historyRests,
  }

  /// `kept` without the sessions that `gone` takes back.
  def without(kept: int -> Session, gone: Set[Farewell]): int -> Session =
    kept.keys().filter(key => not(takenBack(gone, kept.get(key).issuer, key)))
      .mapBy(key => kept.get(key))

  /// A request signed by `key` alone: the shard knows whom it speaks for.
  action speak(key: int): bool = all {
    sessions.get(home).keys().contains(key),
    val session = sessions.get(home).get(key)
    all {
      clock <= session.until,
      trusted.contains(session.issuer),
      calls' = calls.union(Set({
        key: key, issuer: session.issuer, person: session.person, at: clock
      })),
      spokeAfter' = (spokeAfter
        or session.issuer == Honest and heard.contains((Honest, key))
        or not(trusted.contains(session.issuer))),
    },
    issuerRests,
    shardRests,
  }

  /// The keys go to the other shard, whose clock is at `moment`, with the
  /// farewells. The sessions stay behind: whoever has one shows its pass
  /// again.
  action give(moment: int): bool = {
    val other = 3 - home
    all {
      moment >= clock,
      clock' = moment,
      home' = other,
      ended' = ended.setBy(other, kept => lasting(kept.union(ended.get(home)), moment)),
      sessions' = sessions.setBy(other, kept => without(kept, ended.get(home))),
      trusted' = trusted,
      heard' = heard,
      issuerRests,
      historyRests,
    }
  }

  /// The space trusts `issuer` no more, or again.
  action trust(issuers: Set[int]): bool = all {
    trusted' = issuers,
    clock' = clock,
    home' = home,
    sessions' = sessions,
    ended' = ended,
    heard' = heard,
    issuerRests,
    historyRests,
  }

  action tickIssuer(moment: int): bool = all {
    moment > issuing,
    issuing' = moment,
    passes' = passes,
    out' = out,
    farewells' = farewells,
    shardRests,
    historyRests,
  }

  action tick(moment: int): bool = all {
    moment > clock,
    clock' = moment,
    trusted' = trusted,
    home' = home,
    sessions' = sessions,
    ended' = ended.setBy(home, kept => lasting(kept, moment)),
    heard' = heard,
    issuerRests,
    historyRests,
  }

  action init: bool = all {
    issuing' = 0,
    clock' = 0,
    passes' = Set(),
    out' = Set(),
    farewells' = Set(),
    trusted' = Set(Honest, Other),
    home' = 1,
    sessions' = Shards.mapBy(_ => Map()),
    ended' = Shards.mapBy(_ => Set()),
    heard' = Set(),
    calls' = Set(),
    spokeAfter' = false,
  }

  action step: bool = {
    nondet person = People.oneOf()
    nondet space = Spaces.oneOf()
    nondet key = Keys.oneOf()
    nondet moment = 0.to(MaxClock).oneOf()
    nondet until = 0.to(MaxClock + Life).oneOf()
    nondet issuers = Set(Set(Honest), Set(Other), Set(Honest, Other)).oneOf()
    any {
      signIn(person, space, key),
      signOut(key),
      invent(person, space, key, until),
      dismiss(key, until),
      all {
        passes != Set(),
        {
          nondet pass = passes.oneOf()
          any { show(person, pass), show(holder(pass.key), pass) }
        },
      },
      all {
        farewells != Set(),
        {
          nondet farewell = farewells.oneOf()
          hear(farewell)
        },
      },
      speak(key),
      give(moment),
      trust(issuers),
      tickIssuer(moment),
      tick(moment),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Whom the honest issuer vouches for is who signed.
  val noneSpeaksForAnother: bool =
    calls.forall(call => call.issuer == Honest implies call.person == holder(call.key))

  /// No person speaks as anyone but who they signed in as.
  val noneSpeaksUnawares: bool = calls.forall(call =>
    holder(call.key) != Mallory implies
      call.issuer == Honest and call.person == holder(call.key))

  /// Each was vouched for, for this space, at the time.
  val allVouchedFor: bool = calls.forall(call => passes.exists(pass => all {
    pass.issuer == call.issuer,
    pass.person == call.person,
    pass.key == call.key,
    pass.space == Here,
    call.at <= pass.until,
  }))

  /// A key signed out stays so wherever the keys go.
  val outStaysOut: bool = not(spokeAfter)

  /// The honest issuer's keys tell no two spaces of one person.
  val keysTellNothing: bool = passes.forall(a => passes.forall(b =>
    a.issuer == Honest and b.issuer == Honest and a.key == b.key implies
      a.space == b.space and a.person == b.person))

  val safety: bool = and {
    noneSpeaksForAnother,
    noneSpeaksUnawares,
    allVouchedFor,
    outStaysOut,
    keysTellNothing,
  }

  // Witnesses: a simulation finds a state where each is false.
  val spoken: bool = not(calls.exists(call => call.issuer == Honest))
  val othersSpoken: bool = not(calls.exists(call => call.issuer == Other))
  val heardOut: bool = not(heard.contains((Honest, 11)))
  val spokenElsewhere: bool = not(home == 2 and sessions.get(2).keys() != Set())
}

/// Passes that last 2.
module s2 {
  import signin(Life = 2, MaxClock = 5).*

  /// What the honest issuer gives person 1, who signs in at 0.
  pure val mine: Pass = { issuer: Honest, person: 1, space: Here, key: 11, until: 2 }
  run entered = init.then(signIn(1, Here, 11)).then(show(1, mine))

  /// A pass is shown once, and its key speaks until it ends.
  run aKeySpeaksUntilItsPassEndsTest =
    entered
      .then(speak(11))
      .then(tick(2))
      .then(speak(11))
      .then(all {
        assert(calls.map(call => (call.person, call.at)) == Set((1, 0), (1, 2))),
        tick(3),
      })
      .then(all { assert(safety), speak(11) })
      .fail()

  /// Its issuer renews it, and the key speaks on.
  run aPassIsRenewedTest =
    entered
      .then(tickIssuer(2))
      .then(signIn(1, Here, 11))
      .then(tick(3))
      .then(show(1, { until: 4, ...mine }))
      .then(speak(11))
      .then(all { assert(safety), tick(4) })

  /// One that ended is not taken.
  run aPassThatEndedIsNotShownTest = init.then(signIn(1, Here, 11)).then(tick(3)).then(show(1, mine)).fail()

  /// Who sees a pass cannot show it.
  run anotherDoesNotShowAPassTest = init.then(signIn(1, Here, 11)).then(show(Mallory, mine)).fail()

  /// Nor one that no issuer made.
  run nothingUnprovedIsTakenTest = init.then(signIn(2, Here, 12)).then(show(1, mine)).fail()

  /// Nor can they have a key they do not hold speak for them.
  run aKeyIsSignedInByItsHolderTest = init.then(signIn(Mallory, Here, 11)).fail()
  run aKeyIsBoundByItsHolderTest =
    init
      .then(invent(Mallory, Here, 11, 2))
      .then(show(Mallory, { issuer: Other, person: Mallory, space: Here, key: 11, until: 2 }))
      .fail()

  /// An operator's issuer names its own people, and no one else's.
  run anotherIssuersPersonIsAnotherTest =
    init
      .then(invent(1, Here, 10, 2))
      .then(show(Mallory, { issuer: Other, person: 1, space: Here, key: 10, until: 2 }))
      .then(speak(10))
      .then(all { assert(calls.forall(call => call.issuer == Other)), assert(safety), tick(1) })

  /// A pass for another space is not taken, nor one key's for two spaces.
  run aPassIsForOneSpaceTest =
    init.then(signIn(1, 2, 11)).then(show(1, { space: 2, ...mine })).fail()
  run aKeyIsForOneSpaceTest = init.then(signIn(1, 2, 11)).then(signIn(1, Here, 11)).fail()

  /// Once the shard heard a key was signed out, the key speaks no more, and
  /// its pass is not taken again, there or where the keys go.
  run aKeySignedOutSpeaksNoMoreTest =
    entered.then(signOut(11)).then(hear({ issuer: Honest, key: 11, until: 2 })).then(speak(11)).fail()
  run aPassTakenBackIsNotShownAgainTest =
    entered.then(signOut(11)).then(hear({ issuer: Honest, key: 11, until: 2 })).then(show(1, mine)).fail()
  run aPassTakenBackIsNotShownLaterTest =
    entered
      .then(signOut(11))
      .then(hear({ issuer: Honest, key: 11, until: 2 }))
      .then(tick(2))
      .then(show(1, mine))
      .fail()
  run aPassTakenBackIsNotShownElsewhereTest =
    entered
      .then(signOut(11))
      .then(hear({ issuer: Honest, key: 11, until: 2 }))
      .then(give(1))
      .then(show(1, mine))
      .fail()
  /// Nor does a session speak that the other shard kept from before.
  run aSessionLeftBehindEndsTest =
    entered
      .then(give(0))
      .then(show(1, mine))
      .then(signOut(11))
      .then(hear({ issuer: Honest, key: 11, until: 2 }))
      .then(give(1))
      .then(speak(11))
      .fail()

  /// It is made no pass again.
  run aKeySignedOutIsNotSignedInTest = entered.then(signOut(11)).then(signIn(1, Here, 11)).fail()

  /// An issuer signs out no one of another's.
  run anotherIssuerSignsNoOneOutTest =
    entered
      .then(dismiss(11, 2))
      .then(hear({ issuer: Other, key: 11, until: 2 }))
      .then(speak(11))
      .then(all { assert(safety), tick(1) })

  /// People of an issuer no longer trusted are not let in, nor stay.
  run anIssuerNotTrustedLetsNoOneInTest =
    init.then(signIn(1, Here, 11)).then(trust(Set(Other))).then(show(1, mine)).fail()
  run anIssuerNotTrustedKeepsNoOneInTest = entered.then(trust(Set(Other))).then(speak(11)).fail()
}
