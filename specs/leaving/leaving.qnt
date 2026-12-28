// -*- mode: Bluespec; -*-

/// How a space leaves the shard it shares for another while its owner
/// goes on writing to it (`oleaph_bft::Leaving`, `oleaph_bft::Awaited`).
/// `specs/tenants` checks who asks for that, and takes what is checked here
/// for one step.
///
/// The giver holds the space's keys in their order, and from when it is
/// asked to give it, a trail past them: each change since, in order. Anyone
/// brings both to the taker, from the first key to the last change, a chunk at
/// a time, each as a proof shows that the giver held it at some moment since
/// the space began to leave: so every chunk may be of another moment, and
/// a later one of an earlier. What is copied may have changed since. The trail
/// has that, and the taker does each change of it again, in order.
///
/// Once the taker has all but a few changes, which anyone proves to the giver,
/// the giver lets the space go: it takes no more writes, and says so at the
/// trail's end. The taker holds the space once it read that. If the trail
/// gets too long before, for nobody copies fast enough, the giver lets it go as
/// well.
///
/// The model is at the level of the two shards' states:
///
/// - Each shard applies commands in one order, so an action is atomic at one of
///   them. A height that writes many keys adds a change for each; here each
///   write is a height of its own.
/// - A key's value is the number of the write that left it. The writes are
///   those the giver takes, by `specs/tenants`.
/// - It is one move. That a proof is of this move and not of another between
///   the same shards, both check by the move's number, which is not told here.
module leaves {
  /// The highest key; they start at 1.
  const MaxKey: int
  /// How many changes the taker may lack when the giver lets go.
  const Near: int
  /// The most changes of a trail before the giver lets go by itself.
  const Most: int
  /// The most writes: a bound for the checker.
  const MostWrites: int

  pure val Keys: Set[int] = 1.to(MaxKey)

  /// A change: that `key` holds `value`, or nothing if that is 0. The end of a
  /// trail is of the key 0.
  type Change = { key: int, value: int }
  pure val End: Change = { key: 0, value: 0 }

  /// The giver: `here`, `leaving` or `given`, the keys' values, and the trail.
  type Giver = { stage: str, held: int -> int, trail: List[Change] }

  /// The taker: whether the space `isThere`, what it holds of it, the key
  /// it copied `upTo`, one past the last once it copied all, how much of the
  /// trail it `read`, and the giver's moment the first chunk was of, or -1.
  type Taker = { isThere: bool, held: int -> int, upTo: int, read: int, since: int }

  /// What the giver held at each moment, the last now: what anyone may prove.
  var past: List[Giver]
  var taker: Taker
  /// How much of the trail anyone may prove that the taker read.
  var shown: Set[int]
  /// How many writes were taken.
  var writes: int
  /// Ghost: what each key holds by the writes taken, whoever took them.
  var latest: int -> int
  /// Ghost: how many changes the taker lacked when the giver let go on its
  /// word, or 0.
  var lacked: int

  def giver: Giver = past[past.length() - 1]

  pure def without(m: int -> int, key: int): int -> int =
    m.keys().exclude(Set(key)).mapBy(k => m.get(k))

  /// `held` once `change` was made to it.
  pure def changed(held: int -> int, change: Change): int -> int =
    if (change.key == 0) held
    else if (change.value == 0) without(held, change.key)
    else held.put(change.key, change.value)

  /// The space starts out on the giver, which holds something under its
  /// first key.
  action init: bool = all {
    past' = [{ stage: "here", held: Map(1 -> 1), trail: [] }],
    taker' = { isThere: false, held: Map(), upTo: 1, read: 0, since: -1 },
    shown' = Set(),
    writes' = 1,
    latest' = Map(1 -> 1),
    lacked' = 0,
  }

  /// The owner writes `key`, or removes it, where the space is.
  action write(key: int, isRemoved: bool): bool =
    val change = { key: key, value: if (isRemoved) 0 else writes + 1 }
    all {
      writes < MostWrites,
      writes' = writes + 1,
      latest' = changed(latest, change),
      if (taker.isThere) all {
        taker' = { ...taker, held: changed(taker.held, change) },
        past' = past,
      } else all {
        giver.stage != "given",
        val trail = if (giver.stage == "leaving") giver.trail.append(change) else giver.trail
        val isLong = trail.length() > Most
        past' = past.append({
          stage: if (isLong) "given" else giver.stage,
          held: changed(giver.held, change),
          trail: if (isLong) trail.append(End) else trail,
        }),
        taker' = taker,
      },
      shown' = shown,
      lacked' = lacked,
    }

  /// The directory has the giver give the space.
  action leave: bool = all {
    giver.stage == "here",
    past' = past.append({ ...giver, stage: "leaving" }),
    taker' = taker, shown' = shown, writes' = writes, latest' = latest, lacked' = lacked,
  }

  /// Someone brings the taker what the giver held at `moment` from where it
  /// is: the keys below `upTo`, and once these are all, the changes before
  /// `read`. A chunk with nothing new is refused. The first one has the giver's
  /// record of the space, which says that it leaves; those after only tell
  /// their moment, which must not be before the first one's.
  action land(moment: int, upTo: int, read: int): bool =
    val from = past[moment]
    val copied = Keys.filter(k =>
      k >= taker.upTo and k < upTo and from.held.keys().contains(k)
    )
    val held = copied.fold(taker.held, (held, k) => held.put(k, from.held.get(k)))
    val changes = from.trail.slice(taker.read, read)
    val isWhole = upTo > MaxKey
    all {
      not(taker.isThere),
      if (taker.since < 0) from.stage != "here" else moment >= taker.since,
      upTo >= taker.upTo,
      if (isWhole) read >= taker.read and read <= from.trail.length() else read == taker.read,
      upTo > taker.upTo or read > taker.read,
      taker' = {
        isThere: read > 0 and from.trail[read - 1] == End,
        held: changes.foldl(held, (held, change) => changed(held, change)),
        upTo: upTo,
        read: read,
        since: if (taker.since < 0) moment else taker.since,
      },
      shown' = if (isWhole) shown.union(Set(read)) else shown,
      past' = past, writes' = writes, latest' = latest, lacked' = lacked,
    }

  /// Someone proves to the giver that the taker read that much of the trail,
  /// now or before, and it lets the space go.
  action letGo(read: int): bool = all {
    giver.stage == "leaving",
    shown.contains(read),
    giver.trail.length() - read <= Near,
    past' = past.append({ ...giver, stage: "given", trail: giver.trail.append(End) }),
    lacked' = giver.trail.length() - taker.read,
    taker' = taker, shown' = shown, writes' = writes, latest' = latest,
  }

  action step: bool = {
    nondet key = oneOf(Keys)
    nondet isRemoved = oneOf(Set(true, false))
    nondet moment = oneOf(past.indices())
    nondet upTo = oneOf(2.to(MaxKey + 1))
    nondet read = oneOf(0.to(Most + 2))
    any {
      write(key, isRemoved),
      leave,
      land(moment, upTo, read),
      letGo(read),
    }
  }

  //= docs/shared-shards.md#where-spaces-go
  //# The owner can go on writing.
  /// One shard at most takes writes.
  val oneTakes: bool = taker.isThere implies giver.stage == "given"

  //= docs/shared-shards.md#where-spaces-go
  //# The owner can go on writing.
  /// Each write that was taken is there, wherever the space is by then.
  val nothingLost: bool =
    if (taker.isThere) taker.held == latest else giver.held == latest

  /// The giver keeps what it let go as it was, and its trail ends once.
  val endsOnce: bool = and {
    giver.stage == "given" iff giver.trail.select(change => change == End).length() == 1,
    giver.stage == "given" implies giver.trail[giver.trail.length() - 1] == End,
  }

  /// The trail does not grow for ever.
  val bounded: bool = giver.trail.length() <= Most + 2

  //= docs/shared-shards.md#where-spaces-go
  //# Only while the last changes are brought, usually for less than a second,
  //# the space can be read but not written.
  /// When the giver lets go on the taker's word, few changes are left to
  /// bring.
  val soon: bool = lacked <= Near

  val safety: bool = and { oneTakes, nothingLost, endsOnce, bounded, soon }

  /// Not so in some runs: the simulations are to reach these.
  val neverArrives: bool = not(taker.isThere and taker.since > 0 and taker.read > 2)
  val neverLong: bool = not(giver.trail.length() == Most + 2)
}

/// Three keys, which are copied one or more at a time.
module k3 {
  import leaves(MaxKey = 3, Near = 1, Most = 3, MostWrites = 7).*

  /// What changes behind the copy, ahead of it, and after it.
  run movedTest =
    init
      .then(write(3, false))
      .then(leave)
      .then(land(2, 2, 0))
      .then(write(1, false))
      .then(write(3, true))
      .then(land(4, 4, 1))
      .then(land(4, 4, 2))
      .then(write(2, false))
      .then(letGo(2))
      .then(write(2, false).fail())

  run arrivesTest =
    init
      .then(leave)
      .then(land(1, 4, 0))
      .then(write(1, true))
      .then(letGo(0))
      .then(land(3, 4, 2))
      .then(all {
        assert(taker.isThere), assert(safety),
        write(1, false),
      })
      .then(all { assert(safety), leave.fail() })

  /// A chunk of before the space left has no trail.
  run earlyTest = init.then(write(2, false)).then(leave).then(land(1, 2, 0)).fail()

  /// Nor has a later one, though it does not tell so itself.
  run olderTest =
    init.then(write(3, false)).then(leave).then(land(2, 2, 0)).then(land(0, 4, 0)).fail()

  /// One of between may be brought: the trail has what changed since.
  run betweenTest =
    init
      .then(leave)
      .then(write(2, false))
      .then(write(3, false))
      .then(land(2, 2, 0))
      .then(land(3, 3, 0))
      .then(land(2, 4, 0))
      .then(letGo(0).fail())

  /// A change is not taken before the key it changes was copied.
  run orderTest = init.then(leave).then(write(2, false)).then(land(2, 2, 1)).fail()

  /// The giver goes by what is proved of the taker.
  run wordTest = init.then(leave).then(letGo(0)).fail()

  /// It is not let go while more is left than a chunk brings.
  run farTest =
    init
      .then(leave)
      .then(land(1, 4, 0))
      .then(write(1, false))
      .then(write(1, false))
      .then(letGo(0))
      .fail()

  run longTest =
    init
      .then(leave)
      .then(write(1, false))
      .then(write(1, false))
      .then(write(1, false))
      .then(write(1, false))
      .then(all { assert(giver.stage == "given"), assert(safety), land(5, 4, 5) })
      .then(all { assert(taker.isThere), assert(safety), write(1, true) })
}

/// Two keys, small enough to be checked deeper.
module k2 {
  import leaves(MaxKey = 2, Near = 1, Most = 2, MostWrites = 5).*
}
