// -*- mode: Bluespec; -*-

/// What the transactions on a Byzantine fault tolerant space tell those who
/// listen (`NOTIFY` of PostgreSQL): from the shard that decides a transaction
/// (`Basis::tell` of `crates/access/client/src/direct/basis.rs` and
/// `Across::tell_in` of `crates/access/client/src/across.rs`), over what each of
/// its members posts as it applies that (`crates/replication/bft/src/replica/rules/apps/posts.rs`),
/// to the nodes, which believe enough members (`Vouching` of
/// `crates/net/src/bft/vouching.rs`).
///
/// - A shard is one state: its members agree on the order of what they decide,
///   which the specs of the consensus show.
/// - How a transaction across shards commits is `txn`'s business. Here it is
///   prepared on all its shards, and then decided on its primary.
/// - Each honest member tells every node all that its shard tells, in order, each
///   thing once. Any copy may be lost. The members that lie tell anything.
module notices {
  /// The transactions, each of which tells something.
  const Txns: Set[str]
  /// The shards that each changes something on.
  const Changes: str -> Set[str]
  const Shards: Set[str]
  /// The shard that the space's catalog is on.
  const Home: str
  const Honest: Set[int]
  const Liars: Set[int]
  /// The nodes that hear the members of every shard.
  const Nodes: Set[str]
  /// How many members may lie.
  const Faults: int
  /// How often a member may lie.
  const Lies: int

  type Phase = Open | Prepared | Committed | Aborted

  /// That the `place`-th thing `shard` told is what `txn` says.
  type Copy = { shard: str, place: int, txn: str }

  /// What a node heard of one shard.
  type Telling = {
    // The last place handed out to those who listen.
    handed: int,
    // The last place that each member told.
    last: int -> int,
    // What each told that is not handed out yet.
    waiting: Set[(int, Copy)],
  }

  pure val Members: Set[int] = Honest.union(Liars)
  pure val Silent: Telling = { handed: 0, last: Members.mapBy(_ => 0), waiting: Set() }

  var phase: str -> Phase
  /// What each shard told, in order.
  var told: str -> List[str]
  /// The transactions in the order in which they committed.
  var commits: List[str]
  /// How far each member told each node of each shard.
  var sent: (int, str, str) -> int
  var telling: (str, str) -> Telling
  /// What those who listen at each node heard, in order.
  var heard: str -> List[str]
  var lies: int

  /// The shard that decides `t`: the one that all who tell something agree on,
  /// so that there is one order of what is told.
  pure def primary(t: str): str = Home

  /// The shards that have a part of `t`.
  pure def parts(t: str): Set[str] = Changes.get(t).union(Set(primary(t)))

  action init = all {
    phase' = Txns.mapBy(_ => Open),
    told' = Shards.mapBy(_ => []),
    commits' = [],
    sent' = tuples(Honest, Nodes, Shards).mapBy(_ => 0),
    telling' = tuples(Nodes, Shards).mapBy(_ => Silent),
    heard' = Nodes.mapBy(_ => []),
    lies' = 0,
  }

  /// Nothing is told.
  action quiet: bool = all {
    told' = told,
    commits' = commits,
  }

  action nobodyHears: bool = all {
    sent' = sent,
    telling' = telling,
    heard' = heard,
    lies' = lies,
  }

  /// `t` is prepared on all its shards.
  action prepare(t: str): bool = all {
    phase.get(t) == Open,
    phase' = phase.set(t, Prepared),
    quiet,
    nobodyHears,
  }

  /// The primary of `t` decides that it commits, and tells what it says with
  /// that.
  action commit(t: str): bool = all {
    phase.get(t) == Prepared,
    phase' = phase.set(t, Committed),
    told' = told.setBy(primary(t), those => those.append(t)),
    commits' = commits.append(t),
    nobodyHears,
  }

  action abort(t: str): bool = all {
    phase.get(t).in(Set(Open, Prepared)),
    phase' = phase.set(t, Aborted),
    quiet,
    nobodyHears,
  }

  /// What `node` knows, and has its listeners hear, once `member` told it `copy`
  /// (`Vouching::heard`).
  action hear(node: str, member: int, copy: Copy): bool = {
    val known = telling.get((node, copy.shard))
    val isNews = copy.place > known.handed and copy.place > known.last.get(member)
    val waiting = known.waiting.union(Set((member, copy)))
    val alike = waiting.filter(((_, other)) => other == copy).map(((teller, _)) => teller)
    if (not(isNews)) all {
      telling' = telling,
      heard' = heard,
    } else if (alike.size() > Faults) all {
      telling' = telling.set((node, copy.shard), {
        handed: copy.place,
        last: known.last.set(member, copy.place),
        waiting: waiting.filter(((_, other)) => other.place > copy.place),
      }),
      heard' = heard.setBy(node, those => those.append(copy.txn)),
    } else all {
      telling' = telling.set((node, copy.shard), {
        handed: known.handed,
        last: known.last.set(member, copy.place),
        waiting: waiting,
      }),
      heard' = heard,
    }
  }

  /// An honest `member` of `shard` tells `node` the next thing, and that comes
  /// there.
  action tell(member: int, node: str, shard: str): bool = {
    val place = sent.get((member, node, shard))
    all {
      place < told.get(shard).length(),
      sent' = sent.set((member, node, shard), place + 1),
      hear(node, member, { shard: shard, place: place + 1, txn: told.get(shard)[place] }),
      phase' = phase,
      lies' = lies,
      quiet,
    }
  }

  /// The same, but it is lost on the way.
  action lose(member: int, node: str, shard: str): bool = {
    val place = sent.get((member, node, shard))
    all {
      place < told.get(shard).length(),
      sent' = sent.set((member, node, shard), place + 1),
      phase' = phase,
      telling' = telling,
      heard' = heard,
      lies' = lies,
      quiet,
    }
  }

  /// A `liar` tells `node` that `copy` was told.
  action lie(liar: int, node: str, copy: Copy): bool = all {
    lies < Lies,
    lies' = lies + 1,
    hear(node, liar, copy),
    sent' = sent,
    phase' = phase,
    quiet,
  }

  action step = any {
    nondet t = Txns.oneOf()
    any {
      prepare(t),
      commit(t),
      abort(t),
    },
    nondet member = Honest.oneOf()
    nondet node = Nodes.oneOf()
    nondet shard = Shards.oneOf()
    any {
      tell(member, node, shard),
      lose(member, node, shard),
    },
    nondet liar = Liars.oneOf()
    nondet node = Nodes.oneOf()
    nondet shard = Shards.oneOf()
    nondet place = 1.to(Txns.size()).oneOf()
    nondet txn = Txns.oneOf()
    lie(liar, node, { shard: shard, place: place, txn: txn }),
  }

  /// Nobody hears what no transaction that committed said.
  val onlyCommitted: bool =
    Nodes.forall(node => heard.get(node).indices().forall(i =>
      phase.get(heard.get(node)[i]) == Committed))

  /// Nobody hears anything twice.
  val atMostOnce: bool =
    Nodes.forall(node => heard.get(node).indices().forall(i =>
      heard.get(node).indices().forall(j => i == j or heard.get(node)[i] != heard.get(node)[j])))

  def committedBefore(t: str, u: str): bool =
    commits.indices().exists(i => commits.indices().exists(j =>
      i < j and commits[i] == t and commits[j] == u))

  /// Everybody hears things in the order in which their transactions committed,
  /// so that no two hear them in different orders.
  val inOrder: bool =
    Nodes.forall(node => heard.get(node).indices().forall(i =>
      heard.get(node).indices().forall(j =>
        i < j implies committedBefore(heard.get(node)[i], heard.get(node)[j]))))

  val safety: bool = and {
    onlyCommitted,
    atMostOnce,
    inOrder,
  }

  /// Witnesses: each says that something worth checking never happens.
  val nobodyHearsTwo: bool = Nodes.forall(node => heard.get(node).length() < 2)
  val nobodyMisses: bool = Nodes.forall(node =>
    heard.get(node).length() == 0 or heard.get(node)[0] == commits[0])
}

/// Two shards, of four members of which one lies, and two nodes that hear them.
/// `t1` changes something on the other shard alone, `t2` at home, `t3` on both.
module two {
  import notices(
    Txns = Set("t1", "t2", "t3"),
    Changes = Map("t1" -> Set("B"), "t2" -> Set("A"), "t3" -> Set("A", "B")),
    Shards = Set("A", "B"),
    Home = "A",
    Honest = Set(1, 2, 3),
    Liars = Set(4),
    Nodes = Set("M", "N"),
    Faults = 1,
    Lies = 2
  ).*

  /// `t` commits.
  action done(t: str): bool = prepare(t).then(commit(t))

  /// The member tells the node the next thing of the shard of `t`.
  action tells(member: int, node: str, t: str): bool = tell(member, node, primary(t))

  /// Once two members told it alike, in the order of the commits, and once.
  run heardByAllTest =
    init
      .then(done("t1"))
      .then(done("t2"))
      .then(tells(1, "N", "t1"))
      .expect(heard.get("N") == [])
      .then(tells(2, "N", "t1"))
      .expect(heard.get("N") == ["t1"])
      .then(tells(3, "N", "t1"))
      .then(tells(1, "N", "t2"))
      .then(tells(3, "N", "t2"))
      .expect(heard.get("N") == ["t1", "t2"])
      .then(tells(2, "N", "t2"))
      .expect(heard.get("N") == ["t1", "t2"] and safety)

  /// Two nodes that hear the members in different orders hear the same order.
  run sameOrderTest =
    init
      .then(done("t1"))
      .then(done("t2"))
      .then(tells(1, "N", "t1"))
      .then(tells(2, "N", "t1"))
      .then(tells(1, "N", "t2"))
      .then(tells(2, "N", "t2"))
      .then(tells(3, "M", "t2"))
      .then(tells(1, "M", "t2"))
      .then(tells(3, "M", "t1"))
      .then(tells(1, "M", "t1"))
      .expect(safety and heard.get("M") == heard.get("N"))

  /// A transaction that goes back says nothing, though it was prepared.
  run abortedTest =
    init
      .then(prepare("t3"))
      .then(abort("t3"))
      .expect(Shards.forall(shard => told.get(shard) == []) and safety)

  /// One that lies is not believed, however often it says so.
  run aloneTest =
    init
      .then(lie(4, "N", { shard: "A", place: 1, txn: "t2" }))
      .then(lie(4, "N", { shard: "A", place: 1, txn: "t2" }))
      .expect(heard.get("N") == [])

  /// What is vouched for only after something later is lost: two that missed the
  /// first tell the second, and then the others tell the first.
  run lateTest =
    init
      .then(done("t1"))
      .then(done("t2"))
      .then(lose(1, "N", "A"))
      .then(tells(1, "N", "t2"))
      .then(tells(2, "N", "t1"))
      .then(tells(2, "N", "t2"))
      .expect(heard.get("N") == ["t2"])
      .then(tells(3, "N", "t1"))
      .then(lie(4, "N", { shard: "A", place: 1, txn: "t1" }))
      .expect(heard.get("N") == ["t2"] and safety)

  /// One that lies can have something lost, but nothing made up or moved.
  run hurriedTest =
    init
      .then(done("t1"))
      .then(done("t2"))
      .then(lie(4, "N", { shard: "A", place: 2, txn: "t2" }))
      .then(tells(1, "N", "t1"))
      .then(tells(1, "N", "t2"))
      .expect(heard.get("N") == ["t2"])
      .then(tells(2, "N", "t1"))
      .expect(heard.get("N") == ["t2"] and safety)
}
