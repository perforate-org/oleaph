// -*- mode: Bluespec; -*-

/// Signing in with an app that vouches for people, as Oleaph ID does.
///
/// An *issuer* is an app that checks who someone is and then records, in
/// the state its shard's committee vouches for, that a session key speaks
/// for one of its people in one space until a moment: its *word*. The
/// session key signs requests to the apps of that space, each with the word
/// beside it. The shard that takes them
///
/// - keeps a word only once it was brought the proof of it, by whomever, and
///   only of an issuer that the space trusts, for this space, that has not
///   ended and was not taken back;
/// - takes a request only under a word that it keeps, and only if what the
///   key signed names the caller whom the word does;
/// - is told that a word was taken back, by the issuer or by the word's own key,
///   and keeps that for as long as the word could still be brought.
///
/// The last rule is there because a committee vouches for every state its
/// shard went through: the proof of a word from before it was taken back
/// checks out as well after.
///
/// The model:
///
/// - Two issuers. The first is honest. The second, which the space may
///   trust too, is an operator's own, and records whatever it likes: whom
///   it names is someone else than any of the first's, as a caller's
///   principal is made of the issuer and the person.
/// - One space with two shards, of which one at a time holds the keys that
///   requests are for, and another space for which words are given too.
/// - An adversary, who holds a session key of its own, sees every word, every
///   proof and every request, and sends them in any order as often as it likes,
///   a request also under another word than it was made with. What it cannot do
///   is sign with a key it does not hold, or forge a committee's attestation.
/// - An issuer's clock and a shard's, with any skew between them. The clock
///   of the shard the keys go to is not behind that of the one they come
///   from, as in `letters/letters.qnt`.
///
/// The properties are that no one speaks as someone else, in either
/// direction: an adversary not as another person, and no person unawares as
/// the adversary, who would then read what they write. And that a key
/// speaks for no one once the shard was told that its word was taken back, or
/// its word ended, or the space trusts its issuer no more.
module signin {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// How long a word lasts from when it is given.
  const Life: int
  /// The latest moment a clock reaches.
  const MaxClock: int

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// That `key` speaks for `person` of `issuer` in `space` until `until`.
  type Word = { issuer: int, person: int, space: int, key: int, until: int }

  /// What a key signs to make a request, which names whose it is.
  type Signed = { key: int, issuer: int, person: int }

  /// A request a shard ran: whose key signed it, and whom the app was told
  /// called.
  type Call = { key: int, issuer: int, person: int, at: int }

  /// The issuer that is honest, and the one that need not be.
  pure val Honest = 1
  pure val Other = 2
  /// The people: the adversary, and two others.
  pure val Mallory = 0
  pure val People = Set(0, 1, 2)
  /// Each session key's holder: every person has one, and person 1 another.
  pure val Keys = Set(10, 11, 12, 21)
  pure def holder(key: int): int = key % 10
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
  /// The words that some state of their issuer's shard attests.
  var words: Set[Word]
  /// Those of them that a later state says are taken back.
  var withdrawn: Set[Word]
  /// The issuers the space trusts.
  var trusted: Set[int]
  /// The shard that holds the keys requests are for.
  var home: int
  /// The words each shard keeps, and those it keeps that were taken back.
  var kept: int -> Set[Word]
  var ended: int -> Set[Word]
  /// History: the words that a shard heard were taken back while it held the
  /// keys.
  var heard: Set[Word]
  /// History: what the app was told, and whether a key spoke under a word
  /// after the shard had heard that it was taken back, or while its issuer was
  /// not trusted.
  var calls: Set[Call]
  var spokeAfter: bool

  /// What is as it was unless an action says otherwise.
  action issuerRests: bool = all {
    issuing' = issuing,
    words' = words,
    withdrawn' = withdrawn,
  }
  action shardRests: bool = all {
    clock' = clock,
    trusted' = trusted,
    home' = home,
    kept' = kept,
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
  /// signs what asks for it. A key gets one word, so that no two spaces see the
  /// same, and whoever takes the word back is rid of the key.
  action signIn(person: int, space: int, key: int): bool = all {
    holder(key) == person,
    words.forall(word => not(word.issuer == Honest and word.key == key)),
    words' = words.union(Set({
      issuer: Honest, person: person, space: space, key: key, until: issuing + Life
    })),
    issuing' = issuing,
    withdrawn' = withdrawn,
    shardRests,
    historyRests,
  }

  /// The issuer of `word` takes it back.
  action signOut(word: Word): bool = all {
    words.contains(word),
    withdrawn' = withdrawn.union(Set(word)),
    words' = words,
    issuing' = issuing,
    shardRests,
    historyRests,
  }

  /// The other issuer gives a word, true or not.
  action invent(person: int, space: int, key: int, until: int): bool = all {
    words' = words.union(Set({
      issuer: Other, person: person, space: space, key: key, until: until
    })),
    issuing' = issuing,
    withdrawn' = withdrawn,
    shardRests,
    historyRests,
  }

  // ------------------------------------------------------------------
  // The shards
  // ------------------------------------------------------------------

  /// The words of `some` that still matter at `moment`.
  def lasting(some: Set[Word], moment: int): Set[Word] =
    some.filter(word => moment <= word.until)

  /// Anyone brings the shard `word`, with the proof that its issuer gave it.
  action bring(word: Word): bool = all {
    words.contains(word),
    word.space == Here,
    trusted.contains(word.issuer),
    clock <= word.until,
    not(ended.get(home).contains(word)),
    kept' = kept.setBy(home, some => some.union(Set(word))),
    ended' = ended,
    clock' = clock,
    trusted' = trusted,
    home' = home,
    heard' = heard,
    issuerRests,
    historyRests,
  }

  /// The shard hears that `word` was taken back.
  action ends(word: Word): bool = all {
    trusted.contains(word.issuer),
    clock <= word.until,
    ended' = ended.setBy(home, some => some.union(Set(word))),
    kept' = kept.setBy(home, some => some.exclude(Set(word))),
    heard' = heard.union(Set(word)),
    clock' = clock,
    trusted' = trusted,
    home' = home,
    issuerRests,
    historyRests,
  }

  /// It is brought the proof that the issuer of `word` took it back.
  action hear(word: Word): bool = all { withdrawn.contains(word), ends(word) }

  /// `by` says that `word` lets its key speak no more, signed by that key. The
  /// shard hears so only of words that it knows, or anyone could fill it with
  /// what nobody ever gave.
  action leave(by: int, word: Word): bool = all {
    holder(word.key) == by,
    kept.get(home).contains(word),
    ends(word),
  }

  /// The shard has no room and forgets `word`, which has to be brought again. It
  /// never forgets one that was taken back.
  action forget(word: Word): bool = all {
    kept.get(home).contains(word),
    kept' = kept.setBy(home, some => some.exclude(Set(word))),
    ended' = ended,
    clock' = clock,
    trusted' = trusted,
    home' = home,
    heard' = heard,
    issuerRests,
    historyRests,
  }

  /// What the adversary can show that a key signed: whatever it likes of its own,
  /// and what people signed, who ask as whom the honest issuer let their key speak
  /// for.
  def isSigned(signed: Signed): bool = or {
    holder(signed.key) == Mallory,
    words.exists(word => all {
      word.issuer == Honest,
      word.key == signed.key,
      word.issuer == signed.issuer,
      word.person == signed.person,
    }),
  }

  /// Someone sends a request with what a key `signed`, under `word`.
  action speak(signed: Signed, word: Word): bool = all {
    isSigned(signed),
    signed.key == word.key,
    (signed.issuer, signed.person) == (word.issuer, word.person),
    kept.get(home).contains(word),
    clock <= word.until,
    trusted.contains(word.issuer),
    calls' = calls.union(Set({
      key: signed.key, issuer: word.issuer, person: word.person, at: clock
    })),
    spokeAfter' = (spokeAfter or heard.contains(word) or not(trusted.contains(word.issuer))),
    issuerRests,
    shardRests,
  }

  /// The keys go to the other shard, whose clock is at `moment`, with the words
  /// that it keeps. That one may have kept some of them from before.
  action give(moment: int): bool = {
    val other = 3 - home
    val gone = lasting(ended.get(other).union(ended.get(home)), moment)
    all {
      moment >= clock,
      clock' = moment,
      home' = other,
      ended' = ended.set(other, gone),
      kept' = kept.setBy(other, some =>
        lasting(some.union(kept.get(home)), moment).exclude(gone)),
      trusted' = trusted,
      heard' = heard,
      issuerRests,
      historyRests,
    }
  }

  /// The space trusts `issuers`, and no others.
  action trust(issuers: Set[int]): bool = all {
    trusted' = issuers,
    clock' = clock,
    home' = home,
    kept' = kept,
    ended' = ended,
    heard' = heard,
    issuerRests,
    historyRests,
  }

  action tickIssuer(moment: int): bool = all {
    moment > issuing,
    issuing' = moment,
    words' = words,
    withdrawn' = withdrawn,
    shardRests,
    historyRests,
  }

  action tick(moment: int): bool = all {
    moment > clock,
    clock' = moment,
    trusted' = trusted,
    home' = home,
    kept' = kept.setBy(home, some => lasting(some, moment)),
    ended' = ended.setBy(home, some => lasting(some, moment)),
    heard' = heard,
    issuerRests,
    historyRests,
  }

  action init: bool = all {
    issuing' = 0,
    clock' = 0,
    words' = Set(),
    withdrawn' = Set(),
    trusted' = Set(Honest, Other),
    home' = 1,
    kept' = Shards.mapBy(_ => Set()),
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
    nondet issuer = Set(Honest, Other).oneOf()
    nondet issuers = Set(Set(Honest), Set(Other), Set(Honest, Other)).oneOf()
    any {
      signIn(person, space, key),
      invent(person, space, key, until),
      all {
        words != Set(),
        {
          nondet word = words.oneOf()
          any {
            signOut(word),
            bring(word),
            hear(word),
            leave(person, word),
            forget(word),
            speak({ key: word.key, issuer: word.issuer, person: word.person }, word),
            speak({ key: key, issuer: issuer, person: person }, word),
          }
        },
      },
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
  val allVouchedFor: bool = calls.forall(call => words.exists(word => all {
    word.issuer == call.issuer,
    word.person == call.person,
    word.key == call.key,
    word.space == Here,
    call.at <= word.until,
  }))

  /// A word taken back stays so wherever the keys go.
  val outStaysOut: bool = not(spokeAfter)

  /// The honest issuer's keys tell no two spaces of one person, and each has one
  /// word to take back.
  val keysTellNothing: bool = words.forall(a => words.forall(b =>
    a.issuer == Honest and b.issuer == Honest and a.key == b.key implies a == b))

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
  val heardOut: bool = not(heard.exists(word => word.issuer == Honest))
  val spokenElsewhere: bool = not(home == 2 and kept.get(2) != Set())
}

/// Words that last 2.
module s2 {
  import signin(Life = 2, MaxClock = 5).*

  /// What the honest issuer gives person 1, who signs in at 0, and what their key
  /// signs of a request.
  pure val mine: Word = { issuer: Honest, person: 1, space: Here, key: 11, until: 2 }
  pure def asks(word: Word): Signed = { key: word.key, issuer: word.issuer, person: word.person }
  run entered = init.then(signIn(1, Here, 11)).then(bring(mine))

  /// A word is brought once, and its key speaks until it ends.
  run aKeySpeaksUntilItsWordEndsTest =
    entered
      .then(speak(asks(mine), mine))
      .then(tick(2))
      .then(speak(asks(mine), mine))
      .then(all {
        assert(calls.map(call => (call.person, call.at)) == Set((1, 0), (1, 2))),
        tick(3),
      })
      .then(all { assert(safety), speak(asks(mine), mine) })
      .fail()

  /// Who stays longer gets another word, for another key.
  run someoneStaysByAnotherKeyTest =
    entered
      .then(tickIssuer(2))
      .then(signIn(1, Here, 21))
      .then(tick(3))
      .then(bring({ until: 4, key: 21, ...mine }))
      .then(speak(asks({ key: 21, ...mine }), { until: 4, key: 21, ...mine }))
      .then(all { assert(safety), tick(4) })
  run aKeyGetsOneWordTest = entered.then(tickIssuer(2)).then(signIn(1, Here, 11)).fail()

  /// One that ended is not taken.
  run aWordThatEndedIsNotTakenTest = init.then(signIn(1, Here, 11)).then(tick(3)).then(bring(mine)).fail()

  /// Nor one that no issuer gave.
  run nothingUnprovedIsTakenTest = init.then(signIn(2, Here, 12)).then(bring(mine)).fail()

  /// Nor does a word count that nobody brought.
  run aWordIsHeardFirstTest = init.then(signIn(1, Here, 11)).then(speak(asks(mine), mine)).fail()

  /// Who sees a word cannot sign under it.
  run anotherKeySignsNothingTest = entered.then(speak({ key: 10, ...asks(mine) }, mine)).fail()

  /// Nor can they have a key they do not hold speak for them: the honest issuer
  /// asks that key, and what it signs names its own caller.
  run aKeyIsSignedInByItsHolderTest = init.then(signIn(Mallory, Here, 11)).fail()
  pure val stealing: Word = { issuer: Other, person: Mallory, space: Here, key: 11, until: 2 }
  run aRequestIsNotMovedToAnotherWordTest =
    entered
      .then(invent(Mallory, Here, 11, 2))
      .then(bring(stealing))
      .then(speak(asks(mine), stealing))
      .fail()

  /// An operator's issuer names its own people, and no one else's.
  pure val theirs: Word = { issuer: Other, person: 1, space: Here, key: 10, until: 2 }
  run anotherIssuersPersonIsAnotherTest =
    init
      .then(invent(1, Here, 10, 2))
      .then(bring(theirs))
      .then(speak(asks(theirs), theirs))
      .then(all { assert(calls.forall(call => call.issuer == Other)), assert(safety), tick(1) })

  /// A word for another space is not taken, nor one key's for two spaces.
  run aWordIsForOneSpaceTest = init.then(signIn(1, 2, 11)).then(bring({ space: 2, ...mine })).fail()
  run aKeyIsForOneSpaceTest = init.then(signIn(1, 2, 11)).then(signIn(1, Here, 11)).fail()

  /// Once the shard heard that a word was taken back, its key speaks no more, and
  /// the word is not taken again, there or where the keys go.
  run out = entered.then(signOut(mine)).then(hear(mine))
  run aKeySignedOutSpeaksNoMoreTest = out.then(speak(asks(mine), mine)).fail()
  run aWordTakenBackIsNotBroughtAgainTest = out.then(bring(mine)).fail()
  run aWordTakenBackIsNotBroughtLaterTest = out.then(tick(2)).then(bring(mine)).fail()
  run aWordTakenBackIsNotBroughtElsewhereTest = out.then(give(1)).then(bring(mine)).fail()
  /// Nor does a word count that the other shard kept from before.
  run aWordLeftBehindEndsTest =
    entered
      .then(give(0))
      .then(signOut(mine))
      .then(hear(mine))
      .then(give(1))
      .then(speak(asks(mine), mine))
      .fail()

  /// Its key takes it back too, without the issuer, and nobody else does.
  run aKeyLeavesItselfTest = entered.then(leave(1, mine)).then(bring(mine)).fail()
  run anotherDoesNotSignOutTest = entered.then(leave(Mallory, mine)).fail()
  run nothingUnheardIsLeftTest = init.then(signIn(1, Here, 11)).then(leave(1, mine)).fail()

  /// A word that had to make room is brought again, unless it was taken back.
  run aWordForgottenIsBroughtAgainTest =
    entered
      .then(forget(mine))
      .then(bring(mine))
      .then(speak(asks(mine), mine))
      .then(all { assert(safety), tick(1) })
  run aWordTakenBackIsNotForgottenTest = out.then(forget(mine)).fail()

  /// People of an issuer no longer trusted are not let in, nor stay.
  run anIssuerNotTrustedLetsNoOneInTest =
    init.then(signIn(1, Here, 11)).then(trust(Set(Other))).then(bring(mine)).fail()
  run anIssuerNotTrustedKeepsNoOneInTest =
    entered.then(trust(Set(Other))).then(speak(asks(mine), mine)).fail()
}
