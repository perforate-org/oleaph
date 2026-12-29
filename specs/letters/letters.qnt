// -*- mode: Bluespec; -*-

/// Messages between apps on two Byzantine fault tolerant shards, carried
/// with proofs (`crates/replication/bft/src/replica/rules/apps/letters.rs`,
/// and the node's outcall chore in
/// `crates/node/src/chores/outcall/shared.rs`).
///
/// No shard takes the word of whoever carries a message. The sending shard
/// attests each message in its outbox, and the receiving shard what each it
/// was brought came to; the committee of each vouches for every state its
/// shard went through, so that either may be shown long after. The
/// receiving shard, as it is brought a message at its own clock:
///
/// - changes nothing for one it still keeps what it came to;
/// - else runs the call, if the message's moment has not passed, and keeps
///   what it came to until `Memory` after the moment;
/// - else refuses it, as expired while it would still keep what it came
///   to had it run, as forgotten after, and keeps that as long from then
///   on.
///
/// A message may reach keys of further shards. The receiving shard then
/// keeps it (`Handlers::owe_message`) for its members to run across them, in
/// two phases (`ahead/ahead.qnt`): it prepares its part, before the message's
/// moment passes, only of the call that very message makes, and runs it as
/// the part commits, whenever that is. It refuses the message as above once
/// the moment passed, but not while a part that takes it is undecided
/// (`KvState::became`).
///
/// The keys a message is for may go to another shard (`convey/convey.qnt`),
/// which is the receiving one from then on. What messages came to stays
/// behind, so the shard gives no keys away while it still keeps what any
/// message for them came to (`Letters::is_for`), and takes no message for
/// keys it holds still for a handover, which is one step here. Nor does it
/// give them while a part takes one (`Locks::contends`); one it only keeps to
/// be run, it forgets, and the shard the keys go to is brought it.
///
/// One proof may bring several messages, or several replies
/// (`Carried::Sent`, `Carried::Taken`): it is of one state, which shows each
/// of them alike. A shard takes each as if it were brought alone, one after
/// another, so that the steps here are of one.
///
/// The model:
///
/// - One sending shard and one receiving shard, each with a clock that
///   never goes back, and any skew between the two, as in
///   `messages/messages.qnt`. The clock of a shard the keys go to is not
///   behind that of the one they come from: were it, it could tell a
///   message forgotten just then late, and were it `Memory` behind, run it
///   again. That a shard applies each block once and
///   alike on every member is `dag/dag.qnt`'s.
/// - Whoever carries is an adversary: it brings any message, sent or not,
///   and any reply, given or not, in any order and as often as it likes,
///   or brings none. What it cannot do is forge a committee's word.
/// - What the receiving shard keeps stands for its record of the messages
///   it took too (`Received` in `crates/storage/src/command/kept/received.rs`),
///   which it forgets no later.
///
/// The properties are that a message runs at most once, that none runs that
/// no app sent, and that what the sending app is told is true.
module letters {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The messages.
  const Ids: Set[int]
  /// Those that reach keys of further shards.
  const Wide: Set[int]
  /// How long after it is sent a message may be taken (`LIFE`).
  const Life: int
  /// How long after its moment the receiving shard keeps what a message
  /// came to (`KEEPS`).
  const Memory: int
  /// The latest moment either clock reaches.
  const MaxClock: int

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// What a message came to, as the sending app is told it.
  type Told =
    | Replied
    | Late
    | Unknown

  /// A message and its moment.
  type Letter = { id: int, until: int }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The sending shard's clock.
  var sending: int
  /// The receiving shard's clock.
  var receiving: int
  /// The messages sent whose reply has not come, each with its moment.
  var outbox: int -> int
  /// The messages some state of the sending shard attests.
  var attestedSent: Set[Letter]
  /// What the receiving shard keeps of the messages it was brought, each
  /// with the moment it forgets it after.
  var came: int -> { fate: Told, until: int }
  /// The messages it keeps to be run across shards.
  var owed: Set[Letter]
  /// Those of which it prepared a part that is not decided.
  var prepared: Set[int]
  /// What some state of the receiving shard attests messages came to.
  var attestedCame: Set[(int, Told)]
  /// How many times each message ran.
  var runs: int -> int
  /// What the sending app was told of each message.
  var told: int -> Told

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  /// A call on the sending shard sends `id`.
  action send(id: int): bool = all {
    attestedSent.forall(letter => letter.id != id),
    outbox' = outbox.put(id, sending + Life),
    attestedSent' = attestedSent.union(Set({ id: id, until: sending + Life })),
    came' = came,
    owed' = owed,
    prepared' = prepared,
    attestedCame' = attestedCame,
    runs' = runs,
    told' = told,
    sending' = sending,
    receiving' = receiving,
  }

  /// The messages it still keeps what they came to.
  def kept: Set[int] = came.keys().filter(id => not(receiving > came.get(id).until))

  /// The receiving shard keeps that `letter` came to `fate`, and it ran if it
  /// has a reply.
  action comes(letter: Letter, fate: Told): bool = {
    val remembered = kept.mapBy(id => came.get(id))
    val moment = if (receiving > letter.until) receiving else letter.until
    all {
      came' = remembered.put(letter.id, { fate: fate, until: moment + Memory }),
      attestedCame' = attestedCame.union(Set((letter.id, fate))),
      runs' = runs.setBy(letter.id, n => if (fate == Replied) n + 1 else n),
    }
  }

  /// How it refuses `letter`, whose moment passed.
  def refusal(letter: Letter): Told =
    if (receiving > letter.until + Memory) Unknown else Late

  /// Someone brings the receiving shard `letter`, with a proof if there is
  /// one (`Letters::read`, then `Letters::keep`).
  action bring(letter: Letter): bool = {
    val wide = Wide.contains(letter.id)
    all {
      attestedSent.contains(letter),
      if (kept.contains(letter.id) or wide) all {
        came' = kept.mapBy(id => came.get(id)),
        attestedCame' = attestedCame,
        runs' = runs,
      } else comes(letter, if (receiving > letter.until) refusal(letter) else Replied),
      owed' = if (wide and not(kept.contains(letter.id))) owed.union(Set(letter)) else owed,
      prepared' = prepared,
      outbox' = outbox,
      attestedSent' = attestedSent,
      told' = told,
      sending' = sending,
      receiving' = receiving,
    }
  }

  /// The receiving shard is sent its part of a call across shards that
  /// takes `letter` (`Handlers::owes`, then `KvState::run_ahead`).
  action prepare(letter: Letter): bool = all {
    owed.contains(letter),
    not(prepared.contains(letter.id)),
    receiving <= letter.until,
    prepared' = prepared.union(Set(letter.id)),
    owed' = owed,
    outbox' = outbox,
    attestedSent' = attestedSent,
    came' = came,
    attestedCame' = attestedCame,
    runs' = runs,
    told' = told,
    sending' = sending,
    receiving' = receiving,
  }

  /// The part that takes `letter` is decided: it `commits`, or aborts.
  action decide(letter: Letter, commits: bool): bool = all {
    prepared.contains(letter.id),
    attestedSent.contains(letter),
    prepared' = prepared.exclude(Set(letter.id)),
    if (commits) all {
      comes(letter, Replied),
      owed' = owed.exclude(Set(letter)),
    } else all {
      came' = came,
      attestedCame' = attestedCame,
      runs' = runs,
      owed' = owed,
    },
    outbox' = outbox,
    attestedSent' = attestedSent,
    told' = told,
    sending' = sending,
    receiving' = receiving,
  }

  /// The receiving shard gives up `letter`, which did not run in time
  /// (`Handlers::settle`).
  action lapse(letter: Letter): bool = all {
    owed.contains(letter),
    not(prepared.contains(letter.id)),
    receiving > letter.until,
    comes(letter, refusal(letter)),
    owed' = owed.exclude(Set(letter)),
    prepared' = prepared,
    outbox' = outbox,
    attestedSent' = attestedSent,
    told' = told,
    sending' = sending,
    receiving' = receiving,
  }

  /// Someone brings the sending shard that `id` came to `fate`, with a proof
  /// if there is one: the app is told, if it awaits a reply still.
  action hand(id: int, fate: Told): bool = all {
    attestedCame.contains((id, fate)),
    outbox.keys().contains(id),
    outbox' = outbox.keys().exclude(Set(id)).mapBy(k => outbox.get(k)),
    told' = told.put(id, fate),
    attestedSent' = attestedSent,
    came' = came,
    owed' = owed,
    prepared' = prepared,
    attestedCame' = attestedCame,
    runs' = runs,
    sending' = sending,
    receiving' = receiving,
  }

  /// The sending shard's clock moves on to `moment`.
  action tickSending(moment: int): bool = all {
    moment > sending,
    sending' = moment,
    receiving' = receiving,
    outbox' = outbox,
    attestedSent' = attestedSent,
    came' = came,
    owed' = owed,
    prepared' = prepared,
    attestedCame' = attestedCame,
    runs' = runs,
    told' = told,
  }

  /// The receiving shard's clock moves on to `moment`, on its own.
  action tick(moment: int): bool = all {
    moment > receiving,
    receiving' = moment,
    sending' = sending,
    outbox' = outbox,
    attestedSent' = attestedSent,
    came' = came,
    owed' = owed,
    prepared' = prepared,
    attestedCame' = attestedCame,
    runs' = runs,
    told' = told,
  }

  /// The keys the messages are for go to a shard whose clock is at
  /// `moment` (`Apps::holds_back`).
  action give(moment: int): bool = all {
    moment >= receiving,
    came.keys().forall(id => receiving > came.get(id).until),
    prepared == Set(),
    came' = Map(),
    owed' = Set(),
    prepared' = prepared,
    receiving' = moment,
    sending' = sending,
    outbox' = outbox,
    attestedSent' = attestedSent,
    attestedCame' = attestedCame,
    runs' = runs,
    told' = told,
  }

  action init: bool = all {
    sending' = 0,
    receiving' = 0,
    outbox' = Map(),
    attestedSent' = Set(),
    came' = Map(),
    owed' = Set(),
    prepared' = Set(),
    attestedCame' = Set(),
    runs' = Ids.mapBy(_ => 0),
    told' = Map(),
  }

  action step: bool = {
    nondet id = Ids.oneOf()
    nondet until = 0.to(MaxClock + Life).oneOf()
    nondet fate = Set(Replied, Late, Unknown).oneOf()
    nondet moment = 0.to(MaxClock).oneOf()
    nondet commits = Set(true, false).oneOf()
    any {
      send(id),
      bring({ id: id, until: until }),
      // Of what it keeps, for calls across shards to come about more often.
      all {
        owed != Set(),
        {
          nondet letter = owed.oneOf()
          any { prepare(letter), decide(letter, commits), lapse(letter) }
        },
      },
      hand(id, fate),
      tickSending(moment),
      tick(moment),
      give(moment),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/apps.md#byzantine-fault-tolerant-spaces
  //# A message to an app on another shard carries a proof that the sending
  //# committee sent it, and the receiving shard runs it once.
  /// No message runs twice.
  val atMostOnce: bool = Ids.forall(id => runs.get(id) <= 1)

  //= docs/apps.md#byzantine-fault-tolerant-spaces
  //# A message to an app on another shard carries a proof that the sending
  //# committee sent it, and the receiving shard runs it once.
  /// None runs that no app sent.
  val ranWasSent: bool = Ids.forall(id =>
    runs.get(id) > 0 implies attestedSent.exists(letter => letter.id == id))

  /// A reply means the message ran; `Late` that it never ran, which it
  /// then never does, since a run would break this later.
  val toldTruly: bool =
    told.keys().forall(id => match told.get(id) {
      | Replied => runs.get(id) == 1
      | Late => runs.get(id) == 0
      | Unknown => true
    })

  val safety: bool = atMostOnce and ranWasSent and toldTruly

  // Witnesses: a simulation finds a state where each is false.
  val repliedOnce: bool = not(told.keys().exists(id => told.get(id) == Replied))
  val toldLate: bool = not(told.keys().exists(id => told.get(id) == Late))
  val toldUnknown: bool = not(told.keys().exists(id => told.get(id) == Unknown))
  val ranLate: bool = not(attestedSent.exists(letter =>
    prepared.contains(letter.id) and receiving > letter.until))
}

/// Two messages that live 2, whose replies are kept 2 more.
module l2 {
  import letters(Ids = Set(1, 2), Wide = Set(), Life = 2, Memory = 2, MaxClock = 8).*

  /// A message brought twice runs once, and its reply is handed on.
  run aMessageBroughtTwiceRunsOnceTest =
    init
      .then(send(1))
      .then(bring({ id: 1, until: 2 }))
      .then(bring({ id: 1, until: 2 }))
      .then(all { assert(runs.get(1) == 1), hand(1, Replied) })
      .then(all { assert(told.get(1) == Replied), assert(safety), tick(1) })

  /// One that ran and is brought again after its moment is not late.
  run aMessageThatRanIsNotLateTest =
    init
      .then(send(1))
      .then(bring({ id: 1, until: 2 }))
      .then(tick(4))
      .then(bring({ id: 1, until: 2 }))
      .then(all { assert(attestedCame == Set((1, Replied))), assert(safety), tick(5) })

  /// One brought again once what it came to is forgotten runs no more, and
  /// the first reply, shown late, is still true.
  run aForgottenMessageRunsNoMoreTest =
    init
      .then(send(1))
      .then(bring({ id: 1, until: 2 }))
      .then(tick(5))
      .then(bring({ id: 1, until: 2 }))
      .then(all {
        assert(runs.get(1) == 1),
        assert(attestedCame == Set((1, Replied), (1, Unknown))),
        hand(1, Replied),
      })
      .then(all { assert(safety), tick(6) })

  /// One first brought after its moment is late, and never runs after.
  run aLateMessageNeverRunsTest =
    init
      .then(send(1))
      .then(tick(3))
      .then(bring({ id: 1, until: 2 }))
      .then(all { assert(attestedCame == Set((1, Late))), hand(1, Late) })
      .then(tick(6))
      .then(bring({ id: 1, until: 2 }))
      .then(all { assert(runs.get(1) == 0), assert(safety), tick(7) })

  /// Keys go to no other shard while a message that came for them is
  /// remembered, and one brought to the shard they went to runs no more.
  run keysAMessageCameForStayTest =
    init
      .then(send(1))
      .then(bring({ id: 1, until: 2 }))
      .then(tick(4))
      .then(give(4))
      .fail()
  run aMessageRunsNoMoreWhereItsKeysWentTest =
    init
      .then(send(1))
      .then(bring({ id: 1, until: 2 }))
      .then(tick(5))
      .then(give(5))
      .then(bring({ id: 1, until: 2 }))
      .then(all { assert(attestedCame == Set((1, Replied), (1, Unknown))), assert(safety), tick(6) })

  /// A message that waited for a handover runs where its keys went.
  run aMessageRunsWhereItsKeysWentTest =
    init
      .then(send(1))
      .then(give(1))
      .then(bring({ id: 1, until: 2 }))
      .then(all { assert(runs.get(1) == 1), assert(safety), tick(2) })

  /// A message no app sent, and a reply no shard gave, are not taken.
  run nothingUnprovedIsTakenTest =
    init
      .then(send(1))
      .then(bring({ id: 2, until: 2 }))
      .fail()
  run noReplyUnprovedIsTakenTest =
    init
      .then(send(1))
      .then(hand(1, Replied))
      .fail()
}

/// The same, of which the second reaches further shards.
module w2 {
  import letters(Ids = Set(1, 2), Wide = Set(2), Life = 2, Memory = 2, MaxClock = 8).*

  pure val two: Letter = { id: 2, until: 2 }

  run brought = init.then(send(2)).then(bring(two))

  /// It runs as the part that takes it commits, and once.
  run aMessageRunsAcrossShardsOnceTest =
    brought
      .then(all { assert(runs.get(2) == 0 and attestedCame == Set()), prepare(two) })
      .then(bring(two))
      .then(decide(two, true))
      .then(bring(two))
      .then(all { assert(runs.get(2) == 1 and owed == Set()), hand(2, Replied) })
      .then(all { assert(told.get(2) == Replied), assert(safety), tick(1) })

  /// A part that aborts took nothing: another takes it.
  run anAbortedPartTakesNoMessageTest =
    brought
      .then(prepare(two))
      .then(decide(two, false))
      .then(prepare(two))
      .then(decide(two, true))
      .then(all { assert(runs.get(2) == 1), assert(safety), tick(1) })

  /// One prepared in time is not refused while that is undecided, though its
  /// moment passed.
  run aMessageAPartTakesIsNotLateTest =
    brought.then(prepare(two)).then(tick(3)).then(lapse(two)).fail()
  run aMessageAPartTookLateIsAnsweredTest =
    brought
      .then(prepare(two))
      .then(tick(3))
      .then(decide(two, true))
      .then(hand(2, Replied))
      .then(all { assert(told.get(2) == Replied), assert(safety), tick(4) })

  /// One that did not run in time is late, and never runs after.
  run aMessageThatLapsedNeverRunsTest =
    brought
      .then(tick(3))
      .then(lapse(two))
      .then(all { assert(attestedCame == Set((2, Late))), hand(2, Late) })
      .then(tick(6))
      .then(bring(two))
      .then(prepare(two))
      .fail()

  /// Nor is it prepared past its moment, or by two calls at a time.
  run aLateMessageIsNotPreparedTest = brought.then(tick(3)).then(prepare(two)).fail()
  run aMessageIsTakenByOneCallAtATimeTest = brought.then(prepare(two)).then(prepare(two)).fail()

  /// One no app sent is prepared nowhere.
  run nothingUnprovedIsPreparedTest = init.then(send(2)).then(prepare(two)).fail()

  /// Its keys go nowhere while a part takes it; else it runs where they went.
  run keysAPartTakesAMessageForStayTest = brought.then(prepare(two)).then(give(1)).fail()
  run aWaitingMessageRunsWhereItsKeysWentTest =
    brought
      .then(give(1))
      .then(all { assert(owed == Set()), bring(two) })
      .then(prepare(two))
      .then(decide(two, true))
      .then(all { assert(runs.get(2) == 1), assert(safety), tick(2) })
}
