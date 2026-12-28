// -*- mode: Bluespec; -*-

/// How a node that keeps a part of a chunk finds out whether another keeps
/// its own (`crates/access/objects`' `Auditing`).
///
/// `specs/pieces` has it that a named chunk outlasts what the disks lose, as
/// long as each node makes what it lacks. This is of what tells of a node that
/// does not. The model is of one auditor, one node, and the one part of one
/// chunk that the node is to keep:
///
/// - Now and then the auditor reads what the catalog names and who is to keep
///   it, and some time later has the node show its part. What the node shows
///   cannot be made up: it shows the part if, and only if, it has it.
/// - A part that the node did not show is in doubt. Once the auditor asked
///   again, `Patience` or more after the first time, and the node did not show
///   it then, the node fails, until it shows it.
/// - What the node is not to keep any more, as the object is deleted or others
///   have its seat, is in doubt no longer.
///
/// An honest node may lack its part: its disk lost it, or the part has just
/// come to it. It has it `Mends` after that at the latest. The auditor does not
/// know that the part goes, or comes to be the node's, but by what it read.
///
/// That a node that lies might fetch what it is asked to show from others is
/// left out: `crates/access/client`'s `Direct::audit` says so, too.
module audit {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// Whether the node mends what it lacks.
  const Mending: bool
  /// How long it takes at most to have a part that it lacks.
  const Mends: int
  /// How long the auditor takes at most to ask, once it read the catalog.
  const Round: int
  /// How long it waits before it takes a part not shown again for a failure.
  const Patience: int
  /// When the model ends.
  const End: int

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// What the auditor thinks of the node: nothing bad, that it did not show the
  /// part in the round begun at some time, or that it fails.
  type Doubt = Clear | Since(int) | Sure

  /// What the auditor learned last.
  type Learned = Nothing | Shown | Unshown | Released

  var now: int
  /// Whether the node is to keep the part.
  var charged: bool
  var has: bool
  /// Since when it lacks it, if it does and is to keep it.
  var lacksSince: int
  /// When the auditor read the catalog, if it is yet to ask.
  var round: Set[int]
  var doubt: Doubt
  var learned: Learned
  /// Whether the node lost the part, or it came to be the node's or went, since
  /// the doubt arose: what it lacks now is not what it lacked then.
  var anew: bool

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action sameNode: bool = all {
    charged' = charged,
    has' = has,
    lacksSince' = lacksSince,
    anew' = anew,
  }

  action sameAuditor: bool = all {
    round' = round,
    doubt' = doubt,
    learned' = learned,
  }

  /// Time passes, unless it is up for the node to mend or the auditor to ask.
  action tick: bool = all {
    now < End,
    Mending and charged and not(has) implies now < lacksSince + Mends,
    round.forall(at => now < at + Round),
    now' = now + 1,
    sameNode,
    sameAuditor,
  }

  /// The disk loses the part.
  action lose: bool = all {
    has,
    has' = false,
    lacksSince' = now,
    anew' = true,
    charged' = charged,
    now' = now,
    sameAuditor,
  }

  /// The node makes the part that it lacks.
  action mend: bool = all {
    Mending,
    charged,
    not(has),
    has' = true,
    charged' = charged,
    lacksSince' = lacksSince,
    anew' = anew,
    now' = now,
    sameAuditor,
  }

  /// The part comes to be the node's to keep: a put, of which it may have
  /// missed its part, or a seat.
  action charge: bool = all {
    not(charged),
    charged' = true,
    lacksSince' = now,
    has' = has,
    anew' = true,
    now' = now,
    sameAuditor,
  }

  /// The node is not to keep the part any more, and lets go of it at once or
  /// not.
  action release: bool = all {
    charged,
    charged' = false,
    nondet stays = Set(has, false).oneOf()
    has' = stays,
    lacksSince' = lacksSince,
    anew' = true,
    now' = now,
    sameAuditor,
  }

  /// The auditor reads the catalog: of a part that is not the node's, it
  /// forgets what it thought.
  action look: bool = all {
    round == Set(),
    round' = if (charged) Set(now) else Set(),
    doubt' = if (charged) doubt else Clear,
    learned' = if (charged) learned else Released,
    sameNode,
    now' = now,
  }

  /// What the auditor thinks once the node did not show its part in the round
  /// begun `at`.
  def doubted(at: int): Doubt = match doubt {
    | Clear => Since(at)
    | Since(first) => if (at - first >= Patience) Sure else Since(first)
    | Sure => Sure
  }

  /// It has the node show its part.
  action ask: bool = all {
    round != Set(),
    round' = Set(),
    doubt' = if (has) Clear else round.fold(doubt, (_, at) => doubted(at)),
    learned' = if (has) Shown else Unshown,
    anew' = if (doubt == Clear) false else anew,
    charged' = charged,
    has' = has,
    lacksSince' = lacksSince,
    now' = now,
  }

  /// The node does not answer, or the auditor stops: that tells nothing.
  action miss: bool = all {
    round != Set(),
    round' = Set(),
    doubt' = doubt,
    learned' = learned,
    sameNode,
    now' = now,
  }

  action init: bool = all {
    now' = 0,
    charged' = true,
    has' = true,
    lacksSince' = 0,
    round' = Set(),
    doubt' = Clear,
    learned' = Nothing,
    anew' = false,
  }

  action step: bool = any {
    tick,
    lose,
    mend,
    charge,
    release,
    look,
    ask,
    miss,
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/storage.md#audits
  //# A piece that could not be shown twice, a day or more apart, counts as
  //# failing.
  /// A node that mends what it lacks does not fail for it, however late in a
  /// round it is asked: it fails only when it lacks the part once more just
  /// then.
  val honestPass: bool = Mending and doubt == Sure implies anew

  /// A node is in doubt only for what the auditor last heard: that it did not
  /// show a part it is to keep.
  val doubtsAreFresh: bool = doubt != Clear implies learned == Unshown

  val safety: bool = honestPass and doubtsAreFresh
}

/// A node that mends what it lacks.
module honest {
  import audit(Mending = true, Mends = 2, Round = 1, Patience = 4, End = 16).*

  /// It lost its part just as it was asked, late in the round, and mended it as
  /// late as it may.
  run aNodeThatMendsInTimePassesTest =
    init
      .then(look)
      .then(tick)
      .then(lose)
      .then(ask)
      .then(all { assert(doubt == Since(0)), tick })
      .then(tick)
      .then(look)
      .then(ask)
      .then(all { assert(doubt == Since(0)), mend })
      .then(tick)
      .then(look)
      .then(ask)
      .then(all { assert(doubt == Clear), assert(safety), tick })

  /// Time does not pass while it is late.
  run aNodeMendsInTimeTest =
    init.then(lose).then(tick).then(tick).then(tick).fail()

  /// The object is deleted between the catalog and the question, once the node
  /// lost its part, or lets go of it.
  run whatIsReleasedIsNotInDoubtTest =
    init
      .then(look)
      .then(lose)
      .then(release)
      .then(ask)
      .then(all { assert(doubt == Since(0)), tick })
      .then(look)
      .then(all { assert(doubt == Clear), assert(safety), tick })
}

/// A node that does not: its disk is full, or it lies.
module lax {
  import audit(Mending = false, Mends = 0, Round = 1, Patience = 4, End = 16).*

  /// It fails once it was asked again after the time it had, and not before.
  run aNodeThatDoesNotMendFailsTest =
    init
      .then(lose)
      .then(look)
      .then(ask)
      .then(3.reps(_ => tick))
      .then(look)
      .then(ask)
      .then(all { assert(doubt == Since(0)), tick })
      .then(look)
      .then(ask)
      .then(all { assert(doubt == Sure), assert(safety), tick })

  /// A round that it does not answer changes nothing.
  run silenceTellsNothingTest =
    init
      .then(lose)
      .then(look)
      .then(miss)
      .then(all { assert(doubt == Clear), tick })
      .then(look)
      .then(ask)
      .then(4.reps(_ => tick))
      .then(look)
      .then(miss)
      .then(all { assert(doubt == Since(1)), tick })
}
