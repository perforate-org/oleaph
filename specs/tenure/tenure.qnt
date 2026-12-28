// -*- mode: Bluespec; -*-

/// How long a vote key of a BFT shard counts: how one committee hands over
/// to the next (`specs/dag` checks what happens within an epoch) so that
/// keys stolen after an epoch ended rewrite neither what it decided nor
/// who came after it.
///
/// A key signs for one epoch. Were it kept, whoever gathers a quorum of an
/// old committee's keys, years later, could lead anyone who starts from
/// the shard's charter to a committee of their own. So:
///
/// - Each member draws the key of the next epoch at random and posts it in
///   the shard's blocks, or in the registry if it does not sit in the
///   committee yet. The change names the key of each seat. A member that
///   posted none carries its key over, but at most `f` seats do. One that
///   lost its key posts its next in the registry too; those seats and the
///   ones that carry theirs over are at most `f` together in the code.
/// - A committee hands over to itself in this way now and then, as the
///   registry's requirements say, so that whoever is to gather more than
///   `f` keys of one epoch has only so long to. Time alone erases no key.
/// - The committee of a shard that a division makes has keys drawn for that
///   shard: its line starts afresh, as `init` does.
/// - A committee may consent to several changes and makes one of them. Its
///   consent is no evidence of which. A member that applied the change
///   signs nothing more in the epoch but its closing: that the epoch ended
///   with this change.
/// - The closings of a quorum are what shows a client, a member that lags,
///   a new node or the registry who decides next. On them, and nothing
///   less, a member enters the epoch, and erases its key of the last in
///   the same write.
/// - A client that has followed the closings as far as it was shown may
///   have been shown too few. It asks a quorum of the last committee it
///   knows for a state signed just now, and again whenever its last such
///   check is older than `Window`. In between, `f + 1` members vouch for
///   a state, as one of them is honest.
/// - A member that lags is in the client's place: a thief with more than
///   `F` keys of its epoch makes up blocks that have it decide what nobody
///   else did (`specs/dag` has at most `F` that lie). So it takes blocks in
///   only while a quorum of the committee said within the last `Window` that
///   it has not gone on. One that closed the epoch and waits for others to
///   says so too: it holds its key still, and they may need its blocks.
/// - A shard's ledger has no clock to ask by, and may know a committee long
///   succeeded. It takes the word of a quorum, which counts for good.
///
/// The model is at the level of whole epochs:
///
/// - The shard went through one line of committees, `line`. A domain is a
///   hash of the changes that led to it, so a signature for an epoch counts
///   for that epoch of that line only.
/// - The members `Corrupt` lie from the start, and the thief has all their
///   keys. The thief may also read the disk of any other node at any time
///   (`steal`), and signs with what it found from then on.
/// - What is assumed of the thief: of a committee it holds at most `f`
///   keys until `f + 1` others left theirs behind, and for a `Window`
///   longer. After that it may hold any key that is still on a disk.
/// - Time is counted in ticks, longer than clocks differ and than a
///   signature counts as made just now.
module tenures {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The nodes: `1..Nodes`. The first `3 * F + 1` sit in the first
  /// committee.
  const Nodes: int
  const F: int
  const Corrupt: Set[int]
  /// How many ticks a client's quorum check is good for.
  const Window: int
  /// The most epochs, ticks and keys of a node: bounds for the checker.
  const MaxEpoch: int
  const MaxClock: int
  const MaxKey: int

  pure val Everyone: Set[int] = 1.to(Nodes)
  pure val Honest: Set[int] = Everyone.exclude(Corrupt)
  pure val Seats: int = 3 * F + 1
  pure val Quorum: int = Seats - F

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// A committee: each member's key, the how-manieth it drew.
  type Committee = int -> int

  /// The word of `node`, signed with its key of `epoch`, about the
  /// change of that epoch to the committee `heirs`.
  type Word = { epoch: int, node: int, heirs: Committee }

  /// A client: the last epoch it was led to, and when a quorum of its
  /// committee last signed a state for it, or -1.
  type Client = { epoch: int, checked: int }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The committee of each epoch the shard went through, from 0.
  var line: List[Committee]
  /// The consents to changes, and the closings.
  var consents: Set[Word]
  var closings: Set[Word]
  /// When each honest member closed the epoch it sits in last.
  var stopped: int -> int
  /// The epoch each node is in, and the keys on its disk.
  var at: int -> int
  var held: int -> Set[int]
  /// The last key each node posted: its next, until a change names it.
  var posted: int -> int
  /// The keys the thief has: of which node, and which.
  var stolen: Set[(int, int)]
  /// When `F + 1` honest members had left their keys of an epoch behind.
  var over: int -> int
  var clock: int
  var client: Client
  /// When a quorum of its epoch's committee last told each member that it
  /// had not gone on, or -1.
  var asked: int -> int

  def tip: int = line.length() - 1
  def epochs: Set[int] = 0.to(MaxEpoch).filter(e => e <= tip)

  // ------------------------------------------------------------------
  // Who can sign what
  // ------------------------------------------------------------------

  /// The members of the committee of `epoch` whose keys the thief has.
  def lost(epoch: int): Set[int] =
    line[epoch].keys().filter(m => stolen.contains((m, line[epoch].get(m))))

  /// Those of them that would sign a block of `epoch` still: honest, in
  /// that epoch, and not told that it ended.
  def running(epoch: int): Set[int] =
    line[epoch].keys().intersect(Honest).filter(m => and {
      at.get(m) == epoch,
      not(closings.exists(w => w.epoch == epoch and w.node == m)),
    })

  /// Whose word can be had that `epoch` ended with the change to `heirs`.
  def vouching(epoch: int, heirs: Committee): Set[int] =
    val said = closings.filter(w => w.epoch == epoch and w.heirs == heirs)
    lost(epoch).union(said.map(w => w.node))

  /// Whether anyone can be shown that `epoch` ended with that change.
  def shown(epoch: int, heirs: Committee): bool =
    vouching(epoch, heirs).size() >= Quorum

  /// Whose signature, made just now, can be had on a state of `epoch`.
  def fresh(epoch: int): Set[int] =
    val lately = closings.filter(w => w.epoch == epoch and stopped.get(w.node) == clock)
    lost(epoch).union(running(epoch)).union(lately.map(w => w.node))

  /// Whose word can be had that they have not gone on from `epoch`.
  def staying(epoch: int): Set[int] =
    lost(epoch).union(line[epoch].keys().intersect(Honest).filter(m => at.get(m) == epoch))

  /// The honest members of `epoch` that `there` has in a later epoch where
  /// their key is another, or none, and whose key was not stolen before.
  def gone(epoch: int, there: int -> int): Set[int] =
    line[epoch].keys().intersect(Honest).exclude(lost(epoch)).filter(m =>
      val now = line[there.get(m)]
      there.get(m) > epoch and not(now.keys().contains(m) and now.get(m) == line[epoch].get(m))
    )

  // ------------------------------------------------------------------
  // The members
  // ------------------------------------------------------------------

  /// `n` draws its next key, keeps it, and posts it. The first it posts
  /// counts, until a change names it.
  action post(n: int): bool =
    val drawn = posted.get(n) + 1
    all {
      drawn <= MaxKey,
      line[tip].keys().contains(n) implies line[tip].get(n) == posted.get(n),
      posted' = posted.put(n, drawn),
      held' = held.put(n, held.get(n).union(Set(drawn))),
      stolen' = if (Corrupt.contains(n)) stolen.union(Set((n, drawn))) else stolen,
      line' = line, consents' = consents, closings' = closings, stopped' = stopped,
      at' = at, over' = over, clock' = clock, client' = client, asked' = asked,
    }

  /// The change that seats `members` next, each with the last key it
  /// posted: the one it has, if it posted none since.
  def change(members: Set[int]): Committee = members.mapBy(m => posted.get(m))

  /// How many seats of the last committee keep their key in `heirs`.
  def carried(heirs: Committee): int =
    heirs.keys().filter(m => line[tip].keys().contains(m) and line[tip].get(m) == heirs.get(m)).size()

  /// The members `who` consent to seat `members` next.
  action consent(who: Set[int], members: Set[int]): bool =
    val heirs = change(members)
    all {
      tip < MaxEpoch,
      who.subseteq(running(tip)),
      members.size() == Seats,
      carried(heirs) <= F,
      not(who.subseteq(consents.filter(w => w.epoch == tip and w.heirs == heirs).map(w => w.node))),
      consents' = consents.union(who.map(m => { epoch: tip, node: m, heirs: heirs })),
      line' = line, closings' = closings, stopped' = stopped, at' = at, held' = held,
      posted' = posted, stolen' = stolen, over' = over, clock' = clock, client' = client, asked' = asked,
    }

  /// The committee makes the change to `heirs`, which a quorum consented
  /// to: a block that holds it commits, and the epoch ends there. That
  /// at most `F` of the next keys are stolen is assumed of who consents.
  action make(heirs: Committee): bool =
    val signed = consents.filter(w => w.epoch == tip and w.heirs == heirs).map(w => w.node)
    all {
      signed.union(lost(tip)).size() >= Quorum,
      running(tip).union(lost(tip)).size() >= Quorum,
      heirs.keys().filter(m => stolen.contains((m, heirs.get(m)))).size() <= F,
      line' = line.append(heirs),
      consents' = consents, closings' = closings, stopped' = stopped, at' = at, held' = held,
      posted' = posted, stolen' = stolen, over' = over, clock' = clock, client' = client, asked' = asked,
    }

  /// `n` applied the block that ended its epoch: it signs its closing.
  action close(n: int): bool =
    val epoch = at.get(n)
    all {
      epoch < tip,
      running(epoch).contains(n),
      closings' = closings.union(Set({ epoch: epoch, node: n, heirs: line[epoch + 1] })),
      stopped' = stopped.put(n, clock),
      line' = line, consents' = consents, at' = at, held' = held, posted' = posted,
      stolen' = stolen, over' = over, clock' = clock, client' = client, asked' = asked,
    }

  /// `n` is shown how its epoch ended: it enters the next, and erases its
  /// key of the last in the same write, unless it carries it over.
  action enter(n: int): bool =
    val epoch = at.get(n)
    val there = at.put(n, epoch + 1)
    all {
      epoch < tip,
      shown(epoch, line[epoch + 1]),
      at' = there,
      held' = held.put(n, held.get(n).filter(k => or {
        not(line[epoch].keys().contains(n)),
        k != line[epoch].get(n),
        line[epoch + 1].keys().contains(n) and k == line[epoch + 1].get(n),
      })),
      over' = epochs.filter(e =>
        over.keys().contains(e) or gone(e, there).size() > F
      ).mapBy(e => if (over.keys().contains(e)) over.get(e) else clock),
      line' = line, consents' = consents, closings' = closings, stopped' = stopped,
      posted' = posted, stolen' = stolen, clock' = clock, client' = client,
      asked' = asked.put(n, -1),
    }

  /// `n` asks its committee whether it has gone on, and a quorum says that
  /// it has not.
  action ask(n: int): bool = all {
    asked.get(n) < clock,
    staying(at.get(n)).size() >= Quorum,
    asked' = asked.put(n, clock),
    line' = line, consents' = consents, closings' = closings, stopped' = stopped, at' = at,
    held' = held, posted' = posted, stolen' = stolen, over' = over, clock' = clock, client' = client,
  }

  /// Whether `n` takes in blocks of its epoch.
  def listening(n: int): bool = asked.get(n) >= 0 and clock <= asked.get(n) + Window

  // ------------------------------------------------------------------
  // The thief
  // ------------------------------------------------------------------

  /// It reads the disk of `n`, as far as the assumption allows.
  action steal(n: int): bool =
    val loot = stolen.union(held.get(n).map(k => (n, k)))
    all {
      epochs.forall(e => or {
        line[e].keys().filter(m => loot.contains((m, line[e].get(m)))).size() <= F,
        over.keys().contains(e) and clock > over.get(e) + Window,
      }),
      loot != stolen,
      stolen' = loot,
      line' = line, consents' = consents, closings' = closings, stopped' = stopped, at' = at,
      held' = held, posted' = posted, over' = over, clock' = clock, client' = client, asked' = asked,
    }

  // ------------------------------------------------------------------
  // The client
  // ------------------------------------------------------------------

  action told(c: Client): bool = all {
    client' = c, asked' = asked,
    line' = line, consents' = consents, closings' = closings, stopped' = stopped, at' = at,
    held' = held, posted' = posted, stolen' = stolen, over' = over, clock' = clock,
  }

  /// It is shown how the epoch it knows ended.
  action follow: bool = all {
    client.epoch < tip,
    shown(client.epoch, line[client.epoch + 1]),
    told({ epoch: client.epoch + 1, checked: -1 }),
  }

  /// A quorum of the last committee it knows signs a state just now.
  action check: bool = all {
    client.checked < clock,
    fresh(client.epoch).size() >= Quorum,
    told({ ...client, checked: clock }),
  }

  /// Whether it takes the word of `F + 1` members for a state.
  def trusting: bool = client.checked >= 0 and clock <= client.checked + Window

  action tick: bool = all {
    clock < MaxClock,
    clock' = clock + 1,
    line' = line, consents' = consents, closings' = closings, stopped' = stopped, at' = at,
    held' = held, posted' = posted, stolen' = stolen, over' = over, client' = client, asked' = asked,
  }

  // ------------------------------------------------------------------
  // Runs
  // ------------------------------------------------------------------

  action init: bool = all {
    line' = [1.to(Seats).mapBy(_ => 0)],
    consents' = Set(),
    closings' = Set(),
    stopped' = Everyone.mapBy(_ => -1),
    at' = Everyone.mapBy(_ => 0),
    held' = Everyone.mapBy(_ => Set(0)),
    posted' = Everyone.mapBy(_ => 0),
    stolen' = Corrupt.map(n => (n, 0)),
    over' = Map(),
    clock' = 0,
    client' = { epoch: 0, checked: -1 },
    asked' = Everyone.mapBy(_ => -1),
  }

  action step: bool = any {
    { nondet n = Everyone.oneOf() post(n) },
    {
      nondet who = Honest.powerset().oneOf()
      nondet members = Everyone.powerset().filter(s => s.size() == Seats).oneOf()
      consent(who, members)
    },
    {
      nondet word = consents.oneOf()
      make(word.heirs)
    },
    { nondet n = Honest.oneOf() close(n) },
    { nondet n = Honest.oneOf() enter(n) },
    { nondet n = Honest.oneOf() ask(n) },
    { nondet n = Honest.oneOf() steal(n) },
    follow,
    check,
    tick,
  }

  // ------------------------------------------------------------------
  // Safety
  // ------------------------------------------------------------------

  //= docs/bft.md#start-a-committee
  //# A node makes a new vote key for each epoch of each shard and deletes the
  //# last one, so that whoever breaks into it later cannot sign a false history
  //# in the name of an earlier committee.
  //= docs/bft.md#read-and-write
  //# It starts from the first committee in the charter, and follows the changes
  //# that each committee signed over to the next.
  //= docs/architecture.md#consensus
  //# Vote keys change every epoch and the old ones are deleted.
  /// Nobody is ever shown that an epoch ended with a change its committee
  /// did not make: neither one it consented to, nor (`Map()`) any other.
  val oneLine: bool = epochs.forall(e =>
    consents.filter(w => w.epoch == e).map(w => w.heirs).union(Set(Map())).forall(heirs =>
      (e < tip and heirs == line[e + 1]) or not(shown(e, heirs))
    )
  )

  /// Once a member entered the next epoch, the last decides nothing more
  /// and its quorum signs no state, whoever is tricked into helping.
  val quiet: bool = Honest.forall(n => epochs.forall(e =>
    e < at.get(n) implies lost(e).union(running(e)).size() < Quorum
  ))

  /// The way to the epoch any member is in can be shown to anyone else.
  val provable: bool = Honest.forall(n => epochs.forall(e =>
    e < at.get(n) implies shown(e, line[e + 1])
  ))

  /// Once every honest member of a committee entered the next epoch,
  /// enough of its keys are gone.
  val closes: bool = epochs.forall(e =>
    line[e].keys().intersect(Honest).forall(m => at.get(m) > e) implies over.keys().contains(e)
  )

  /// Among the `F + 1` members whose word for a state the client takes,
  /// one is honest.
  val vouched: bool = trusting implies lost(client.epoch).size() <= F

  //= docs/bft.md#start-a-committee
  //# A node makes a new vote key for each epoch of each shard and deletes the
  //# last one, so that whoever breaks into it later cannot sign a false history
  //# in the name of an earlier committee.
  /// A quorum of an epoch, however long ago it ended, has an honest member
  /// whose key the thief does not have: whoever cannot tell whether a
  /// committee sits still, as another shard's ledger or a member that lags,
  /// takes its word for a state from a quorum (`Weight::Quorum`).
  val lasting: bool = epochs.forall(e => lost(e).size() < Quorum)

  /// While a member takes in blocks, at most `F` keys of its epoch sign
  /// what their members did not: what `specs/dag` and `lean` rest on.
  val guarded: bool = Honest.forall(n => listening(n) implies lost(at.get(n)).size() <= F)

  val safety: bool = and { oneLine, quiet, provable, closes, vouched, lasting, guarded }

  // Witnesses: states the simulations should reach.
  val neverRenewed: bool = tip < 2
  val neverPlundered: bool = epochs.forall(e => lost(e).size() <= F)
}

/// Four seats, a fifth node, and a member that lies.
module n4c1 {
  import tenures(
    Nodes = 5, F = 1, Corrupt = Set(4), Window = 1, MaxEpoch = 3, MaxClock = 12, MaxKey = 3
  ).*

  pure val same = Set(1, 2, 3, 4)
  pure val moved = Set(1, 2, 3, 5)

  run posting = init.then(post(1)).then(post(2)).then(post(3)).then(post(4)).then(post(5))

  /// The committee hands over to itself with new keys.
  run made = posting.then(consent(Set(1, 2, 3), same)).then(make(change(same)))

  run closed = made.then(close(1)).then(close(2)).then(close(3))

  /// Everyone goes on, and the disks hold only the new keys.
  run renewedTest =
    closed
      .then(enter(1)).then(enter(2)).then(enter(3))
      .expect(Set(1, 2, 3).forall(n => held.get(n) == Set(1)) and over.get(0) == 0)
      .then(tick).then(tick)
      .expect(lost(0) == Set(4) and safety)

  /// One that lags has its key stolen long after: with the liar's that is
  /// `F + 1` keys of the first epoch, which show no other change, and no
  /// client trusts them.
  run laggardTest =
    closed
      .then(check)
      .expect(trusting)
      .then(enter(1)).then(enter(2))
      .then(steal(3)).fail()

  run plunderedTest =
    closed
      .then(check)
      .then(enter(1)).then(enter(2))
      .then(tick)
      .expect(trusting and safety)
      .then(tick)
      .then(all { not(trusting), follow })
      .expect(client.epoch == 1 and safety)

  /// No client is led on by what the committee only consented to.
  run consentedOnlyTest =
    posting
      .then(consent(Set(1, 2, 3), moved))
      .then(consent(Set(1, 2, 3), same))
      .then(make(change(same)))
      .expect(not(shown(0, change(moved))) and not(shown(0, change(same))) and safety)
      .then(follow)
      .fail()

  /// Nobody goes on before a quorum closed the epoch: the liar's word and
  /// one more are not enough.
  run tooFewClosedTest = made.then(close(1)).then(enter(1)).fail()

  /// With the liar's word, two are.
  run enoughClosedTest =
    made.then(close(1)).then(close(2)).then(enter(1)).expect(at.get(1) == 1 and safety)

  /// A member that closed the epoch helps it no more, so a client that
  /// asks later finds no quorum in it.
  run noCheckOfTheEndedTest =
    closed.then(enter(1)).then(tick).then(check).fail()

  /// More than `F` seats never carry their keys over.
  run carriedTest =
    init.then(post(1)).then(post(2)).then(consent(Set(1, 2, 3), same)).fail()
  run oneCarriedTest =
    init.then(post(1)).then(post(2)).then(post(4))
      .then(consent(Set(1, 2, 3), same)).then(make(change(same)))
      .then(close(1)).then(close(2)).then(close(3))
      .then(enter(1)).then(enter(2)).then(enter(3))
      .expect(held.get(3) == Set(0) and over.get(0) == 0 and safety)

  /// A client that asked once has to ask again.
  run uncheckedTest =
    init.then(check).then(tick).expect(trusting).then(tick).expect(not(trusting))
}

/// The same, where every member is honest and the thief picks its own.
module n4c0 {
  import tenures(
    Nodes = 5, F = 1, Corrupt = Set(), Window = 1, MaxEpoch = 3, MaxClock = 12, MaxKey = 3
  ).*

  pure val same = Set(1, 2, 3, 4)
  pure val moved = Set(1, 2, 3, 5)

  run posting = init.then(post(1)).then(post(2)).then(post(3)).then(post(4)).then(post(5))

  run closed =
    posting
      .then(consent(Set(1, 2, 3), moved)).then(make(change(moved)))
      .then(close(1)).then(close(2)).then(close(3))

  /// Node 5 takes the seat of node 4, which keeps its key as nobody told
  /// it. Later the thief finds that one and another laggard's: two keys
  /// of the first epoch, and not a third.
  run plunderedTest =
    closed
      .then(check)
      .then(enter(1)).then(enter(2)).then(enter(5))
      .then(tick)
      .then(tick)
      .then(steal(4))
      .then(steal(3))
      .expect(lost(0) == Set(3, 4) and lost(1) == Set(3) and safety)

  /// The two sign nothing the client takes, and it goes on.
  run plunderedCheckTest = plunderedTest.then(check).fail()
  run plunderedFollowTest =
    plunderedTest.then(follow).then(check).expect(client.epoch == 1 and trusting and safety)

  /// Nor do they have a member that lags take in blocks: neither one that
  /// asks now, nor one that did before the others went on.
  run laggardAsksTest = plunderedTest.expect(not(listening(3))).then(ask(3)).fail()
  run laggardAskedTest =
    closed
      .then(ask(3))
      .then(enter(1)).then(enter(2)).then(enter(5))
      .then(tick)
      .expect(listening(3) and safety)
      .then(tick)
      .then(steal(4)).then(steal(3))
      .expect(not(listening(3)) and safety)

  /// One that closed the epoch says that it has not gone on, so the others
  /// take in the blocks they need to close it too.
  run closedStaysTest =
    posting
      .then(consent(Set(1, 2, 3), moved)).then(make(change(moved)))
      .then(close(1)).then(close(2))
      .then(ask(3))
      .expect(listening(3) and safety)

  /// Not before the window passed.
  run plunderedTooSoonTest =
    closed
      .then(enter(1)).then(enter(2))
      .then(tick)
      .then(steal(4))
      .then(steal(3))
      .fail()

  /// A key stolen while it counted is healed by the next change.
  run healedTest =
    init
      .then(steal(1))
      .then(post(1)).then(post(2)).then(post(3)).then(post(4))
      .then(consent(Set(1, 2, 3), same)).then(make(change(same)))
      .expect(lost(0) == Set(1) and lost(1) == Set() and safety)
}
