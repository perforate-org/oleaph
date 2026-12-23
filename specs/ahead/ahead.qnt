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
/// - Each shard holds one key, a count. The call moves one from the first
///   shard to the second while the first has any, so what it writes on each
///   depends on both. It stands for whatever a call reads there, keys or
///   the graph: a claim tells both (`Scout`).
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
  /// The most a count gets to.
  const Most: int

  /// The shard that holds the count the call takes from, which decides.
  pure val Primary: str = "A"
  /// The shard that holds the count it adds to.
  pure val Other: str = "B"
  pure val Shards: Set[str] = Set(Primary, Other)

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Decision = Undecided | Commit | Abort

  /// What a coordinator says the call read (`Claim`): the count of each
  /// shard, and whether it names both as touched.
  type Claim = { a: int, b: int, both: bool }

  /// Where a call stands on a shard (`Standing`): whether its part is
  /// prepared and undecided, for which claim, and how it was decided.
  type Standing = { locked: bool, claim: Claim, decided: Decision }

  /// A standing that a shard's committee vouched for.
  type Shown = { call: str, shard: str, standing: Standing }

  pure val Nothing: Claim = { a: 0, b: 0, both: false }
  pure val Unknown: Standing = { locked: false, claim: Nothing, decided: Undecided }

  /// The count of `s` that `claim` tells.
  pure def claimed(claim: Claim, s: str): int = if (s == Primary) claim.a else claim.b

  /// What the call leaves on `s`, as a shard finds by running it on what
  /// `claim` tells.
  pure def ran(claim: Claim, s: str): int =
    if (claim.a == 0) claimed(claim, s)
    else if (s == Primary) claim.a - 1
    else claim.b + 1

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

  /// Whether a call holds the count of `s`.
  def isLocked(s: str): bool = Calls.exists(c => standings.get((c, s)).locked)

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
    val whole = claim.both
    val bears = claimed(claim, s) == counts.get(s)
    all {
      standings.get((c, s)) == Unknown,
      whole,
      bears,
      not(isLocked(s)),
      stands(c, s, { locked: true, claim: claim, decided: Undecided }),
      counts' = counts,
      serial' = serial,
      forged' = forged,
      added' = added,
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
    if (s == Primary) d == Abort or not(claim.both) or
      proofs.exists(h => h.shard == Other and h.standing.locked and h.standing.claim == claim)
    else proofs.exists(h => h.shard == Primary and decides(h.standing, claim) == d)
  }

  /// `s` is told to decide its part of `c` as `d`, by anyone. What it
  /// writes is what it found itself.
  action decide(c: str, s: str, d: Decision): bool = {
    val held = standings.get((c, s))
    val commits = d == Commit
    val whole = commits and s == Primary
    val now = { a: serial.get(Primary), b: serial.get(Other), both: held.claim.both }
    all {
      held.locked,
      grounded(c, s, d),
      stands(c, s, { ...held, locked: false, decided: d }),
      counts' = if (commits) counts.set(s, ran(held.claim, s)) else counts,
      serial' = if (whole) Shards.mapBy(o => ran(now, o)) else serial,
      forged' = if (whole and held.claim != now) forged.union(Set(c)) else forged,
      added' = added,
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
  }

  action init: bool = all {
    counts' = Shards.mapBy(_ => 1),
    serial' = Shards.mapBy(_ => 1),
    added' = 2,
    standings' = tuples(Calls, Shards).mapBy(_ => Unknown),
    shown' = Set(),
    forged' = Set(),
  }

  action step: bool = {
    nondet c = Calls.oneOf()
    nondet s = Shards.oneOf()
    nondet d = Set(Commit, Abort).oneOf()
    // Whatever the coordinator makes up, and more often what is right about
    // some shard. Few calls are given up before they are prepared.
    nondet a = 0.to(Most).oneOf()
    nondet b = 0.to(Most).oneOf()
    nondet right = Shards.powerset().oneOf()
    nondet rare = 0.to(5).oneOf()
    any {
      prepare(c, s, {
        a: if (right.contains(Primary)) counts.get(Primary) else a,
        b: if (right.contains(Other)) counts.get(Other) else b,
        both: rare != 0,
      }),
      decide(c, s, d),
      all { rare == 0, abortUnprepared(c) },
      add(s),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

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

  /// No shard commits a call that another aborted for the same claim.
  val atomic: bool = Calls.forall(c => not(and {
    standings.get((c, Primary)).decided == Abort,
    standings.get((c, Other)).decided == Commit,
  }))

  val safety: bool = genuine and conserved and whole and atomic

  // Witnesses: a simulation finds a state where each is false.
  val noneCommitted: bool = not(Calls.exists(c => standings.get((c, Other)).decided == Commit))
  val noneSplit: bool = not(Calls.exists(c => and {
    standings.get((c, Primary)).locked,
    standings.get((c, Other)).locked,
    standings.get((c, Primary)).claim != standings.get((c, Other)).claim,
  }))
}

/// Two calls at a time.
module c2 {
  import ahead(Calls = Set("c", "d"), Most = 3).*

  pure def reads(a: int, b: int): Claim = { a: a, b: b, both: true }

  /// An honest claim commits on both shards, each writing what it found.
  run anHonestClaimCommitsTest =
    init
      .then(prepare("c", "A", reads(1, 1)))
      .then(prepare("c", "B", reads(1, 1)))
      .then(decide("c", "A", Commit))
      .then(all { assert(safety), decide("c", "B", Commit) })
      .then(all { assert(counts == Map("A" -> 0, "B" -> 2)), assert(safety), add("A") })

  /// A shard refuses a claim its own count does not bear out.
  run aShardRefusesALieAboutItselfTest =
    init.then(prepare("c", "B", reads(1, 0))).fail()

  /// A claim that is wrong about the other shard is prepared, and stops
  /// there: no proof of the other shard names that claim.
  run aLieAboutAnotherShardNeverCommitsTest =
    init
      .then(prepare("c", "A", reads(1, 0)))
      .then(prepare("c", "B", reads(1, 1)))
      .then(all { assert(safety), decide("c", "A", Commit).fail() })

  /// The other shard lets go of its part once the primary is shown prepared
  /// for another claim: that primary never commits this one.
  run aShardLetsGoOfAnotherClaimTest =
    init
      .then(prepare("c", "B", reads(3, 1)))
      .then(prepare("c", "A", reads(1, 1)))
      .then(all { assert(safety), decide("c", "B", Abort) })
      .then(all { assert(counts == Map("A" -> 1, "B" -> 1)), assert(safety), add("B") })

  /// A shard decides nothing on the coordinator's word.
  run noShardCommitsUnprovedTest =
    init
      .then(prepare("c", "A", reads(1, 1)))
      .then(decide("c", "A", Commit))
      .fail()

  /// A claim that leaves out a shard the call touches is refused.
  run aClaimNamesEveryShardTest =
    init.then(prepare("c", "A", { ...reads(1, 3), both: false })).fail()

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
