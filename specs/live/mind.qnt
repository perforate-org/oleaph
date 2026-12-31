// -*- mode: Bluespec; -*-

/// Copies that clients keep of what they read, and hear once that it may be
/// another: `CLIENT TRACKING` of the Redis door.
///
/// - A node minds a key before it reads it for a client that will keep it. One
///   watch does for all of its clients.
/// - The leader tells of the first change since it began to watch, and forgets
///   the watch. The node then tells each client that read the key, and forgets
///   that they did.
/// - What it read may be older than the newest: a member of a committee proves
///   what it has. But it is never older than what the node saw before, which
///   the answer to a watch is a part of.
/// - Another leader watches nothing. Once the node learns of one, it tells the
///   clients as if the key had changed.
/// - A client hears only after the replies to what it asked before.
module mind {
  pure val Clients: Set[str] = Set("p", "q")
  pure val Writes: int = 3
  pure val Reigns: int = 1
  pure val Spots: int = 4
  pure val Nobody: int = 0
  pure val Nothing: int = -1

  /// What the node knows of the key while clients keep copies of it: under
  /// which leader it is watched, if it is.
  type Spot = { id: int, reign: int, readers: Set[str] }

  type Client = {
    // The spot that must be watched before what it asked for is read.
    waits: int,
    // The version it keeps a copy of.
    copy: int,
    // Whether it is to hear that the copy may be wrong.
    hears: bool,
  }

  /// How often the key was written.
  var value: int
  var reign: int
  /// The spots that the leader watches the key for.
  var watched: Set[int]
  /// Those it told of a change, and in which reign, of which the node did not
  /// hear so far.
  var words: Set[{ id: int, reign: int }]
  /// What the node asked to be watched, and what it was answered.
  var asks: Set[int]
  var answers: Set[{ id: int, at: int, reign: int }]

  var spot: Spot
  /// The last spot there was.
  var newest: int
  /// Those of which the node knows whether they are watched.
  var settled: Set[int]
  /// The version that the node reads at least.
  var floor: int
  var clients: str -> Client

  pure val NoSpot: Spot = { id: Nobody, reign: Nothing, readers: Set() }
  pure def later(a: int, b: int): int = if (a > b) a else b

  action init = all {
    value' = 0,
    reign' = 0,
    watched' = Set(),
    words' = Set(),
    asks' = Set(),
    answers' = Set(),
    spot' = NoSpot,
    newest' = Nobody,
    settled' = Set(),
    floor' = 0,
    clients' = Clients.mapBy(_ => { waits: Nobody, copy: Nothing, hears: false }),
  }

  action shardSame = all { value' = value, reign' = reign, watched' = watched }
  action nodeSame = all {
    spot' = spot, newest' = newest, settled' = settled, floor' = floor, clients' = clients,
  }

  // ------------------------------------------------------------------
  // The shard
  // ------------------------------------------------------------------

  action write: bool = all {
    value < Writes,
    value' = value + 1,
    words' = words.union(watched.map(id => { id: id, reign: reign })),
    watched' = Set(),
    reign' = reign, asks' = asks, answers' = answers,
    nodeSame,
  }

  action lead: bool = all {
    reign < Reigns,
    reign' = reign + 1,
    watched' = Set(),
    value' = value, words' = words, asks' = asks, answers' = answers,
    nodeSame,
  }

  /// What the leader before said may never come.
  action lose: bool = {
    nondet word = oneOf(words)
    all {
      words != Set(),
      word.reign < reign,
      words' = words.exclude(Set(word)),
      asks' = asks, answers' = answers,
      shardSame, nodeSame,
    }
  }

  action place(id: int): bool = all {
    asks.contains(id),
    asks' = asks.exclude(Set(id)),
    watched' = watched.union(Set(id)),
    answers' = answers.union(Set({ id: id, at: value, reign: reign })),
    value' = value, reign' = reign, words' = words,
    nodeSame,
  }

  // ------------------------------------------------------------------
  // The node
  // ------------------------------------------------------------------

  /// The clients once all that read the key are to hear of it.
  def told: str -> Client = Clients.mapBy(c => {
    val was = clients.get(c)
    { ...was, hears: was.hears or spot.readers.contains(c) }
  })

  /// A client asks for the key, and will keep it.
  action ask(c: str): bool = {
    val isNew = spot.id == Nobody
    val id = if (isNew) newest + 1 else spot.id
    all {
      clients.get(c).waits == Nobody,
      id <= Spots,
      spot' = { ...spot, id: id, readers: spot.readers.union(Set(c)) },
      newest' = later(newest, id),
      asks' = if (isNew) asks.union(Set(id)) else asks,
      clients' = clients.setBy(c, was => { ...was, waits: id }),
      answers' = answers, words' = words, settled' = settled, floor' = floor,
      shardSame,
    }
  }

  action hearAnswer: bool = {
    nondet answer = oneOf(answers)
    all {
      answers != Set(),
      answers' = answers.exclude(Set(answer)),
      settled' = settled.union(Set(answer.id)),
      floor' = later(floor, answer.at),
      spot' = if (spot.id == answer.id) { ...spot, reign: answer.reign } else spot,
      asks' = asks, words' = words, newest' = newest, clients' = clients,
      shardSame,
    }
  }

  /// Nobody answered, or nobody can watch it.
  action giveUp(id: int): bool = all {
    asks.contains(id),
    asks' = asks.exclude(Set(id)),
    settled' = settled.union(Set(id)),
    clients' = if (spot.id == id) told else clients,
    spot' = if (spot.id == id) NoSpot else spot,
    answers' = answers, words' = words, newest' = newest, floor' = floor,
    shardSame,
  }

  /// It reads version `read` of the key, and replies.
  action reply(c: str, read: int): bool = {
    val was = clients.get(c)
    all {
      was.waits != Nobody,
      settled.contains(was.waits),
      read >= floor and read <= value,
      floor' = later(floor, read),
      clients' = clients.set(c, { ...was, waits: Nobody, copy: read }),
      asks' = asks, answers' = answers, words' = words,
      spot' = spot, newest' = newest, settled' = settled,
      shardSame,
    }
  }

  action hearWord(id: int): bool = all {
    words.exists(word => word.id == id),
    words' = words.filter(word => word.id != id),
    clients' = if (spot.id == id) told else clients,
    spot' = if (spot.id == id) NoSpot else spot,
    asks' = asks, answers' = answers,
    newest' = newest, settled' = settled, floor' = floor,
    shardSame,
  }

  /// It learns that there is another leader.
  action notice: bool = all {
    settled.contains(spot.id),
    spot.reign < reign,
    clients' = told,
    spot' = NoSpot,
    asks' = asks, answers' = answers, words' = words,
    newest' = newest, settled' = settled, floor' = floor,
    shardSame,
  }

  /// The client hears that its copy may be wrong, and drops it.
  action drop(c: str): bool = {
    val was = clients.get(c)
    all {
      was.hears,
      was.waits == Nobody,
      clients' = clients.set(c, { ...was, hears: false, copy: Nothing }),
      asks' = asks, answers' = answers, words' = words,
      spot' = spot, newest' = newest, settled' = settled, floor' = floor,
      shardSame,
    }
  }

  action step = {
    nondet c = oneOf(Clients)
    nondet id = oneOf(1.to(Spots))
    nondet read = oneOf(0.to(Writes))
    any {
      write, lead, lose, place(id),
      ask(c), hearAnswer, giveUp(id), reply(c, read), hearWord(id), notice, drop(c),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  def isWrong(c: str): bool =
    clients.get(c).copy != Nothing and clients.get(c).copy != value

  /// Whether the node is still to learn that the key may have changed.
  def isComing: bool =
    words.exists(word => word.id == spot.id) or not(settled.contains(spot.id)) or spot.reign < reign

  //= docs/redis.md#copies-that-a-client-keeps
  //# Whenever a key that it
  //# read may hold another value, it is sent `invalidate` with the name of the key.
  /// Whoever keeps a wrong copy is to hear of it.
  val wrongIsTold: bool = Clients.forall(c =>
    isWrong(c) implies (clients.get(c).hears or (spot.readers.contains(c) and isComing)))

  val safety: bool = wrongIsTold

  // Witnesses: a simulation finds a state where each is false.

  /// No copy is ever wrong.
  val neverWrong = not(Clients.exists(isWrong))
  /// None is old as it is made.
  val neverOld = not(Clients.exists(c => isWrong(c) and clients.get(c).hears
    and clients.get(c).copy > 0))
  /// Two never keep it at once.
  val neverShared = not(Clients.forall(c => clients.get(c).copy == value and value > 0))

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  /// `p` keeps what nobody wrote yet.
  run kept = init.then(ask("p")).then(place(1)).then(hearAnswer).then(reply("p", 0))

  run itHearsOnceTest =
    kept.then(write).expect(isWrong("p") and safety)
      .then(hearWord(1)).then(drop("p"))
      .expect(clients.get("p").copy == Nothing and spot == NoSpot)
      .then(write).expect(words == Set() and safety)

  /// What changes before the reply is told of after it.
  run aChangeBeforeTheReplyTest =
    init.then(ask("p")).then(place(1)).then(write).then(hearAnswer).then(hearWord(1))
      .then(reply("p", 1)).expect(clients.get("p").hears and safety)

  /// It hears of nothing before the reply, which would undo it.
  run noWordBeforeTheReplyTest =
    init.then(ask("p")).then(giveUp(1)).then(drop("p")).fail()

  /// Nothing is read for it before the key is watched.
  run itIsWatchedFirstTest =
    init.then(ask("p")).then(reply("p", 0)).fail()

  /// Whoever comes while the first still waits waits too.
  run aSecondReaderTest =
    init.then(ask("p")).then(ask("q")).then(place(1)).then(hearAnswer)
      .then(reply("q", 0)).then(reply("p", 0)).then(write).then(hearWord(1))
      .expect(Clients.forall(c => clients.get(c).hears) and safety)

  /// A member that is behind proves nothing older than what was watched.
  run itReadsNothingOlderTest =
    init.then(write).then(ask("p")).then(place(1)).then(hearAnswer).then(reply("p", 0)).fail()

  run anotherLeaderTest =
    kept.then(lead).then(write).expect(isWrong("p") and words == Set() and safety)
      .then(notice).then(drop("p")).expect(clients.get("p").copy == Nothing)

  /// Where nobody watches, a copy is dropped at once.
  run nobodyWatchesTest =
    init.then(ask("p")).then(giveUp(1)).then(reply("p", 0)).then(write)
      .expect(clients.get("p").hears and safety)
}
