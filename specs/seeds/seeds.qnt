// -*- mode: Bluespec; -*-

/// The first state of a shard that a split makes, on each node of the shard,
/// while the file that is to hold it, its seed, is being written.
///
/// A split applies from the log of the shard that it cuts, on each node. The
/// right half gets a replica there, whose own log starts after the first
/// state. Writing that state takes as long as it is large, so the replica
/// opens on it in memory and answers at once. Should its node crash before
/// the seed is there, its log is left without the state it starts after. The
/// split then applies again. `oleaph-raft` does this
/// (`replica/cft/store.rs`, `replica/cft/machine/nursery.rs`, `layout.rs`).
///
/// - The replica opens only once the disk of its node holds the split, in the
///   log that it applied from. It notes the split on disk as it opens.
/// - A node that finds such a note, and no state, as it starts applies that
///   log again through the split, before it hears from anybody. The split
///   had committed, which nobody need tell it again.
/// - The split leaves that log only once the seed is written, whether for an
///   image of the node's own or for one a leader sends. A leader sends one to
///   a node whose log ends before its own begins. It has no first state for
///   the right half in it.
///
/// The log is that of a group whose entries are in order and never change, and
/// a commit is an entry on a majority of the disks: `specs/raft` is about how.
module seeds {
  /// The nodes.
  const Nodes: Set[int]
  /// How long the log grows, and which of its entries is the split.
  const Last: int
  const Split: int

  /// What a node has of the first state of the right half: nothing, the
  /// state in memory, or a state on disk, be it the seed or a later one.
  type State = Nothing | InMemory | OnDisk

  /// The replica of the right half on a node: whether it has a log, and
  /// whether it runs.
  type Replica = Never | Runs | Closed

  /// A node: how far its log goes, how much of that its disk holds, after
  /// which entry it begins, how far it applied, and the right half on it.
  type Node = {
    log: int,
    disk: int,
    base: int,
    applied: int,
    state: State,
    replica: Replica,
  }

  var nodes: int -> Node
  /// Which entries committed.
  var committed: int
  /// Ghost state: whether a node crashed.
  var crashed: bool

  pure def majority(some: Set[int]): bool = 2 * some.size() > Nodes.size()

  /// `n` once it applied its log through `upto`: the split makes the first
  /// state, unless a state is there.
  pure def through(n: Node, upto: int): Node = {
    ...n,
    applied: upto,
    state: if (n.applied < Split and upto >= Split and n.state == Nothing) InMemory else n.state,
  }

  action init = all {
    nodes' = Nodes.mapBy(_ => {
      log: 0,
      disk: 0,
      base: 0,
      applied: 0,
      state: Nothing,
      replica: Never,
    }),
    committed' = 0,
    crashed' = false,
  }

  action becomes(id: int, n: Node): bool = all {
    nodes' = nodes.set(id, n),
    committed' = committed,
    crashed' = crashed,
  }

  // ------------------------------------------------------------------
  // The log that holds the split
  // ------------------------------------------------------------------

  /// An entry is proposed, or reaches a node from one that has it.
  action receive(id: int): bool = {
    val n = nodes.get(id)
    all {
      n.log < Last,
      Nodes.forall(m => nodes.get(m).log <= n.log)
        or Nodes.exists(m => nodes.get(m).base <= n.log and n.log < nodes.get(m).log),
      becomes(id, { ...n, log: n.log + 1 }),
    }
  }

  action sync(id: int): bool = {
    val n = nodes.get(id)
    all { n.disk < n.log, becomes(id, { ...n, disk: n.log }) }
  }

  action commit = all {
    majority(Nodes.filter(id => nodes.get(id).disk > committed)),
    committed' = committed + 1,
    nodes' = nodes,
    crashed' = crashed,
  }

  /// A node applies the next entry, which its own disk may not hold yet.
  action apply(id: int): bool = {
    val n = nodes.get(id)
    all {
      n.applied < committed,
      n.applied < n.log,
      becomes(id, through(n, n.applied + 1)),
    }
  }

  /// Whether the split may leave the log of `n`: the seed is written.
  pure def seeded(n: Node): bool = n.state != InMemory

  /// An image of what a node applied stands in for its log so far.
  action compact(id: int): bool = {
    val n = nodes.get(id)
    all {
      n.base < n.applied,
      n.applied <= n.disk,
      n.applied < Split or seeded(n),
      becomes(id, { ...n, base: n.applied }),
    }
  }

  /// A node takes the image of another, whose log begins after its own ends.
  action take(id: int, from: int): bool = {
    val n = nodes.get(id)
    val at = nodes.get(from).base
    all {
      n.log < at,
      seeded(n),
      becomes(id, { ...n, log: at, disk: at, base: at, applied: at }),
    }
  }

  // ------------------------------------------------------------------
  // The right half
  // ------------------------------------------------------------------

  /// Its replica opens on the first state in memory.
  action open(id: int): bool = {
    val n = nodes.get(id)
    all {
      n.state == InMemory,
      n.replica != Runs,
      n.disk >= Split,
      becomes(id, { ...n, replica: Runs }),
    }
  }

  /// The seed is written, or an image that its replica took of its own state,
  /// and the replica opens on it if it did not run.
  action write(id: int): bool = {
    val n = nodes.get(id)
    all { n.state == InMemory, becomes(id, { ...n, state: OnDisk, replica: Runs }) }
  }

  /// A node without a replica, but one that runs elsewhere, gets the state
  /// that one is in.
  action fetch(id: int): bool = {
    val n = nodes.get(id)
    all {
      n.replica == Never,
      n.state == Nothing,
      Nodes.exists(m => nodes.get(m).replica == Runs),
      becomes(id, { ...n, state: OnDisk, replica: Runs }),
    }
  }

  // ------------------------------------------------------------------
  // Crashes
  // ------------------------------------------------------------------

  /// How far `n`, which has lost its memory, applies its log as it starts.
  pure def again(n: Node): int =
    if (n.replica == Closed and n.state == Nothing and n.disk >= Split and n.base < Split) Split
    else n.base

  /// A node crashes and starts again on what its disk holds.
  action crash(id: int): bool = {
    val n = nodes.get(id)
    val left = {
      ...n,
      log: n.disk,
      applied: n.base,
      state: if (n.state == InMemory) Nothing else n.state,
      replica: match n.replica {
        | Never => Never
        | _ => if (n.state == OnDisk) Runs else Closed
      },
    }
    all {
      nodes' = nodes.set(id, through(left, again(left))),
      committed' = committed,
      crashed' = true,
    }
  }

  action step = {
    nondet id = Nodes.oneOf()
    nondet from = Nodes.oneOf()
    any {
      receive(id),
      sync(id),
      commit,
      apply(id),
      compact(id),
      take(id, from),
      open(id),
      write(id),
      fetch(id),
      crash(id),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// A replica that has a log has the state it starts after, or its node is
  /// about to give it that, whatever the other nodes do.
  val comesBack = Nodes.forall(id => {
    val n = nodes.get(id)
    n.replica != Never implies n.state != Nothing
  })

  /// The first state in memory is made again by the log on this node's disk,
  /// once a replica rests on it.
  val repeats = Nodes.forall(id => {
    val n = nodes.get(id)
    n.replica != Never and n.state == InMemory implies n.disk >= Split and n.base < Split
  })

  /// No node applied what did not commit, also as it started.
  val sound = Nodes.forall(id => nodes.get(id).applied <= committed)

  val safety = all { comesBack, repeats, sound }

  // Witnesses: each is false in some run.

  /// No replica ran before its seed was written.
  val early = not(Nodes.exists(id => nodes.get(id).state == InMemory and nodes.get(id).replica == Runs))
  /// No crash took the state of a replica whose log then waited for it while
  /// another node's log no longer had the split.
  val behind = not(crashed and Nodes.exists(id =>
    nodes.get(id).replica == Closed
      and Nodes.exists(m => nodes.get(m).base >= Split and nodes.get(m).base > nodes.get(id).log)))

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  /// Every node has the log on disk through the split, which applied on each.
  run splitRun =
    init
      .then(Split.reps(_ => receive(1)))
      .then(sync(1))
      .then(Split.reps(_ => receive(2)))
      .then(sync(2))
      .then(Split.reps(_ => commit))
      .then(Split.reps(_ => apply(1)))
      .then(Split.reps(_ => apply(2)))

  /// The right half answers before its seed is written, and comes back from a
  /// crash though the others went on without the split.
  run crashRun =
    splitRun
      .then(open(2))
      .then(crash(2))
      .expect(safety and nodes.get(2).replica == Closed and nodes.get(2).state == InMemory)
      .then(write(1))
      .then(compact(1))
      .then(open(2))
      .expect(safety and nodes.get(2).replica == Runs)

  /// The log lets go of the split only once the seed is there.
  run letGoRun =
    splitRun
      .then(open(1))
      .then(compact(1).fail())

  /// Nor does a leader's image take its place before.
  run imageRun =
    splitRun
      .then(open(2))
      .then(write(1))
      .then(receive(1))
      .then(sync(1))
      .then(all { nodes' = nodes, committed' = Last, crashed' = crashed })
      .then(apply(1))
      .then(compact(1))
      .then(take(2, 1).fail())

  /// A node opens no replica on a split that its disk may lose.
  run unsyncedRun =
    splitRun
      .then(Split.reps(_ => receive(3)))
      .then(Split.reps(_ => apply(3)))
      .then(open(3).fail())

  run anythingTest = init.then(20.reps(_ => step)).expect(safety)
  run crashTest = crashRun
  run letGoTest = letGoRun
  run imageTest = imageRun
  run unsyncedTest = unsyncedRun
}

module small {
  import seeds(Nodes = Set(1, 2, 3), Last = 3, Split = 2).*
}
