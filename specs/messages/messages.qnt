// -*- mode: Bluespec; -*-

/// Messages from one app to another, delivered exactly once through the
/// sender's outbox (`crates/storage/src/command/outcall/message.rs`, the
/// receiving shard's `Received` in
/// `crates/storage/src/command/kept/received.rs`, and the node's outcall
/// chore in `crates/node/src/chores/outcall.rs`).
///
/// The call that sends a message stamps it, as it applies on the sending
/// shard, with an id and a moment: the sending shard's clock then, plus
/// `Life`. The sending shard's leader delivers it, as a call on the
/// receiving shard, until an answer comes back and applies on the sending
/// shard, which hands it to the app and takes the message out of its
/// outbox. The receiving shard, as each delivery applies at its own clock:
///
/// - answers a delivery of a message it took before with what the call
///   that took it replied, running nothing;
/// - runs the call of one it did not take, if its moment has not passed,
///   and keeps its id with the reply until `Memory` after the moment;
/// - refuses one whose moment passed: as expired while it would still
///   remember taking it, as forgotten after.
///
/// Whichever shard hears of the other moves its clock to no sooner than
/// what it hears of (`Deadline::following` in `crates/storage/src/across.rs`):
/// a delivery applies no sooner than the message was sent, and an answer
/// no sooner than the receiving shard's clock when it gave it.
///
/// The model:
///
/// - One sending shard and one receiving shard, each with a clock that
///   never goes back (`Clock` in `crates/storage/src/state/clock.rs`), and
///   any skew between the two. A leader follows the other's clock ten
///   seconds past its own at most, which is no bound here: clocks further
///   apart are broken. A split copies the clock and moves the
///   messages taken with the keys of the calls that took them, so a
///   receiving shard is one shard here.
/// - The network and the leaders may delay, repeat, reorder and lose
///   deliveries and answers: a delivery offered stays offered, any number
///   of its copies may apply, and an answer may never come back. A copy
///   of an answer after the first finds nothing in the outbox.
///
/// The properties are that a message runs at most once, and that what
/// the sending app is told is true: a reply means the message ran, and
/// `Expired` that it never ran and never will. `Unknown`, after the
/// receiving shard forgot, says nothing. And both shards as they were at
/// any one moment, which a restore from an archive gives back
/// (`crates/replication/raft/src/backup/rewind.rs`), are consistent: a
/// message that ran by then was sent by then, and one that was answered
/// ran by then.
module messages {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The messages.
  const Ids: Set[int]
  /// How long after it is sent a message may be taken (`LIFE`).
  const Life: int
  /// How long after its moment the receiving shard remembers taking a
  /// message.
  const Memory: int
  /// The latest moment either clock reaches.
  const MaxClock: int

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// What the receiving shard answers a delivery.
  type Answer =
    | Took
    | Again
    | Expired
    | Forgotten

  /// What the sending app is told.
  type Told =
    | Replied
    | Late
    | Unknown

  /// A delivery: the message and its moment.
  type Delivery = { id: int, until: int }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The sending shard's clock.
  var sending: int
  /// The receiving shard's clock.
  var receiving: int
  /// The messages sent, each with its moment, until an answer applies.
  var outbox: int -> int
  /// The messages ever sent.
  var sent: Set[int]
  /// The deliveries offered, each of which may apply any number of times.
  var offered: Set[Delivery]
  /// The messages the receiving shard took, each with its moment.
  var taken: int -> int
  /// How many times each message ran.
  var runs: int -> int
  /// The answers on their way back.
  var answers: Set[(int, Answer)]
  /// The receiving shard's clock as it first gave each answer. A leader
  /// that brings back a later one moves the sending shard further.
  var given: (int, Answer) -> int
  /// What the sending app was told of each message.
  var told: int -> Told
  /// The moments each message was sent, ran and was answered at, on the
  /// clock of the shard it happened on.
  var sentAt: int -> int
  var ranAt: int -> int
  var toldAt: int -> int

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  /// A call on the sending shard sends `id`.
  action send(id: int): bool = all {
    not(sent.contains(id)),
    outbox' = outbox.put(id, sending + Life),
    sent' = sent.union(Set(id)),
    sentAt' = sentAt.put(id, sending),
    offered' = offered,
    taken' = taken,
    runs' = runs,
    answers' = answers,
    told' = told,
    sending' = sending,
    receiving' = receiving,
    given' = given,
    ranAt' = ranAt,
    toldAt' = toldAt,
  }

  /// The sending shard's leader offers a delivery of a message in its
  /// outbox, as often as it likes.
  action offer(id: int): bool = all {
    outbox.keys().contains(id),
    offered' = offered.union(Set({ id: id, until: outbox.get(id) })),
    outbox' = outbox,
    sent' = sent,
    taken' = taken,
    runs' = runs,
    answers' = answers,
    told' = told,
    sending' = sending,
    receiving' = receiving,
    given' = given,
    ranAt' = ranAt,
    toldAt' = toldAt,
    sentAt' = sentAt,
  }

  /// When each answer was first given, once `answered` of `id` is at `now`.
  def gives(id: int, answered: Answer, now: int): (int, Answer) -> int =
    if (given.keys().contains((id, answered))) given
    else given.put((id, answered), now)

  /// A copy of `delivery` applies on the receiving shard
  /// (`Received::admit`, then `Received::took`).
  action deliver(delivery: Delivery): bool = {
    val sentBy = delivery.until - Life
    val now = if (sentBy > receiving) sentBy else receiving
    // It forgets each message whose memory passed.
    val kept = taken.keys().filter(id => not(now > taken.get(id) + Memory))
    val remembered = kept.mapBy(id => taken.get(id))
    all {
      offered.contains(delivery),
      if (remembered.keys().contains(delivery.id)) all {
        answers' = answers.union(Set((delivery.id, Again))),
        given' = gives(delivery.id, Again, now),
        taken' = remembered,
        runs' = runs,
        ranAt' = ranAt,
      } else if (now > delivery.until + Memory) all {
        answers' = answers.union(Set((delivery.id, Forgotten))),
        given' = gives(delivery.id, Forgotten, now),
        taken' = remembered,
        runs' = runs,
        ranAt' = ranAt,
      } else if (now > delivery.until) all {
        answers' = answers.union(Set((delivery.id, Expired))),
        given' = gives(delivery.id, Expired, now),
        taken' = remembered,
        runs' = runs,
        ranAt' = ranAt,
      } else all {
        answers' = answers.union(Set((delivery.id, Took))),
        given' = gives(delivery.id, Took, now),
        taken' = remembered.put(delivery.id, delivery.until),
        runs' = runs.setBy(delivery.id, n => n + 1),
        ranAt' = ranAt.put(delivery.id, now),
      },
      outbox' = outbox,
      sent' = sent,
      offered' = offered,
      told' = told,
      sending' = sending,
      receiving' = now,
      sentAt' = sentAt,
      toldAt' = toldAt,
    }
  }

  /// An answer applies on the sending shard: the first for a message in
  /// the outbox is handed to the app, a later one finds nothing.
  action answer(id: int, answered: Answer): bool = all {
    answers.contains((id, answered)),
    val seen = if (given.keys().contains((id, answered))) given.get((id, answered)) else 0
    val now = if (seen > sending) seen else sending
    all {
      if (outbox.keys().contains(id)) all {
        outbox' = outbox.keys().exclude(Set(id)).mapBy(k => outbox.get(k)),
        told' = told.put(id, match answered {
          | Took => Replied
          | Again => Replied
          | Expired => Late
          | Forgotten => Unknown
        }),
        toldAt' = toldAt.put(id, now),
      } else all {
        outbox' = outbox,
        told' = told,
        toldAt' = toldAt,
      },
      sending' = now,
    },
    answers' = answers,
    given' = given,
    sent' = sent,
    offered' = offered,
    taken' = taken,
    runs' = runs,
    receiving' = receiving,
    sentAt' = sentAt,
    ranAt' = ranAt,
  }

  /// The network loses a delivery for good.
  action drop(delivery: Delivery): bool = all {
    offered.contains(delivery),
    offered' = offered.exclude(Set(delivery)),
    answers' = answers,
    outbox' = outbox,
    sent' = sent,
    taken' = taken,
    runs' = runs,
    told' = told,
    sending' = sending,
    receiving' = receiving,
    given' = given,
    ranAt' = ranAt,
    toldAt' = toldAt,
    sentAt' = sentAt,
  }

  /// The network loses an answer for good.
  action lose(id: int, answered: Answer): bool = all {
    answers.contains((id, answered)),
    answers' = answers.exclude(Set((id, answered))),
    offered' = offered,
    outbox' = outbox,
    sent' = sent,
    taken' = taken,
    runs' = runs,
    told' = told,
    sending' = sending,
    receiving' = receiving,
    given' = given,
    ranAt' = ranAt,
    toldAt' = toldAt,
    sentAt' = sentAt,
  }

  /// The sending shard's clock moves on to `moment`.
  action tickSending(moment: int): bool = all {
    moment > sending,
    sending' = moment,
    receiving' = receiving,
    outbox' = outbox,
    sent' = sent,
    offered' = offered,
    taken' = taken,
    runs' = runs,
    answers' = answers,
    told' = told,
    given' = given,
    ranAt' = ranAt,
    toldAt' = toldAt,
    sentAt' = sentAt,
  }

  /// The receiving shard's clock moves on to `moment`, on its own.
  action tick(moment: int): bool = all {
    moment > receiving,
    receiving' = moment,
    sending' = sending,
    outbox' = outbox,
    sent' = sent,
    offered' = offered,
    taken' = taken,
    runs' = runs,
    answers' = answers,
    told' = told,
    given' = given,
    ranAt' = ranAt,
    toldAt' = toldAt,
    sentAt' = sentAt,
  }

  action init: bool = all {
    sending' = 0,
    receiving' = 0,
    outbox' = Map(),
    sent' = Set(),
    offered' = Set(),
    taken' = Map(),
    runs' = Ids.mapBy(_ => 0),
    answers' = Set(),
    told' = Map(),
    given' = Map(),
    sentAt' = Map(),
    ranAt' = Map(),
    toldAt' = Map(),
  }

  action step: bool = {
    nondet id = Ids.oneOf()
    nondet until = 0.to(MaxClock + Life).oneOf()
    nondet answered = Set(Took, Again, Expired, Forgotten).oneOf()
    nondet moment = 0.to(MaxClock).oneOf()
    any {
      send(id),
      offer(id),
      deliver({ id: id, until: until }),
      answer(id, answered),
      drop({ id: id, until: until }),
      lose(id, answered),
      tickSending(moment),
      tick(moment),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// No message runs twice.
  val atMostOnce: bool = Ids.forall(id => runs.get(id) <= 1)

  /// A reply means the message ran; `Late` that it never ran, which it
  /// then never does, since a run would break this later.
  val toldTruly: bool =
    told.keys().forall(id => match told.get(id) {
      | Replied => runs.get(id) == 1
      | Late => runs.get(id) == 0
      | Unknown => true
    })

  /// Both shards at any one moment are consistent: what ran by then was
  /// sent by then, and what was replied by then ran by then.
  val oneMoment: bool = and {
    ranAt.keys().forall(id => sentAt.get(id) <= ranAt.get(id)),
    told.keys().forall(id => told.get(id) == Replied implies ranAt.get(id) <= toldAt.get(id)),
  }

  val safety: bool = atMostOnce and toldTruly and oneMoment

  // Witnesses: a simulation finds a state where each is false.
  val repliedOnce: bool = not(told.keys().exists(id => told.get(id) == Replied))
  val toldLate: bool = not(told.keys().exists(id => told.get(id) == Late))
  val answeredAgain: bool = not(answers.exists(a => a._2 == Again))
}

/// Two messages that live 2, remembered 2 more.
module m2 {
  import messages(Ids = Set(1, 2), Life = 2, Memory = 2, MaxClock = 8).*

  /// A message delivered twice runs once, and the second answer is the
  /// first's.
  run aMessageDeliveredTwiceRunsOnceTest =
    init
      .then(send(1))
      .then(offer(1))
      .then(deliver({ id: 1, until: 2 }))
      .then(deliver({ id: 1, until: 2 }))
      .then(all {
        assert(runs.get(1) == 1),
        assert(answers == Set((1, Took), (1, Again))),
        answer(1, Again),
      })
      .then(all { assert(told.get(1) == Replied), assert(safety), answer(1, Took) })
      .then(all { assert(told.get(1) == Replied), assert(outbox == Map()), assert(safety), tick(1) })

  /// One delivered after its moment is late, and never runs after.
  run aLateMessageNeverRunsTest =
    init
      .then(send(1))
      .then(offer(1))
      .then(tick(3))
      .then(all { assert(receiving == 3), deliver({ id: 1, until: 2 }) })
      .then(answer(1, Expired))
      .then(all { assert(told.get(1) == Late), deliver({ id: 1, until: 2 }) })
      .then(all { assert(runs.get(1) == 0), assert(safety), tick(4) })

  /// One that ran, whose answer was lost, and whose delivery comes again
  /// after its moment, is answered with its reply while remembered.
  run aMessageThatRanIsNotToldLateTest =
    init
      .then(send(1))
      .then(offer(1))
      .then(deliver({ id: 1, until: 2 }))
      .then(lose(1, Took))
      .then(all { assert(answers == Set()), tick(4) })
      .then(all { assert(receiving == 4), deliver({ id: 1, until: 2 }) })
      .then(all { assert(answers == Set((1, Again))), answer(1, Again) })
      .then(all { assert(told.get(1) == Replied), assert(safety), tick(5) })

  /// Past its memory, the receiving shard answers that it forgot: the
  /// sending app learns nothing, and is told nothing false.
  run aForgottenMessageIsUnknownTest =
    init
      .then(send(1))
      .then(offer(1))
      .then(deliver({ id: 1, until: 2 }))
      .then(lose(1, Took))
      .then(tick(5))
      .then(all { assert(receiving == 5), deliver({ id: 1, until: 2 }) })
      .then(all { assert(answers == Set((1, Forgotten))), answer(1, Forgotten) })
      .then(all { assert(told.get(1) == Unknown), assert(taken == Map()), assert(safety), tick(6) })

  /// Clocks apart: the sending shard ahead stamps a moment the receiving
  /// shard reaches late, and it still runs once.
  run aSkewedSenderStillRunsOnceTest =
    init
      .then(tickSending(6))
      .then(all { assert(sending == 6), send(1) })
      .then(offer(1))
      .then(deliver({ id: 1, until: 8 }))
      .then(all { assert(receiving == 6), assert(safety), tick(7) })
      .then(deliver({ id: 1, until: 8 }))
      .then(all { assert(runs.get(1) == 1), assert(safety), answer(1, Took) })

  /// Clocks apart the other way: what the sending shard hears back moves
  /// its clock to where the receiving shard's was.
  run aSkewedReceiverMovesTheSenderOnTest =
    init
      .then(send(1))
      .then(offer(1))
      .then(tick(2))
      .then(deliver({ id: 1, until: 2 }))
      .then(answer(1, Took))
      .then(all { assert(sending == 2), assert(safety), tick(3) })
}
