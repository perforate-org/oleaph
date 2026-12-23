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
/// The keys a message is for may go to another shard (`convey/convey.qnt`),
/// which is the receiving one from then on. What messages came to stays
/// behind, so the shard gives no keys away while it still keeps what any
/// message for them came to (`Letters::is_for`), and takes no message for
/// keys it holds still for a handover, which is one step here.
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
    attestedCame' = attestedCame,
    runs' = runs,
    told' = told,
    sending' = sending,
    receiving' = receiving,
  }

  /// Someone brings the receiving shard `letter`, with a proof if there is
  /// one (`Letters::read`, then `Letters::keep`).
  action bring(letter: Letter): bool = {
    val kept = came.keys().filter(id => not(receiving > came.get(id).until))
    val remembered = kept.mapBy(id => came.get(id))
    val moment = if (receiving > letter.until) receiving else letter.until
    val fate =
      if (receiving > letter.until + Memory) Unknown
      else if (receiving > letter.until) Late
      else Replied
    all {
      attestedSent.contains(letter),
      if (kept.contains(letter.id)) all {
        came' = remembered,
        attestedCame' = attestedCame,
        runs' = runs,
      } else all {
        came' = remembered.put(letter.id, { fate: fate, until: moment + Memory }),
        attestedCame' = attestedCame.union(Set((letter.id, fate))),
        runs' = runs.setBy(letter.id, n => if (fate == Replied) n + 1 else n),
      },
      outbox' = outbox,
      attestedSent' = attestedSent,
      told' = told,
      sending' = sending,
      receiving' = receiving,
    }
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
    attestedCame' = attestedCame,
    runs' = runs,
    told' = told,
  }

  /// The keys the messages are for go to a shard whose clock is at
  /// `moment` (`Apps::holds_back`).
  action give(moment: int): bool = all {
    moment >= receiving,
    came.keys().forall(id => receiving > came.get(id).until),
    came' = Map(),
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
    attestedCame' = Set(),
    runs' = Ids.mapBy(_ => 0),
    told' = Map(),
  }

  action step: bool = {
    nondet id = Ids.oneOf()
    nondet until = 0.to(MaxClock + Life).oneOf()
    nondet fate = Set(Replied, Late, Unknown).oneOf()
    nondet moment = 0.to(MaxClock).oneOf()
    any {
      send(id),
      bring({ id: id, until: until }),
      hand(id, fate),
      tickSending(moment),
      tick(moment),
      give(moment),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// No message runs twice.
  val atMostOnce: bool = Ids.forall(id => runs.get(id) <= 1)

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
}

/// Two messages that live 2, whose replies are kept 2 more.
module l2 {
  import letters(Ids = Set(1, 2), Life = 2, Memory = 2, MaxClock = 8).*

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
