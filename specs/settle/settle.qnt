// -*- mode: Bluespec; -*-

/// When a member of a BFT shard lets go of a state and of the blocks after
/// it (`crates/replication/bft`: `dag::Member`, `Depot`, `Transfer`), so
/// that whoever lags is always sent what it lacks with a word it can trust.
///
/// A member that lags further back than the others hold blocks takes a state
/// from them. It may know a committee long succeeded, `F + 1` of whose keys
/// are in other hands by now, so it believes a quorum's word alone
/// (`specs/tenure`, `lasting`). But up to `F` members keep silent, and
/// others lag: a quorum's word for a state may not be there yet, and cannot
/// come before those that lag caught up. Were a member to let go of what
/// they need for a state no quorum spoke for, nobody could ever show it to
/// them, and nobody could speak for it. So:
///
/// - A member keeps the state it goes by, the settled one, and all blocks
///   after it, until it holds a quorum's word for a later one.
/// - Of the later ones it keeps the newest alone, to start again from.
/// - It goes on while a state is written, and may come to the next heights that
///   a state is kept at meanwhile. Those are written in turn: the newest it has
///   may be of some heights before the one it is at.
/// - One that takes a state may need longer for it than the others for the
///   next: they keep that one too while it does. It goes on from there as
///   whoever is that far does, with another state if need be. Nothing here
///   counts on it.
/// - The members that close an epoch sign the state it ended with, so that
///   a quorum's closings are its word for that state. In the next committee
///   members may sit that hold no state: they could speak for none.
/// - A member takes in blocks only while a quorum of its committee says that
///   it has not gone on (`specs/tenure`, `guarded`). Those of the committee
///   that have yet to come to the epoch cannot say so, and come first.
/// - A shard that a split made starts from memory, and is written behind. Until
///   that is done, only a state of before the split, with the blocks since,
///   makes it again: a member has no later state on disk before the new shard.
///   One that takes a state of after the split from the others learns of the
///   new shard from the registry, and takes a state of that one too.
/// - A member shows how each epoch it went past ended, to one that is any
///   number of epochs behind.
///
/// The model is at the level of checkpoints:
///
/// - Each height is one that a state is kept at. Heights `Ends` end an epoch.
/// - The liars among the members help decide, and speak for no state: more
///   they cannot do here, as nobody believes fewer than a quorum. Who may
///   know which key is the business of `specs/tenure`.
/// - A word that was given reaches everyone in time. Blocks and states reach
///   only those that ask someone who holds them.
module settling {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  const F: int
  /// The members of each epoch's committee, `3 * F + 1` of them.
  const Committees: List[Set[int]]
  /// The height each epoch but the last ends at.
  const Ends: List[int]
  /// The height that splits the shard: past `MaxHeight` for none.
  const Split: int
  /// The members that lie.
  const Corrupt: Set[int]
  /// The last height decided: a bound for the checker.
  const MaxHeight: int

  pure val Quorum: int = 2 * F + 1
  pure val Honest: Set[int] =
    Committees.foldl(Set(), (known, seats) => known.union(seats)).exclude(Corrupt)

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// What an honest member holds: the epoch it is in, the height it applied,
  /// the newest state it has whole, and the one it settled on: it has that
  /// state too, and every block of its epoch after it. `born` is whether it needs
  /// to make the new shard no more: it is on its disk, or others hand it over.
  type Member = { epoch: int, applied: int, newest: int, settled: int, born: bool }

  /// A member's word, given in `epoch`, for the state at `height`.
  type Word = { epoch: int, node: int, height: int }

  /// How many heights are decided.
  var top: int
  var members: int -> Member
  /// The words members gave in their blocks.
  var words: Set[Word]
  /// Who closed each epoch.
  var closings: Set[(int, int)]

  // ------------------------------------------------------------------
  // What can be shown
  // ------------------------------------------------------------------

  /// Whether `epoch` ends at `height`.
  pure def ends(epoch: int, height: int): bool =
    epoch < Ends.length() and Ends[epoch] == height

  /// Whether a quorum closed `epoch`.
  def closed(epoch: int): bool =
    closings.filter(((e, n)) => e == epoch).size() >= Quorum

  /// Whether a quorum's word is there for the state at `height`: of the
  /// committee of `epoch`, or, for the one that epoch began with, of those
  /// that closed the epoch before.
  def shown(epoch: int, height: int): bool = or {
    epoch > 0 and ends(epoch - 1, height) and closed(epoch - 1),
    words.filter(w => w.epoch == epoch and w.height == height).size() >= Quorum,
  }

  /// Whether one in `epoch` can be led to `later`.
  def led(epoch: int, later: int): bool =
    Ends.indices().filter(e => epoch <= e and e < later).forall(e => closed(e))

  /// Whether `n` can be told by a quorum that its committee has not gone on
  /// from its epoch, of whom the liars `helping` do say so.
  def told(n: int, helping: Set[int]): bool =
    val epoch = members.get(n).epoch
    Committees[epoch].filter(m =>
      helping.contains(m) or (Honest.contains(m) and members.get(m).epoch == epoch)
    ).size() >= Quorum

  /// Whether `giver` can send `n` the block of the height it lacks next.
  def sends(giver: int, n: int): bool =
    val held = members.get(giver)
    val own = members.get(n)
    and {
      held.epoch == own.epoch,
      held.settled <= own.applied,
      own.applied < held.applied,
    }

  /// Whether `giver` can hand `n` the state it settled on.
  def hands(giver: int, n: int): bool =
    val held = members.get(giver)
    val own = members.get(n)
    and {
      own.applied < held.settled,
      led(own.epoch, held.epoch),
      shown(held.epoch, held.settled),
    }

  // ------------------------------------------------------------------
  // The members
  // ------------------------------------------------------------------

  action becomes(n: int, after: Member): bool = all {
    members' = members.put(n, after),
    top' = top,
    words' = words,
    closings' = closings,
  }

  /// `who` and the liars decide the next height, and `who` apply it.
  action decide(who: Set[int]): bool =
    val epoch = Ends.select(end => end <= top).length()
    all {
      top < MaxHeight,
      who.subseteq(Committees[epoch]),
      who.forall(n => members.get(n).epoch == epoch and members.get(n).applied == top),
      who.union(Corrupt.intersect(Committees[epoch])).size() >= Quorum,
      top' = top + 1,
      members' = members.keys().mapBy(n =>
        val member = members.get(n)
        if (who.contains(n)) { ...member, applied: top + 1 } else member
      ),
      words' = words,
      closings' = closings,
    }

  /// `n` is sent the block it lacks next.
  action catchUp(n: int): bool = all {
    told(n, Corrupt),
    Honest.exists(giver => sends(giver, n)),
    becomes(n, { ...members.get(n), applied: members.get(n).applied + 1 }),
  }

  /// `n` takes the state `giver` settled on, and settles on it.
  action take(giver: int, n: int): bool =
    val held = members.get(giver)
    val own = members.get(n)
    all {
      hands(giver, n),
      becomes(n, {
        epoch: held.epoch, applied: held.settled, newest: held.settled, settled: held.settled,
        born: own.born or held.settled >= Split
      }),
    }

  /// `n` takes the state at `height`, on which `giver` settled in `epoch`,
  /// before the one it holds now: it kept that for `n`, which was taking it.
  /// Any that a quorum spoke for may be such a one.
  action takeLent(giver: int, n: int, epoch: int, height: int): bool =
    val held = members.get(giver)
    val own = members.get(n)
    all {
      epoch <= held.epoch,
      height < held.settled,
      own.applied < height,
      led(own.epoch, epoch),
      shown(epoch, height),
      becomes(n, {
        epoch: epoch, applied: height, newest: height, settled: height,
        born: own.born or height >= Split
      }),
    }

  /// `n` says in a block that it applied the height it is at: not once its
  /// epoch ended there, as it makes no block of it then.
  action speak(n: int): bool =
    val member = members.get(n)
    all {
      Committees[member.epoch].contains(n),
      not(ends(member.epoch, member.applied)),
      words' = words.union(Set({ epoch: member.epoch, node: n, height: member.applied })),
      top' = top,
      members' = members,
      closings' = closings,
    }

  /// `n` writes the new shard to its disk.
  action bear(n: int): bool =
    val member = members.get(n)
    all {
      member.applied >= Split,
      not(member.born),
      becomes(n, { ...member, born: true }),
    }

  /// `n` has the state at `height` whole on its disk, where it was or still
  /// is: it may have come further while that was written.
  action keep(n: int, height: int): bool =
    val member = members.get(n)
    all {
      member.newest < height,
      height <= member.applied,
      height < Split or member.born,
      becomes(n, { ...member, newest: height }),
    }

  /// `n` has the state it is at whole on its disk.
  action keepOwn(n: int): bool = keep(n, members.get(n).applied)

  /// `n` settles on its newest state, and lets go of what came before.
  action settle(n: int): bool =
    val member = members.get(n)
    all {
      member.settled < member.newest,
      shown(member.epoch, member.newest),
      becomes(n, { ...member, settled: member.newest }),
    }

  /// `n` applied the last height of its epoch, and has the state there whole:
  /// it closes the epoch.
  action close(n: int): bool =
    val member = members.get(n)
    all {
      Committees[member.epoch].contains(n),
      ends(member.epoch, member.newest),
      closings' = closings.union(Set((member.epoch, n))),
      top' = top,
      members' = members,
      words' = words,
    }

  /// `n` goes on to the next epoch, and lets go of all of the last but the
  /// state it ended with.
  action enter(n: int): bool =
    val member = members.get(n)
    all {
      ends(member.epoch, member.newest),
      closed(member.epoch),
      becomes(n, { ...member, epoch: member.epoch + 1, settled: member.newest }),
    }

  // ------------------------------------------------------------------
  // Runs
  // ------------------------------------------------------------------

  /// Everyone knows the shard's charter, and starts from there.
  action init: bool = all {
    top' = 0,
    members' = Honest.mapBy(_ => { epoch: 0, applied: 0, newest: 0, settled: 0, born: false }),
    words' = Set(),
    closings' = Set(),
  }

  action step: bool = any {
    { nondet who = Honest.powerset().oneOf() decide(who) },
    {
      nondet n = Honest.oneOf()
      any {
        catchUp(n), speak(n), bear(n), settle(n), close(n), enter(n),
        {
          nondet height = 1.to(MaxHeight).oneOf()
          keep(n, height)
        },
      }
    },
    {
      nondet giver = Honest.oneOf()
      nondet n = Honest.oneOf()
      any {
        take(giver, n),
        {
          nondet epoch = Committees.indices().oneOf()
          nondet height = 1.to(MaxHeight).oneOf()
          takeLent(giver, n, epoch, height)
        },
      }
    },
  }

  /// Steps that lead through the epochs: runs of these are runs of `step`.
  action stride: bool = any {
    decide(Honest.filter(n =>
      val member = members.get(n)
      member.applied == top and Committees[member.epoch].contains(n) and
        not(ends(member.epoch, member.applied))
    )),
    {
      nondet n = Honest.filter(n =>
        ends(members.get(n).epoch, members.get(n).applied)
      ).oneOf()
      any { bear(n), keepOwn(n), close(n), enter(n) }
    },
    {
      nondet giver = Honest.oneOf()
      nondet n = Honest.oneOf()
      any { catchUp(n), take(giver, n) }
    },
  }

  // ------------------------------------------------------------------
  // Safety
  // ------------------------------------------------------------------

  //= docs/bft.md#change-the-committee
  //# A new member starts with the same charter and catches up from the others.
  /// Whoever lags is sent a block or a state by someone, or finds that its
  /// epoch ended where it is, or waits for one of its committee that is an
  /// epoch behind it: that one is helped first. All of them catch up in the end, so a quorum
  /// speaks for a state again and again, and what is kept stays little.
  val helped: bool = Honest.forall(n => or {
    members.get(n).applied == top,
    ends(members.get(n).epoch, members.get(n).applied) and closed(members.get(n).epoch),
    Honest.exists(giver => (told(n, Set()) and sends(giver, n)) or hands(giver, n)),
    Committees[members.get(n).epoch].exists(m =>
      Honest.contains(m) and members.get(m).epoch < members.get(n).epoch
    ),
  })

  /// What a member settled on it can show to whoever starts from the charter.
  val provable: bool = Honest.forall(n =>
    val member = members.get(n)
    member.settled > 0 implies shown(member.epoch, member.settled) and led(0, member.epoch)
  )

  /// Whoever stops at any moment goes on from its newest state and the blocks it
  /// has after that: it splits the shard again, or has the new one on disk.
  val handedOn: bool = Honest.forall(n =>
    val member = members.get(n)
    member.newest >= Split implies member.born
  )

  val safety: bool = helped and provable and handedOn

  // Witnesses: states the simulations should reach.
  /// Someone is two epochs behind another.
  val neverFar: bool = Honest.forall(n =>
    Honest.forall(m => members.get(m).epoch < members.get(n).epoch + 2)
  )
  /// Someone settled on a state in the middle of an epoch.
  val neverSettled: bool = Honest.forall(n =>
    members.get(n).settled == 0 or Ends.indices().exists(e => Ends[e] == members.get(n).settled)
  )
}

/// Four seats, of which one lies all along. An honest member leaves after
/// each epoch, and a node that holds nothing comes in.
module n4c1 {
  import settling(
    F = 1,
    Committees = [Set(1, 2, 3, 4), Set(1, 2, 4, 5), Set(1, 4, 5, 6)],
    Ends = [2, 4],
    Corrupt = Set(4),
    MaxHeight = 6,
    Split = 7
  ).*

  action both(a: int, b: int): bool = decide(Set(a, b))

  /// The third honest member lags: no quorum speaks for a state, so the
  /// others hold on to what it needs.
  run laggingTest =
    init
      .then(both(1, 2)).then(speak(1)).then(speak(2)).then(keepOwn(1)).then(keepOwn(2))
      .expect(safety and not(shown(0, 1)))
      .then(settle(1).fail())

  /// Nor do they go on to the next epoch without it.
  run waitingTest =
    init
      .then(both(1, 2)).then(both(1, 2)).then(keepOwn(1)).then(keepOwn(2))
      .then(close(1)).then(close(2))
      .expect(safety)
      .then(enter(1).fail())

  /// Once it caught up, they settle.
  run settlingTest =
    init
      .then(both(1, 2)).then(speak(1)).then(speak(2)).then(keepOwn(1))
      .then(catchUp(3)).then(speak(3))
      .then(settle(1))
      .expect(safety and members.get(1).settled == 1 and hands(1, 5) and not(sends(1, 5)))
      .then(take(1, 5))
      .expect(safety and members.get(5).applied == 1)

  /// They settle on another state while one takes the first: it goes on with
  /// that, and is helped from there.
  run lendingTest =
    init
      .then(both(1, 2)).then(speak(1)).then(speak(2)).then(keepOwn(1))
      .then(catchUp(3)).then(speak(3)).then(settle(1))
      .then(both(1, 2)).then(catchUp(3)).then(keepOwn(1)).then(keepOwn(2)).then(keepOwn(3))
      .then(close(1)).then(close(2)).then(close(3)).then(enter(1))
      .expect(safety and members.get(1).settled == 2)
      .then(takeLent(1, 5, 0, 1))
      .expect(safety and members.get(5).applied == 1 and hands(1, 5))
      .then(take(1, 5))
      .expect(safety and members.get(5).applied == 2)

  /// All three close the first epoch, and two go on.
  run ended =
    init
      .then(both(1, 2)).then(both(1, 2)).then(catchUp(3)).then(catchUp(3))
      .then(keepOwn(1)).then(keepOwn(2)).then(keepOwn(3))
      .then(close(1)).then(close(2)).then(close(3))
      .then(enter(1)).then(enter(2)).then(enter(3))

  /// The next committee has a member with no state: the closings alone
  /// bring it up.
  run newcomerTest =
    ended
      .expect(safety and hands(1, 5) and not(sends(3, 5)))
      .then(both(1, 2)).then(speak(1)).then(speak(2)).then(keepOwn(1))
      .expect(safety and not(shown(1, 3)))
      .then(take(1, 5))
      .expect(safety and members.get(5).epoch == 1)
      .then(catchUp(5)).then(speak(5)).then(settle(1))
      .expect(safety and members.get(1).settled == 3)

  /// One that held nothing while two epochs passed is led through both.
  run farTest =
    ended
      .then(both(1, 2)).then(both(1, 2)).then(take(1, 5)).then(catchUp(5)).then(catchUp(5))
      .then(keepOwn(1)).then(keepOwn(2)).then(keepOwn(5))
      .then(close(1)).then(close(2)).then(close(5))
      .then(enter(1)).then(enter(2)).then(enter(5))
      .expect(safety and members.get(6).epoch == 0 and hands(1, 6))
      .then(take(1, 6))
      .expect(safety and members.get(6).epoch == 2)
      .then(decide(Set(1, 5, 6)))
      .expect(safety and top == 5)
}

/// A committee of which nobody goes on to the next.
module n4c0 {
  import settling(
    F = 1,
    Committees = [Set(1, 2, 3, 4), Set(5, 6, 7, 8)],
    Ends = [1],
    Corrupt = Set(4, 8),
    MaxHeight = 3,
    Split = 4
  ).*

  /// The members that left hand the state over.
  run replacedTest =
    init
      .then(decide(Set(1, 2, 3)))
      .then(keepOwn(1)).then(keepOwn(2)).then(keepOwn(3))
      .then(close(1)).then(close(2)).then(close(3)).then(enter(1))
      .expect(safety and hands(1, 5))
      .then(take(1, 5)).then(take(5, 6))
      .then(decide(Set(5, 6)))
      .expect(safety)
}

/// A shard that its second height splits, and whose fourth ends an epoch.
module n4s1 {
  import settling(
    F = 1,
    Committees = [Set(1, 2, 3, 4), Set(1, 2, 4, 5)],
    Ends = [4],
    Corrupt = Set(4),
    MaxHeight = 5,
    Split = 2
  ).*

  run split = init.then(decide(Set(1, 2, 3))).then(keepOwn(1)).then(decide(Set(1, 2, 3)))

  /// No state of after the split is there before the new shard is.
  run waitingTest =
    split.then(keepOwn(1).fail())

  /// The state of before the split may still be on its way then.
  run behindTest =
    init
      .then(decide(Set(1, 2, 3))).then(decide(Set(1, 2, 3))).then(decide(Set(1, 2, 3)))
      .then(keep(1, 1))
      .expect(safety and members.get(1).newest == 1)
      .then(keep(1, 2).fail())

  /// What was written behind comes one after another.
  run inTurnTest =
    init
      .then(decide(Set(1, 2, 3))).then(decide(Set(1, 2, 3))).then(decide(Set(1, 2, 3)))
      .then(bear(1)).then(keep(1, 2)).then(speak(1))
      .expect(safety and members.get(1).newest == 2)
      .then(keep(1, 3))
      .expect(safety and members.get(1).newest == 3)

  run bornTest =
    split
      .then(bear(1)).then(keepOwn(1))
      .expect(safety and members.get(1).newest == 2)
}
