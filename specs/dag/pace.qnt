// -*- mode: Bluespec; -*-

/// That the members of `dag.qnt` decide every slot in the end.
///
/// No protocol can promise that while the network may hold any block back
/// for any time, so it is promised of the time after some moment from
/// which blocks come in time and timers outlast them. What the model
/// assumes from that moment on is all in `lap`: the members make their
/// blocks of a round in step, each once it holds every block that a
/// correct member held when it made its last. A member whose slots stay
/// undecided for long waits its whole timer each round to bring that
/// about (`Core::in_step`); that waits of twice the longest delay do is
/// proved in `lean/Dag/Live.lean`, for committees of any size.
///
/// - Before that moment anything goes (`loose`): the members make blocks
///   when they may, hold what they happen to, and may be rounds apart.
/// - After it a faulty member still makes one block of a round, two or
///   none, that refer to and claim what the correct ones take, and shows
///   each to whom it likes when it likes. What one correct member held
///   when it made a block, all hold a round later.
///
/// Then a member is the first of the leaders for `Turn` rounds on end
/// (`Rota` in the code). With three, some three rounds on end among
/// `Turn * (F + 1)` have correct first leaders. Their blocks commit two
/// rounds on, and settle every slot before them: one of a faulty leader
/// is settled by the first leader block three rounds on or later, and
/// from the rounds before those three that is always one of theirs.
/// `soon` checks how long it takes at the most.
///
/// With a new first leader each round it can take for ever
/// (`aLeaderWhoseVotesSplitHoldsUpNothingTest`), and so it can where the
/// members go on without the slowest of them
/// (`aLeaderThatEquivocatesHoldsUpNothingTest`).
module pace {
  // The parameters of `dag`: the members and those of them that may do
  // anything, the faults they are set to tolerate, the votes the fast path
  // does without, the last round and the leader slots of each.
  const Members: Set[str]
  const Liars: Set[str]
  const Faults: int
  const Spare: int
  const Last: int
  const Width: int
  /// Who lead, in their order: all, or in an epoch after the first the
  /// n - f that voted best.
  const Leading: List[str]
  /// The last round a member may make a block of before the blocks come
  /// in time.
  const Loose: int

  /// How many rounds on end a member is the first leader.
  pure val Turn: int = 3
  pure val Schedule: int -> (int -> str) =
    1.to(Last).mapBy(r => 0.to(Width - 1).mapBy(k => Leading[((r - 1) / Turn + k) % Leading.length()]))

  import dag(
    Replicas = Members, Faulty = Liars, F = Faults, P = Spare, MaxRound = Last, Ranks = Width,
    Leaders = Schedule, Drains = false, Commands = 0, Window = Last + 1, Depth = 64,
  ).* from "./dag"

  /// The first round the correct members make in step: 0 while they do
  /// not.
  var steady: int
  /// The last round they made in step.
  var last: int
  /// What some correct member held when they made it.
  var owed: Set[Block]

  action start = all {
    init,
    steady' = 0,
    last' = 0,
    owed' = Genesis,
  }

  /// A step as `dag` has them, before the blocks come in time.
  action loose = all {
    steady == 0,
    any {
      {
        nondet v = Correct.filter(v => replicas.get(v).round < Loose).oneOf()
        nondet pick = Versions.oneOf()
        any { propose(Set(v), pick), rejoin(v, pick) }
      },
      show,
      faultyStep,
    },
    idly,
  }

  action idly = all { steady' = steady, last' = last, owed' = owed }

  /// A correct member takes in a block of which others need not hear.
  action show = {
    nondet v = Correct.oneOf()
    nondet b = blocks.keys().exclude(replicas.get(v).seen).oneOf()
    receive(v, b)
  }

  /// A faulty member shows a block of the last rounds to whom it likes.
  action tell = {
    val recent = blocks.keys().filter(b => Faulty.contains(b.author) and b.round >= last - 1)
    nondet b = recent.filter(b => Correct.exists(v => takes(v, b) and not(replicas.get(v).seen.contains(b)))).oneOf()
    nondet whom = Correct.powerset().oneOf()
    take(whom.filter(v => takes(v, b) and not(replicas.get(v).seen.contains(b))), Set(b))
  }

  /// What correct member `v` holds once the blocks it is owed came: at
  /// first, all that any holds.
  def heard(v: str): Set[Block] = took(v, if (steady == 0) kept else owed)

  /// The content of the block of `round` that correct member `v` makes of
  /// `dag`.
  def content(v: str, dag: Set[Block], round: int, pick: int): Content =
    { ...bare(referred(dag, block(v, replicas.get(v).round), round, pick), claimsIn(dag, round)), ledger: List() }

  /// Every correct member makes its block of `round`, once it holds what
  /// each held when it made its last. As the blocks begin to come in time,
  /// one may have made its own already. Of an equivocating author's blocks
  /// those of `picks` refer to version 1, the others to 0.
  action make(round: int, picks: Set[str]): bool = {
    val behind = Correct.filter(v => replicas.get(v).round < round)
    val made = behind.fold(blocks, (made, v) =>
      made.put(block(v, round), content(v, heard(v), round, if (picks.contains(v)) 1 else 0)))
    val held = Correct.mapBy(v => heard(v).union(Set(block(v, round))))
    all {
      round <= MaxRound,
      blocks' = made,
      replicas' = Correct.mapBy(v => { ...replicas.get(v), round: round, seen: held.get(v) }),
      outputs' = outputs,
      ways' = ways,
      left' = left,
      steady' = if (steady == 0) round else steady,
      last' = round,
      owed' = Correct.fold(Set(), (every, v) => every.union(held.get(v))),
    }
  }

  /// The round the correct members make next: at first, the last one that
  /// they may, holding what they do.
  val upcoming: int =
    if (steady > 0) last + 1
    else 1.to(MaxRound).fold(1, (most, r) =>
      if (authors(kept.filter(p => p.round == r)).size() >= Quorum) r + 1 else most)

  action lap = {
    nondet picks = Correct.powerset().oneOf()
    make(upcoming, picks)
  }

  action advance = any {
    loose,
    all { steady > 0, tell, idly },
    all { steady > 0, faultyStep, idly },
    lap,
  }

  /// How many rounds on every slot is decided, once the members have kept
  /// step for two rounds longer: two until a turn begins, `F` turns of
  /// faulty members, and one of a correct one, whose last leader block
  /// commits two rounds on.
  pure val Within: int = 2 + Turn * F + 3

  val soon: bool =
    (steady > 0 and last - steady >= Within + 2) implies Correct.forall(v =>
      decidedBy(v).length() >= (last - Within) * Ranks
    )

  /// Whether they have made as many rounds in step as `soon` asks for, and
  /// it holds.
  val settled: bool = last - steady >= Within + 2 and soon

  // ------------------------------------------------------------------
  // Scenarios, n1 faulty
  // ------------------------------------------------------------------

  /// n1 makes two blocks of `round`, one of which reaches n2 and the
  /// other n3 before they make the round after, and votes for no block of
  /// another. Its turns leave three slots undecided, and without its votes
  /// n4's are what decides the others: were the members to go on without
  /// the slowest of them, as those do who wait for a quorum's blocks
  /// alone, no slot ever would be.
  action equivocating(round: int): bool = {
    val past = if (leads("n1", round)) at(round - 1, Set("n1", "n2", "n3")) else at(round - 1, Set("n1"))
    make(round, Set("n3"))
      .then(all { faulty(block("n1", round), past), idly })
      .then(all { faulty(second("n1", round), past), idly })
      .then(all { take(Set("n2"), at(round, Set("n1"))), idly })
      .then(all { take(Set("n3"), Set(block("n1", round - 1), second("n1", round))), idly })
  }

  /// n1's block of `round` reaches n2 before the members make the round
  /// after, and the others once they have. Two vote for it and two to
  /// skip it, which decides nothing. Were n1 the first leader of every
  /// third round, as with three that take turns of a round each, each of
  /// those slots would wait for the next.
  action splitting(round: int): bool =
    make(round, Set())
      .then(all { faulty(block("n1", round), at(round - 1, Set("n1", "n2", "n3"))), idly })
      .then(all { take(Set("n2"), at(round, Set("n1"))), idly })
}

/// Four members, n1 faulty, in the first epoch: all lead in turn.
module four {
  import pace(
    Members = Set("n1", "n2", "n3", "n4"), Liars = Set("n1"), Faults = 1, Spare = 1,
    Last = 18, Width = 1, Leading = List("n1", "n2", "n3", "n4"), Loose = 3,
  ).*

  run aLeaderThatEquivocatesHoldsUpNothingTest = start.then(Last.reps(i => equivocating(i + 1))).expect(settled)
}

/// The same in a later epoch, which three of the four lead, n1 among
/// them, all in every round.
module three {
  import pace(
    Members = Set("n1", "n2", "n3", "n4"), Liars = Set("n1"), Faults = 1, Spare = 1,
    Last = 16, Width = 3, Leading = List("n1", "n2", "n3"), Loose = 2,
  ).*

  run aLeaderWhoseVotesSplitHoldsUpNothingTest = start.then(Last.reps(i => splitting(i + 1))).expect(settled)
}

/// Seven members, two of them faulty, in the first epoch.
module seven {
  import pace(
    Members = Set("n1", "n2", "n3", "n4", "n5", "n6", "n7"), Liars = Set("n1", "n2"), Faults = 2, Spare = 1,
    Last = 17, Width = 1, Leading = List("n1", "n3", "n2", "n4", "n5", "n6", "n7"), Loose = 2,
  ).*
}
