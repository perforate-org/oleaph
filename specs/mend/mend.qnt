// -*- mode: Bluespec; -*-

/// How the nodes keep the chunks of Oleaph Storage where their shard's
/// replicas are: a replica that lacks a chunk pulls it, and a node whose
/// replica left hands its chunks over before it lets go of them
/// (`Mending` in `crates/access/objects/src/chunks/mending.rs`, `Depot` in
/// `crates/access/objects/src/chunks/depot.rs`).
///
/// A chunk lies beside a shard's replicas, not in the shard's history,
/// which only names it. So nothing but this keeps it alive as replicas
/// come and go: a put has a majority hold it and then names it, and from
/// then on every node looks after its own copy, going by a registry of
/// who holds the shard that it may know late.
///
/// The model is of one chunk and one shard:
///
/// - The shard's placement changes one replica at a time. A replica is
///   there as soon as it is placed and leaves some time after it no
///   longer is. Each node knows the placement as of some earlier change.
/// - A copy is whole or bad: a disk may lose a copy, or rot it, which no
///   one sees until the copy is read.
/// - A copy is as old as the last time it was held. A sweep removes one
///   that nothing names if it was last held more than the grace ago
///   (`GRACE`), which is longer than any put takes.
/// - A node that is not among the holders it knows of asks every one of
///   them to say that it has the chunk, hands it to those that
///   lack it, and removes its own copy once all have it, unless that copy
///   was held since it began.
/// - A node that holds a replica answers whether it has the chunk only
///   once it read it whole, and its copy is then as new as one held now.
///   That is what keeps two nodes, each of which believes that the other
///   is the holder, from both letting go. That it must hold a replica to
///   answer is for progress, not safety: two nodes without one would
///   otherwise keep each other's copy new for good.
///
/// The property is that a chunk that something names has, at any time, as
/// many whole copies as a put makes, less those the disks lost.
module mend {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The nodes.
  const Nodes: Set[int]
  /// The replicas the shard has.
  const Replicas: int
  /// How many times the placement changes.
  const MaxMoves: int
  /// How many copies the disks lose.
  const MaxLost: int

  /// The replicas that hold a chunk before a put names it.
  pure val Majority: int = Replicas / 2 + 1

  pure val Placements: Set[Set[int]] = Nodes.powerset().filter(p => p.size() == Replicas)

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Copy = Absent | Bad | Whole

  /// What a node is about to do with its copy: nothing, sweep it as it
  /// read that nothing names it, or let go of it once the holders left to
  /// ask have it.
  type Round = Idle | Sweeping | Leaving(Set[int])

  /// A put: the holders it asks, and those that hold the chunk.
  type Putting = { asked: Set[int], held: Set[int] }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// Where the shard has been placed, the last where it is now.
  var placed: List[Set[int]]
  /// The nodes that hold a replica.
  var replicas: Set[int]
  /// The placement each node knows: its index in `placed`.
  var known: int -> int
  /// Each node's copy.
  var copies: int -> Copy
  /// The nodes whose copy was last held more than the grace ago.
  var old: Set[int]
  /// What each node is about to do.
  var rounds: int -> Round
  /// The nodes whose copy was held since their round began.
  var renewed: Set[int]
  /// Whether an object names the chunk.
  var named: bool
  /// The put under way, asking no one when there is none.
  var putting: Putting
  /// How many copies the disks lost.
  var lost: int

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  pure val NoPut: Putting = { asked: Set(), held: Set() }

  def isPutting: bool = putting.asked != Set()

  def now: Set[int] = placed[placed.length() - 1]

  /// The holders `n` knows of.
  def holders(n: int): Set[int] = placed[known.get(n)]

  /// `n` holds the chunk whole, as of now.
  action holds(n: int): bool = all {
    copies' = copies.put(n, Whole),
    old' = old.exclude(Set(n)),
    renewed' = renewed.union(Set(n)),
  }

  action sameCopies: bool = all { copies' = copies, old' = old, renewed' = renewed }

  action samePlaces: bool = all { placed' = placed, replicas' = replicas, known' = known }

  action sameNames: bool = all { named' = named, putting' = putting }

  /// The shard moves to `place`, whose replicas are there at once.
  action move(place: Set[int]): bool = all {
    placed.length() <= MaxMoves,
    place.exclude(now).size() == 1,
    placed' = placed.append(place),
    replicas' = replicas.union(place),
    known' = known,
    sameCopies,
    sameNames,
    rounds' = rounds,
    lost' = lost,
  }

  /// A replica that is no longer placed leaves `n`.
  action leave(n: int): bool = all {
    replicas.contains(n),
    not(now.contains(n)),
    replicas' = replicas.exclude(Set(n)),
    placed' = placed,
    known' = known,
    sameCopies,
    sameNames,
    rounds' = rounds,
    lost' = lost,
  }

  /// `n` learns the placement at `index`.
  action learn(n: int, index: int): bool = all {
    known.get(n) < index,
    index < placed.length(),
    known' = known.put(n, index),
    placed' = placed,
    replicas' = replicas,
    sameCopies,
    sameNames,
    rounds' = rounds,
    lost' = lost,
  }

  /// A writer that knows the placement at `index` begins a put.
  action begin(index: int): bool = all {
    not(isPutting),
    index < placed.length(),
    putting' = { asked: placed[index], held: Set() },
    named' = named,
    samePlaces,
    sameCopies,
    rounds' = rounds,
    lost' = lost,
  }

  /// `n` holds the chunk for the put. It compares a copy it has with the
  /// chunk, and writes it anew when it is bad.
  action hold(n: int): bool = all {
    putting.asked.contains(n),
    replicas.contains(n),
    holds(n),
    putting' = { ...putting, held: putting.held.union(Set(n)) },
    named' = named,
    samePlaces,
    rounds' = rounds,
    lost' = lost,
  }

  /// The put names the chunk, which a majority holds.
  action name: bool = all {
    isPutting,
    putting.held.size() >= Majority,
    named' = true,
    putting' = NoPut,
    samePlaces,
    sameCopies,
    rounds' = rounds,
    lost' = lost,
  }

  /// The put is given up.
  action giveUp: bool = all {
    isPutting,
    putting' = NoPut,
    named' = named,
    samePlaces,
    sameCopies,
    rounds' = rounds,
    lost' = lost,
  }

  /// The last object that names the chunk is deleted.
  action unname: bool = all {
    named,
    named' = false,
    putting' = putting,
    samePlaces,
    sameCopies,
    rounds' = rounds,
    lost' = lost,
  }

  /// The grace passes: no put goes on for as long.
  action age: bool = all {
    not(isPutting),
    old' = Nodes,
    copies' = copies,
    renewed' = renewed,
    samePlaces,
    sameNames,
    rounds' = rounds,
    lost' = lost,
  }

  /// `n`'s disk loses its copy, or rots it.
  action lose(n: int, left: Copy): bool = all {
    lost < MaxLost,
    copies.get(n) == Whole,
    copies' = copies.put(n, left),
    lost' = lost + 1,
    old' = old,
    renewed' = renewed,
    samePlaces,
    sameNames,
    rounds' = rounds,
  }

  /// `n` reads its copy, finds it bad, and removes it.
  action scrub(n: int): bool = all {
    copies.get(n) == Bad,
    copies' = copies.put(n, Absent),
    old' = old,
    renewed' = renewed,
    samePlaces,
    sameNames,
    rounds' = rounds,
    lost' = lost,
  }

  /// `n`, which holds a replica or knows it is to, lacks the chunk and
  /// pulls it from `from`, any node that has it.
  action pull(n: int, from: int): bool = all {
    named,
    replicas.contains(n) or holders(n).contains(n),
    copies.get(n) == Absent,
    copies.get(from) == Whole,
    holds(n),
    samePlaces,
    sameNames,
    rounds' = rounds,
    lost' = lost,
  }

  /// `n` begins to sweep its copy, old and named by nothing.
  action beginSweep(n: int): bool = all {
    rounds.get(n) == Idle,
    copies.get(n) != Absent,
    old.contains(n),
    not(named),
    rounds' = rounds.put(n, Sweeping),
    renewed' = renewed.exclude(Set(n)),
    copies' = copies,
    old' = old,
    samePlaces,
    sameNames,
    lost' = lost,
  }

  /// `n` sweeps its copy, unless it was held since it began.
  action sweep(n: int): bool = all {
    rounds.get(n) == Sweeping,
    copies' = if (not(renewed.contains(n))) copies.put(n, Absent) else copies,
    rounds' = rounds.put(n, Idle),
    old' = old,
    renewed' = renewed,
    samePlaces,
    sameNames,
    lost' = lost,
  }

  /// `n`, which is not among the holders it knows of, begins to let go of
  /// its copy of a chunk that is named.
  action beginLeaving(n: int): bool = all {
    rounds.get(n) == Idle,
    named,
    copies.get(n) == Whole,
    not(holders(n).contains(n)),
    rounds' = rounds.put(n, Leaving(holders(n))),
    renewed' = renewed.exclude(Set(n)),
    copies' = copies,
    old' = old,
    samePlaces,
    sameNames,
    lost' = lost,
  }

  /// `m`, asked by `n`, says that it has the chunk, once it read it
  /// whole: its copy is new again.
  action confirm(n: int, m: int): bool = match rounds.get(n) {
    | Leaving(left) => all {
      left.contains(m),
      replicas.contains(m),
      copies.get(m) == Whole,
      holds(m),
      rounds' = rounds.put(n, Leaving(left.exclude(Set(m)))),
      samePlaces,
      sameNames,
      lost' = lost,
    }
    | _ => all { false, holds(m), rounds' = rounds, samePlaces, sameNames, lost' = lost }
  }

  /// `m`, asked by `n`, lacks the chunk, and holds what `n` hands it.
  action hand(n: int, m: int): bool = match rounds.get(n) {
    | Leaving(left) => all {
      left.contains(m),
      replicas.contains(m),
      copies.get(m) != Whole,
      copies.get(n) == Whole,
      holds(m),
      rounds' = rounds.put(n, Leaving(left.exclude(Set(m)))),
      samePlaces,
      sameNames,
      lost' = lost,
    }
    | _ => all { false, holds(m), rounds' = rounds, samePlaces, sameNames, lost' = lost }
  }

  /// `n` removes its copy once every holder it asked has the chunk,
  /// unless it was held since it began.
  action letGo(n: int): bool = all {
    rounds.get(n) == Leaving(Set()),
    copies' = if (not(renewed.contains(n))) copies.put(n, Absent) else copies,
    rounds' = rounds.put(n, Idle),
    old' = old,
    renewed' = renewed,
    samePlaces,
    sameNames,
    lost' = lost,
  }

  /// `n`'s round is cut short: a holder did not answer, or `n` stopped.
  action stop(n: int): bool = all {
    rounds.get(n) != Idle,
    rounds' = rounds.put(n, Idle),
    samePlaces,
    sameCopies,
    sameNames,
    lost' = lost,
  }

  /// The shard is at `at`, and nothing was put yet.
  action initAt(at: Set[int]): bool = all {
    placed' = [at],
    replicas' = at,
    known' = Nodes.mapBy(_ => 0),
    copies' = Nodes.mapBy(_ => Absent),
    old' = Set(),
    rounds' = Nodes.mapBy(_ => Idle),
    renewed' = Set(),
    named' = false,
    putting' = NoPut,
    lost' = 0,
  }

  action init: bool = {
    nondet at = Placements.oneOf()
    initAt(at)
  }

  action step: bool = {
    nondet n = Nodes.oneOf()
    nondet m = Nodes.oneOf()
    nondet place = Placements.oneOf()
    nondet index = 0.to(MaxMoves).oneOf()
    nondet bad = Set(Absent, Bad).oneOf()
    any {
      move(place),
      leave(n),
      learn(n, index),
      begin(index),
      hold(n),
      name,
      giveUp,
      unname,
      age,
      lose(n, bad),
      scrub(n),
      pull(n, m),
      beginSweep(n),
      sweep(n),
      beginLeaving(n),
      confirm(n, m),
      hand(n, m),
      letGo(n),
      stop(n),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  def whole: Set[int] = Nodes.filter(n => copies.get(n) == Whole)

  /// A named chunk has as many whole copies as a put makes, less those
  /// the disks lost.
  val outlasts: bool = named implies whole.size() >= Majority - lost

  val safety: bool = outlasts

  /// A named chunk is whole where the shard is, and none of those
  /// replicas were there first.
  val movedAway: bool = named and whole == now and whole.intersect(placed[0]) == Set()
}

/// Three replicas on four nodes, one copy of which a disk loses.
module n4r3 {
  import mend(Nodes = 1.to(4), Replicas = 3, MaxMoves = 3, MaxLost = 1).*

  /// A put that only a majority holds: `a` and `b` of the three.
  action putOn(a: int, b: int): bool =
    begin(placed.length() - 1).then(hold(a)).then(hold(b)).then(name)

  /// The replica that missed the put pulls the chunk.
  run aReplicaThatMissedAPutPullsTest =
    initAt(Set(1, 2, 3))
      .then(putOn(1, 2))
      .then(pull(3, 1))
      .then(all { assert(whole == Set(1, 2, 3)), assert(safety), pull(3, 1).fail() })

  /// A replica placed on a new node pulls the chunk, also from the node
  /// that left, which then lets go of it.
  run aChunkFollowsItsReplicasTest =
    initAt(Set(1, 2, 3))
      .then(putOn(1, 2))
      .then(move(Set(2, 3, 4)))
      .then(leave(1))
      .then(pull(4, 1))
      .then(learn(1, 1))
      .then(beginLeaving(1))
      .then(confirm(1, 2))
      .then(hand(1, 3))
      .then(confirm(1, 4))
      .then(letGo(1))
      .then(all { assert(whole == Set(2, 3, 4)), assert(safety), age })

  /// A node does not let go of its copy while a holder has not said it
  /// has the chunk.
  run aNodeWaitsForEveryHolderTest =
    initAt(Set(1, 2, 3))
      .then(putOn(1, 2))
      .then(move(Set(2, 3, 4)))
      .then(leave(1))
      .then(learn(1, 1))
      .then(beginLeaving(1))
      .then(confirm(1, 2))
      .then(letGo(1))
      .fail()

  /// A bad copy is not said to be there: the holder is handed the chunk.
  run aBadCopyIsNotCountedTest =
    initAt(Set(1, 2, 3))
      .then(putOn(1, 2))
      .then(lose(2, Bad))
      .then(move(Set(2, 3, 4)))
      .then(leave(1))
      .then(learn(1, 1))
      .then(beginLeaving(1))
      .then(confirm(1, 2))
      .fail()

  /// A put of a chunk whose copy rotted writes it anew.
  run aPutMendsABadCopyTest =
    initAt(Set(1, 2, 3))
      .then(putOn(1, 2))
      .then(lose(2, Bad))
      .then(unname)
      .then(putOn(2, 3))
      .then(all { assert(whole == Set(1, 2, 3)), assert(safety), scrub(2).fail() })

  /// A chunk that a put holds again is not swept, though the sweep read
  /// that nothing names it.
  run aSweepSparesWhatIsHeldAgainTest =
    initAt(Set(1, 2, 3))
      .then(putOn(1, 2))
      .then(unname)
      .then(age)
      .then(beginSweep(1))
      .then(beginSweep(2))
      .then(putOn(1, 2))
      .then(sweep(1))
      .then(sweep(2))
      .then(all { assert(whole == Set(1, 2)), assert(safety), age })

  /// A chunk held and not named yet is not swept within the grace.
  run aSweepSparesWhatAPutHoldsTest =
    initAt(Set(1, 2, 3))
      .then(begin(0))
      .then(hold(1))
      .then(hold(2))
      .then(all { assert(safety), beginSweep(1).fail() })

  /// A chunk nothing names is swept once the grace passed.
  run aChunkNothingNamesIsSweptTest =
    initAt(Set(1, 2, 3))
      .then(putOn(1, 2))
      .then(unname)
      .then(age)
      .then(beginSweep(1))
      .then(sweep(1))
      .then(beginSweep(2))
      .then(sweep(2))
      .then(all { assert(whole == Set()), assert(safety), age })

  /// Nor is one that is named, however old.
  run aNamedChunkIsNotSweptTest =
    initAt(Set(1, 2, 3))
      .then(putOn(1, 2))
      .then(age)
      .then(beginSweep(1))
      .fail()
}

/// One replica on three nodes, whose only copy goes where it goes.
module n3r1 {
  import mend(Nodes = 1.to(3), Replicas = 1, MaxMoves = 3, MaxLost = 0).*

  /// The shard goes from 1 to 2 and back to 1. Node 2 asks node 1, which
  /// has its copy still, while node 1, which has not heard, lets go of its
  /// own on node 2's word: the word it gave made its copy new, so it does
  /// not.
  run twoNodesDoNotBothLetGoTest =
    initAt(Set(1))
      .then(begin(0))
      .then(hold(1))
      .then(name)
      .then(move(Set(2)))
      .then(leave(1))
      .then(learn(1, 1))
      .then(beginLeaving(1))
      .then(hand(1, 2))
      .then(move(Set(1)))
      .then(leave(2))
      .then(learn(2, 2))
      .then(beginLeaving(2))
      .then(confirm(2, 1))
      .then(letGo(2))
      .then(letGo(1))
      .then(all { assert(whole == Set(1)), assert(safety), age })

  /// A replica pulls the chunk from the node that held the last one.
  run aReplicaPullsFromTheNodeThatLeftTest =
    initAt(Set(1))
      .then(begin(0))
      .then(hold(1))
      .then(name)
      .then(move(Set(2)))
      .then(leave(1))
      .then(pull(2, 1))
      .then(learn(1, 1))
      .then(beginLeaving(1))
      .then(confirm(1, 2))
      .then(letGo(1))
      .then(all { assert(movedAway), assert(safety), age })
}
