// -*- mode: Bluespec; -*-

/// How a directory of namespaces has the committee of a shard found another
/// beside it: the shard starts empty, on the same nodes, and takes namespaces
/// once it runs. The directory asks (`Ask::Found`), the members consent
/// (`Reshaping::Found`), the directory says where the new shard stands
/// (`Ask::Bear`), the members start it as their replicas of the old shard
/// learn that, and the directory places namespaces there on a proof that it
/// runs (`Ask::Start`).
///
/// The code is `oleaph_meta::tenants::founding` for the directory,
/// `oleaph_bft::Founding` and `Consent::founding` for what the members sign,
/// `Listings` (`oleaph_bft`, `replica/listing.rs`) for how a replica of the old
/// shard hands on what the directory says was born beside it, and
/// `chores::found` and `charter::lineage` for the nodes.
///
/// The model is at the level of the protocol:
///
/// - The directory is one sequence of changes, as in `specs/tenants`. What it
///   once asked may be proved for ever: a node may read an ask that another
///   followed since. What it says of births is read in order, as the replicas of
///   a shard follow it by its versions (`specs/registry`), each as late as it
///   likes.
/// - Signatures are unforgeable. A faulty node signs any founding.
/// - A member posts a key for the new shard through the blocks of the old one,
///   under the tenure `Founder(round)`: one key to a round. The heirs are the
///   members of the old shard, all of them, those that posted under that key and
///   the others under the key they have there (`Division::seats` asks the same
///   of a split).
/// - The old shard's committee stays as it is: `specs/tenure` checks how one
///   follows another, and the directory takes the consent of the one it says
///   stands there.
/// - Which namespaces go to the new shard is `specs/tenants`'s, which takes it
///   that a shard they are placed on runs.
module founding {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The members of each shard that is there from the start.
  const Seats: int -> Set[str]
  const Faulty: Set[str]
  /// Those whose operators let them found shards.
  const Willing: Set[str]
  /// The shards each node holds that this directory knows nothing of.
  const Foreign: str -> Set[int]
  /// The ids a steward may ask for, and how often one asks at most.
  const Ids: Set[int]
  const MostRounds: int

  pure val Shards: Set[int] = Seats.keys()
  pure val Nodes: Set[str] = Shards.map(s => Seats.get(s)).flatten()
  pure val Correct: Set[str] = Nodes.exclude(Faulty)

  /// `f` and the quorum of a committee of `n`, as `committee::faults` and
  /// `committee::quorum`.
  pure def faults(n: int): int = (n - 1) / 3
  pure def quorum(n: int): int = n - faults(n)

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// What the directory asks of the committee of `beside`, in its `round`.
  type Asked = { beside: int, round: int, shard: int }

  /// What the members of `beside` consent to: that `shard` starts with them,
  /// those of `fresh` under the keys they posted in `round`.
  type Founding = { beside: int, round: int, shard: int, fresh: Set[str] }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// What the directory waits for beside each shard, and whether it is `born`
  /// or yet `wanted`.
  var waits: int -> { asked: Asked, stage: str }
  /// The round of the last it asked for.
  var rounds: int
  /// Every ask it ever made, which anyone may prove.
  var asks: Set[Asked]
  /// The shards it says were born, by their ids, and in the order it said so.
  var stands: int -> Founding
  var births: List[Founding]
  /// The shards it places namespaces on, of those.
  var placed: Set[int]
  /// The keys posted: by whom, beside which shard and in which round.
  var posted: Set[{ node: str, beside: int, round: int }]
  /// What each correct node signed.
  var consented: Set[(str, Founding)]
  /// How many of the births each member's replica of a shard has read.
  var followed: (str, int) -> int
  /// The shards each correct node started, and with whom.
  var runs: Set[{ node: str, founding: Founding }]

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  /// Whether `node` holds a shard `id` by now.
  def holds(node: str, id: int): bool = or {
    Foreign.get(node).contains(id),
    runs.exists(r => r.node == node and r.founding.shard == id),
  }

  pure def asksFor(f: Founding): Asked = { beside: f.beside, round: f.round, shard: f.shard }

  /// Whether the committee of the shard it is beside can hand the new one to
  /// itself: no more members than may be faulty go there under the key they
  /// have already (`Founding::seats`).
  pure def seats(f: Founding): bool =
    val members = Seats.get(f.beside)
    and {
      f.fresh.subseteq(members),
      members.exclude(f.fresh).size() <= faults(members.size()),
    }

  /// Whether a quorum of that committee signed `f`, the faulty ones always.
  def isConsented(f: Founding): bool =
    val members = Seats.get(f.beside)
    val signers = members.filter(n => Faulty.contains(n) or consented.contains((n, f)))
    signers.size() >= quorum(members.size())

  /// Whether a quorum of the heirs of `f` could prove a state of the new shard.
  def isRunning(f: Founding): bool =
    val members = Seats.get(f.beside)
    val started = members.filter(n =>
      Faulty.contains(n) or runs.contains({ node: n, founding: f }))
    started.size() >= quorum(members.size())

  // ------------------------------------------------------------------
  // The directory
  // ------------------------------------------------------------------

  /// A steward has it ask the committee of `beside` for the shard `id`, in
  /// place of any it asked of that before.
  action ask(beside: int, id: int): bool =
    val asked = { beside: beside, round: rounds + 1, shard: id }
    all {
      rounds < MostRounds,
      not(stands.keys().union(Shards).contains(id)),
      waits.keys().forall(b => b != beside implies waits.get(b).asked.shard != id),
      rounds' = rounds + 1,
      waits' = waits.put(beside, { asked: asked, stage: "wanted" }),
      asks' = asks.union(Set(asked)),
      stands' = stands, births' = births, placed' = placed, posted' = posted,
      consented' = consented, followed' = followed, runs' = runs,
    }

  /// It learns that the committee consented to `f`, and says where the new
  /// shard stands.
  action bear(f: Founding): bool = all {
    waits.keys().contains(f.beside),
    waits.get(f.beside).stage == "wanted",
    waits.get(f.beside).asked == asksFor(f),
    seats(f),
    isConsented(f),
    waits' = waits.setBy(f.beside, w => { ...w, stage: "born" }),
    stands' = stands.put(f.shard, f),
    births' = births.append(f),
    rounds' = rounds, asks' = asks, placed' = placed, posted' = posted,
    consented' = consented, followed' = followed, runs' = runs,
  }

  /// It learns that the shard born beside `beside` runs, and places namespaces
  /// there from then on.
  action start(beside: int): bool = all {
    waits.keys().contains(beside),
    val id = waits.get(beside).asked.shard
    all {
      waits.get(beside).stage == "born",
      isRunning(stands.get(id)),
      placed' = placed.union(Set(id)),
    },
    waits' = waits.keys().exclude(Set(beside)).mapBy(b => waits.get(b)),
    rounds' = rounds, asks' = asks, stands' = stands, births' = births, posted' = posted,
    consented' = consented, followed' = followed, runs' = runs,
  }

  // ------------------------------------------------------------------
  // The members
  // ------------------------------------------------------------------

  /// Whether `node`, whose operator lets it, would found what `asked` says,
  /// which the directory asked for once.
  def isFor(node: str, asked: Asked): bool = and {
    Willing.contains(node),
    Seats.get(asked.beside).contains(node),
    not(holds(node, asked.shard)),
  }

  /// `node` posts the key it is to vote with in the shard `asked` for.
  action post(node: str, asked: Asked): bool = all {
    asks.contains(asked),
    Faulty.contains(node) or isFor(node, asked),
    posted' = posted.union(Set({ node: node, beside: asked.beside, round: asked.round })),
    waits' = waits, rounds' = rounds, asks' = asks, stands' = stands, births' = births,
    placed' = placed, consented' = consented, followed' = followed, runs' = runs,
  }

  /// `node`, a correct one, consents to `f`. It may have to another of the same
  /// round, which names more of the keys posted since.
  action consent(node: str, f: Founding): bool = all {
    asks.contains(asksFor(f)),
    isFor(node, asksFor(f)),
    seats(f),
    f.fresh.forall(n => posted.contains({ node: n, beside: f.beside, round: f.round })),
    consented' = consented.union(Set((node, f))),
    waits' = waits, rounds' = rounds, asks' = asks, stands' = stands, births' = births,
    placed' = placed, posted' = posted, followed' = followed, runs' = runs,
  }

  /// The replica of `beside` on `node`, a correct one, reads the next birth
  /// that the directory tells of. If it is beside its own shard, the node
  /// starts the new one, unless it holds one of that id: whether it consented
  /// or not, as the shard is safe only with no more of its members faulty than
  /// it was founded for.
  action follow(node: str, beside: int): bool =
    val read = followed.get((node, beside))
    all {
      read < births.length(),
      val f = births[read]
      runs' = if (f.beside == beside and not(holds(node, f.shard)))
        runs.union(Set({ node: node, founding: f }))
      else runs,
      followed' = followed.set((node, beside), read + 1),
      waits' = waits, rounds' = rounds, asks' = asks, stands' = stands, births' = births,
      placed' = placed, posted' = posted, consented' = consented,
    }

  // ------------------------------------------------------------------
  // Runs
  // ------------------------------------------------------------------

  action init: bool = all {
    waits' = Map(),
    rounds' = 0,
    asks' = Set(),
    stands' = Map(),
    births' = List(),
    placed' = Set(),
    posted' = Set(),
    consented' = Set(),
    followed' = Shards.map(s => Seats.get(s).intersect(Correct).map(n => (n, s))).flatten().mapBy(_ => 0),
    runs' = Set(),
  }

  /// The foundings that may be signed or brought: of what was asked for, with
  /// those that posted a key.
  def posters(asked: Asked): Set[str] =
    posted.filter(k => k.beside == asked.beside and k.round == asked.round).map(k => k.node)

  action step: bool = any {
    nondet beside = Shards.oneOf()
    nondet id = Ids.oneOf()
    ask(beside, id),
    all {
      asks != Set(),
      nondet asked = asks.oneOf()
      nondet node = Seats.get(asked.beside).oneOf()
      nondet fresh = posters(asked).powerset().oneOf()
      val f = { beside: asked.beside, round: asked.round, shard: asked.shard, fresh: fresh }
      any {
        post(node, asked),
        all { Correct.contains(node), consent(node, f) },
        // Most of what a quorum signs names all that posted.
        all { Correct.contains(node), consent(node, { ...f, fresh: posters(asked) }) },
        bear(f),
        bear({ ...f, fresh: posters(asked) }),
      },
    },
    nondet beside = Shards.oneOf()
    start(beside),
    nondet replica = followed.keys().oneOf()
    follow(replica._1, replica._2),
  }

  // ------------------------------------------------------------------
  // Safety
  // ------------------------------------------------------------------

  /// All that hold a new shard hold the one the directory tells of, with the
  /// same members under the same keys: no two histories share its id.
  val oneFirst: bool = runs.forall(r => and {
    stands.keys().contains(r.founding.shard),
    stands.get(r.founding.shard) == r.founding,
  })

  /// A node runs no two shards of one id, from wherever they came.
  val apart: bool = runs.forall(r => and {
    not(Foreign.get(r.node).contains(r.founding.shard)),
    runs.forall(o => (o.node == r.node and o.founding.shard == r.founding.shard) implies o == r),
  })

  /// The key a member posted for one new shard decides no other.
  val keyedOnce: bool = asks.forall(a => asks.forall(b =>
    (a.beside == b.beside and a.round == b.round) implies a.shard == b.shard))

  /// No shard is born but one the directory asked for last beside that shard,
  /// at that point, and more members than may be faulty founded it whose
  /// operators let them.
  val wished: bool = births.indices().forall(i =>
    val f = births[i]
    val members = Seats.get(f.beside)
    val correct = members.filter(n => Willing.contains(n) and consented.contains((n, f)))
    and {
      asks.contains(asksFor(f)),
      correct.size() >= quorum(members.size()) - faults(members.size()),
      members.exclude(f.fresh).size() <= faults(members.size()),
    })

  /// What waits beside a shard that was born is that shard.
  val awaited: bool = waits.keys().forall(b => and {
    waits.get(b).asked.round <= rounds,
    waits.get(b).stage == "born" implies and {
      stands.keys().contains(waits.get(b).asked.shard),
      asksFor(stands.get(waits.get(b).asked.shard)) == waits.get(b).asked,
    },
  })

  /// Whoever is placed on a new shard finds it there: enough of its correct
  /// members started it to go on without the others.
  val runningFirst: bool = placed.forall(id => and {
    stands.keys().contains(id),
    isRunning(stands.get(id)),
  })

  val safety: bool = oneFirst and apart and keyedOnce and wished and awaited and runningFirst

  /// Witnesses: that these fail shows that the runs reach what they deny.
  val nonePlaced: bool = placed == Set()
  val noneRefounded: bool = births.length() < 2
}

/// Four nodes, one of them faulty, that hold two shards. Node `d` was let found
/// none, and `c` holds a shard 4 of another network.
module n4 {
  import founding(
    Seats = Map(1 -> Set("a", "b", "c", "d"), 2 -> Set("a", "b", "c", "d")),
    Faulty = Set("b"),
    Willing = Set("a", "b", "c"),
    Foreign = Map("a" -> Set(), "b" -> Set(), "c" -> Set(4), "d" -> Set()),
    Ids = Set(3, 4, 5),
    MostRounds = 3
  ).*

  pure def asking(beside: int, round: int, shard: int): Asked =
    { beside: beside, round: round, shard: shard }
  pure def founded(asked: Asked, fresh: Set[str]): Founding =
    { beside: asked.beside, round: asked.round, shard: asked.shard, fresh: fresh }

  pure val Three: Set[str] = Set("a", "b", "c")
  pure val First: Founding = founded(asking(1, 1, 3), Three)

  /// The three that are let post their keys and consent.
  action agreed(asked: Asked): bool =
    post("a", asked)
      .then(post("b", asked))
      .then(post("c", asked))
      .then(consent("a", founded(asked, Three)))
      .then(consent("c", founded(asked, Three)))

  run bornTest =
    init.then(ask(1, 3)).then(agreed(asking(1, 1, 3))).then(bear(First))

  /// A shard is founded, runs, and takes namespaces; `d` holds it as well.
  run foundTest =
    bornTest
      .then(follow("a", 1))
      .then(follow("d", 1))
      .then(start(1))
      .then(all {
        assert(placed == Set(3)),
        assert(runs.map(r => r.node) == Set("a", "d")),
        assert(safety),
        follow("a", 2),
      })
      .then(all { assert(runs.size() == 2), assert(safety), follow("c", 1) })

  /// It takes none before enough of its members started it.
  run startEarlyTest = bornTest.then(follow("a", 1)).then(start(1)).fail()

  /// Nor is it born without a quorum, whatever the faulty one signs.
  run fewConsentTest =
    init
      .then(ask(1, 3))
      .then(post("a", asking(1, 1, 3)))
      .then(post("b", asking(1, 1, 3)))
      .then(post("c", asking(1, 1, 3)))
      .then(consent("a", First))
      .then(bear(First))
      .fail()

  /// Nor under keys that too many of its members have elsewhere.
  run fewPostedTest =
    init
      .then(ask(1, 3))
      .then(post("a", asking(1, 1, 3)))
      .then(post("b", asking(1, 1, 3)))
      .then(consent("a", founded(asking(1, 1, 3), Set("a", "b"))))
      .fail()

  /// One whose operator did not let it consents to none.
  run unwillingTest = init.then(ask(1, 3)).then(post("d", asking(1, 1, 3))).fail()

  /// Nor does one that holds a shard of that id.
  run foreignTest = init.then(ask(1, 4)).then(post("c", asking(1, 1, 4))).fail()

  /// A consent to what was asked before founds nothing once another was.
  run staleTest =
    init
      .then(ask(1, 3))
      .then(agreed(asking(1, 1, 3)))
      .then(ask(1, 5))
      .then(bear(First))
      .fail()

  /// Nor when the same was asked for again.
  run againTest =
    init
      .then(ask(1, 3))
      .then(agreed(asking(1, 1, 3)))
      .then(ask(1, 3))
      .then(bear(First))
      .fail()

  /// Each ask has a round of its own, so that no key serves two shards.
  run roundsTest =
    init
      .then(ask(1, 3))
      .then(ask(1, 5))
      .then(all { assert(safety), post("a", asking(1, 2, 5)) })

  /// No shard is asked for that is there, nor beside two.
  run thereTest = bornTest.then(ask(2, 3)).fail()
  run thereStartedTest =
    bornTest.then(follow("a", 1)).then(follow("c", 1)).then(start(1)).then(ask(2, 3)).fail()
  run twoTest = init.then(ask(1, 3)).then(ask(2, 3)).fail()

  /// Once it is born, another founding of the same round changes nothing.
  run bornOnceTest =
    init
      .then(ask(1, 3))
      .then(agreed(asking(1, 1, 3)))
      .then(bear(First))
      .then(bear(First))
      .fail()

  /// A shard that was born stays so when another is asked for beside the same.
  run nextTest =
    bornTest
      .then(ask(1, 5))
      .then(follow("a", 1))
      .then(agreed(asking(1, 2, 5)))
      .then(bear(founded(asking(1, 2, 5), Three)))
      .then(follow("a", 1))
      .then(all {
        assert(runs.map(r => r.founding.shard) == Set(3, 5)),
        assert(safety),
        follow("d", 1),
      })
}

/// All let theirs found shards, and node `c` holds shard 4 of another network,
/// which the others found: it leaves theirs alone.
module n4all {
  import founding(
    Seats = Map(1 -> Set("a", "b", "c", "d"), 2 -> Set("a", "b", "c", "d")),
    Faulty = Set("b"),
    Willing = Set("a", "b", "c", "d"),
    Foreign = Map("a" -> Set(), "b" -> Set(), "c" -> Set(4), "d" -> Set()),
    Ids = Set(3, 4),
    MostRounds = 2
  ).*

  pure val Asking: Asked = { beside: 1, round: 1, shard: 4 }
  pure val Fourth: Founding = { beside: 1, round: 1, shard: 4, fresh: Set("a", "b", "d") }

  run leftAloneTest =
    init
      .then(ask(1, 4))
      .then(post("a", Asking))
      .then(post("b", Asking))
      .then(post("d", Asking))
      .then(consent("a", Fourth))
      .then(consent("d", Fourth))
      .then(bear(Fourth))
      .then(follow("c", 1))
      .then(all { assert(runs == Set()), assert(safety), follow("a", 1) })
      .then(follow("d", 1))
      .then(start(1))
      .then(all { assert(placed == Set(4)), assert(safety), follow("a", 2) })
}
