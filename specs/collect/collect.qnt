// -*- mode: Bluespec; -*-

/// Forgetting how transactions across shards were decided, without anyone
/// being told a wrong decision or none.
///
/// `specs/txn` checks two-phase commit whose decisions are kept for good.
/// Here a collector forgets them (`Collector` in
/// `crates/access/client/src/across/collect.rs`, `Locks` in
/// `crates/storage/src/state/locks.rs`):
///
/// - It fences every shard first. A fenced shard prepares no part of the
///   transaction any more, and a shard that holds a part prepared is not
///   fenced before it is told the decision.
/// - Only once every shard is fenced does any forget its decision.
/// - A shard that does not know the transaction decides it as aborted when
///   asked, fenced or not, until it forgets: from then on it refuses, as it
///   may have decided it (`KvState::decide`).
///
/// It is about one transaction, whose deadline is before the horizon of the
/// collection. Its parts are prepared in any order, and any of them may be
/// late: messages are delayed, lost and delivered twice, as every action
/// may happen at any time, or never. Whoever finds the part of another
/// shard prepared asks the primary to abort, and tells what it answered.
///
/// The collector here is honest. On a Byzantine fault tolerant shard any
/// writer may ask to fence or forget, in any order: there every replica
/// refuses a horizon less than five minutes past (`ordinary` in
/// `crates/replication/bft/src/replica/rules.rs`), which leaves whoever
/// holds a part that long to ask the primary, and is not modelled here.
///
/// A shard of a space that syncs its disks only every so often loses its
/// last steps when the power of a majority goes, but never a step that
/// binds, nor what came before one: a majority of the disks hold it before
/// it is answered (`Effect::Binds` in
/// `crates/replication/raft/src/replica/cft.rs`). Every step here binds but
/// one: that a shard other than the primary is told that the transaction
/// committed (`tell`). One that loses it holds its part prepared again, and
/// is told again, as the primary forgets nothing until a fence, which
/// binds, came after it.
///
/// The properties are that no shard decides against another, and that a
/// part prepared can always be decided: its primary never refuses to say.
module collect {
  /// The shards, and which of them is the primary.
  const Shards: Set[str]
  const Primary: str

  pure val Others: Set[str] = Shards.exclude(Set(Primary))

  type Shard = {
    fenced: bool,
    forgot: bool,
    prepared: bool,
    // "none", "committed" or "aborted", as the shard remembers it.
    decided: str,
  }

  var shards: str -> Shard
  /// Each shard as the disks of a majority hold it.
  var kept: str -> Shard
  /// The shards whose prepares the coordinator heard succeeded.
  var heard: Set[str]
  /// What the primary answered, by answer, still on its way to the others.
  var answers: Set[str]
  /// How each shard ended its part or decided, remembered or not (a ghost).
  var ended: str -> Set[str]

  // ------------------------------------------------------------------
  // A shard, asked
  // ------------------------------------------------------------------

  /// Whether `s` decides when told to, rather than refuse.
  def answering(s: str): bool = {
    val held = shards.get(s)
    held.decided != "none" or held.prepared or not(held.forgot)
  }

  /// How `s` decides when told `told`: as it did already, or as told if it
  /// holds a part prepared, or as aborted.
  def decision(s: str, told: str): str = {
    val held = shards.get(s)
    if (held.decided != "none") held.decided
    else if (held.prepared) told
    else "aborted"
  }

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  pure val fresh: Shard =
    { fenced: false, forgot: false, prepared: false, decided: "none" }

  action init = all {
    shards' = Shards.mapBy(_ => fresh),
    kept' = Shards.mapBy(_ => fresh),
    heard' = Set(),
    answers' = Set(),
    ended' = Shards.mapBy(_ => Set()),
  }

  /// `s` becomes `held`, and the disks hold it.
  action bind(s: str, held: Shard): bool = all {
    shards' = shards.set(s, held),
    kept' = kept.set(s, held),
  }

  /// `s` becomes `held`, which a power loss may take back.
  action loosen(s: str, held: Shard): bool = all {
    shards' = shards.set(s, held),
    kept' = kept,
  }

  /// `s` prepares its part: it is not fenced, and does not know how the
  /// transaction was decided.
  action prepare(s: str): bool = all {
    not(shards.get(s).fenced),
    shards.get(s).decided == "none",
    bind(s, { ...shards.get(s), prepared: true }),
    heard' = heard.union(Set(s)),
    answers' = answers, ended' = ended,
  }

  /// `s` takes the decision `told`.
  action decide(s: str, told: str): bool = all {
    answering(s),
    val decided = decision(s, told)
    val after = { ...shards.get(s), prepared: false, decided: decided }
    all {
      if (s != Primary and told == "committed") loosen(s, after) else bind(s, after),
      ended' = ended.setBy(s, ends => ends.union(Set(decided))),
      answers' = if (s == Primary) answers.union(Set(decided)) else answers,
    },
    heard' = heard,
  }

  /// The coordinator, told that every part is prepared, commits.
  action commit: bool = all {
    heard == Shards,
    decide(Primary, "committed"),
  }

  /// Whoever ran into a part prepared asks the primary to abort. It may ask
  /// late, long after the part it found was decided.
  action ask: bool = all {
    heard.intersect(Others) != Set(),
    decide(Primary, "aborted"),
  }

  /// `s` is told what the primary answered.
  action tell(s: str): bool = {
    nondet answer = answers.oneOf()
    decide(s, answer)
  }

  /// The collector fences `s`, which holds no part prepared.
  action fence(s: str): bool = all {
    not(shards.get(s).prepared),
    bind(s, { ...shards.get(s), fenced: true }),
    heard' = heard, answers' = answers, ended' = ended,
  }

  /// Every shard fenced, `s` forgets how it decided.
  action forget(s: str): bool = all {
    Shards.forall(other => shards.get(other).fenced),
    bind(s, { ...shards.get(s), forgot: true, decided: "none" }),
    heard' = heard, answers' = answers, ended' = ended,
  }

  /// The disks of a majority take in what `s` holds.
  action sync(s: str): bool = all {
    kept.get(s) != shards.get(s),
    bind(s, shards.get(s)),
    heard' = heard, answers' = answers, ended' = ended,
  }

  /// The power of a majority of `s` goes: it is left with what the disks
  /// hold.
  action lose(s: str): bool = all {
    kept.get(s) != shards.get(s),
    shards' = shards.set(s, kept.get(s)),
    kept' = kept, heard' = heard, answers' = answers, ended' = ended,
  }

  action step = {
    nondet s = Shards.oneOf()
    nondet other = Others.oneOf()
    any {
      prepare(s),
      commit,
      ask,
      tell(other),
      fence(s),
      forget(s),
      sync(s),
      lose(s),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Every part prepared can be decided: the primary says how.
  val resolvable: bool =
    Shards.exists(s => shards.get(s).prepared) implies answering(Primary)

  /// The primary answers one way, however often it is asked and whatever it
  /// forgot.
  val steady: bool = answers.size() <= 1

  //= docs/cluster.md#durability
  //# a power loss never leaves it applied in only some of them
  /// A shard that committed its part did so as the primary did, and none
  /// that prepared its part aborted what the primary committed.
  val alike: bool = Shards.forall(s =>
    shards.get(s).decided == "none" or Set(shards.get(s).decided) == answers)

  /// No shard ends the transaction both ways, before it forgot and after.
  val once: bool = Shards.forall(s => ended.get(s).size() <= 1)

  val safety: bool = and { resolvable, steady, alike, once }

  // Witnesses: a simulation finds a state where each is false.

  /// No primary is fenced while another shard holds a part prepared.
  val heldPastTheFence: bool = not(and {
    shards.get(Primary).fenced,
    shards.get(Primary).decided == "none",
    Others.exists(s => shards.get(s).prepared),
  })
  /// No shard holds a part again that it committed, for a power loss.
  val heldAgain: bool = not(Others.exists(s =>
    shards.get(s).prepared and ended.get(s) == Set("committed")))
  /// No commit is forgotten by every shard.
  val forgottenCommit: bool = not(and {
    answers == Set("committed"),
    Shards.forall(s => shards.get(s).forgot),
  })
}

module three {
  import collect(Shards = Set("P", "A", "B"), Primary = "P").*

  /// The primary's prepare never came, or is late: it is fenced, and still
  /// says that the transaction aborted. (Found by the simulation of the
  /// whole cluster, which could not settle.)
  run aFencedPrimaryStillAnswersTest =
    init
      .then(prepare("A"))
      .then(fence("P"))
      .then(ask)
      .then(tell("A"))
      .then(fence("A"))
      .expect(answers == Set("aborted") and safety)

  /// Its own part, late, is not prepared any more.
  run aLatePartIsRefusedTest =
    init
      .then(prepare("A"))
      .then(fence("P"))
      .then(prepare("P"))
      .fail()

  /// A shard is not fenced while it holds a part.
  run aFenceWaitsForAPartTest =
    init.then(prepare("A")).then(fence("A")).fail()

  /// A shard that holds a part keeps every shard from forgetting.
  run nothingIsForgottenWhileAPartIsHeldTest =
    init
      .then(prepare("A"))
      .then(fence("P"))
      .then(fence("B"))
      .then(forget("P"))
      .fail()

  /// Whoever asks once it is forgotten is told nothing, not a decision that
  /// may be wrong.
  run aForgottenCommitIsNotAbortedTest =
    init
      .then(prepare("P"))
      .then(prepare("A"))
      .then(prepare("B"))
      .then(commit)
      .then(tell("A"))
      .then(tell("B"))
      .then(fence("P"))
      .then(fence("A"))
      .then(fence("B"))
      .then(forget("P"))
      .then(all { assert(safety), ask })
      .fail()

  /// A shard that a power loss takes the commit from holds its part again,
  /// is not fenced before it is told again, and is told the same.
  run aCommitLostIsToldAgainTest =
    init
      .then(prepare("P"))
      .then(prepare("A"))
      .then(prepare("B"))
      .then(commit)
      .then(tell("A"))
      .then(tell("B"))
      .then(lose("A"))
      .expect(shards.get("A").prepared)
      .then(ask)
      .then(tell("A"))
      .then(fence("A"))
      .expect(shards.get("A").decided == "committed" and safety)

  /// Once it is fenced, no power loss takes the commit from it.
  run aFenceKeepsWhatCameBeforeTest =
    init
      .then(prepare("P"))
      .then(prepare("A"))
      .then(prepare("B"))
      .then(commit)
      .then(tell("A"))
      .then(fence("A"))
      .then(lose("A"))
      .fail()

  /// Nor does one take a part prepared, or what the primary decided.
  run whatBindsIsNotLostTest =
    init
      .then(prepare("P"))
      .then(prepare("A"))
      .then(all { assert(kept == shards), prepare("B") })
      .then(commit)
      .expect(kept == shards)
}
