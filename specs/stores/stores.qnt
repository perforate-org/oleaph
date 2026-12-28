// -*- mode: Bluespec; -*-

/// The checkpoints of a shard's stores on disk: its keys, and beside them the
/// stores that have files of their own, the graph and the pages of volumes.
///
/// A command changes several of them at once. Each has its own files and
/// its own list of them (`CURRENT`), which is replaced in one durable step, so
/// no single step makes a checkpoint of all of them the newest. This spec checks
/// that a replica that loses power at any moment opens all of them as of one
/// command nevertheless, and that its log still holds the commands after it.
///
/// - The pages changed since the last checkpoint are set aside in every
///   store at one moment, while no command applies, and written to files that no
///   list names yet.
/// - Then each store beside the keys lists its new checkpoint, but keeps
///   the one before it too (`stage`). Only when all of them did do the keys list
///   theirs, which names the number of each other store's checkpoint. That one
///   step makes the whole the newest.
/// - After it each store lets go of the checkpoint it kept (`settle`), and
///   the log is cut up to what the keys' checkpoint holds.
/// - A replica that starts opens the keys first, then each other store at the
///   checkpoint that the keys' names: the newest or the one kept.
/// - The files of a store are merged from time to time, which lists it anew.
///   No merge begins while a checkpoint is kept beside the newest, as it would
///   make one file of the two. One that began before may be listed then,
///   with the checkpoint that is kept.
/// - Listing may fail, as on a full disk. Then the checkpoint is given up,
///   and what was staged stays so until the replica opens its stores again.
///
/// A store is modelled by the last command that changed it. The files are
/// taken to be written durably before a list names them, which
/// `crates/disk/wal` tests by losing power between any two writes.
module stores {
  /// The stores beside the root.
  const Beside: Set[str]
  /// The most commands applied.
  const Commands: int
  /// The most power losses.
  const Losses: int

  /// A checkpoint: its number, and what the store held.
  type Checkpoint = { number: int, holds: int }
  /// What a store beside the keys lists: its newest checkpoint, and the one
  /// before it while that is kept.
  type Listed = { newest: Checkpoint, prior: Set[Checkpoint] }
  /// What the keys list: up to which command they hold, and the number of
  /// each other store's checkpoint.
  type Root = { upTo: int, names: str -> int }
  /// What was set aside of all the stores.
  type Frozen = { upTo: int, holds: str -> int }
  /// How far a checkpoint is: `Writes` its files, `Stages` the stores that did
  /// already, `Settles` those that did not yet, and `GaveUp` once a list
  /// could not be written.
  type Stage = Idle | Writes(Frozen) | Stages((Frozen, Set[str])) | Settles(Set[str]) | GaveUp

  /// Which stores each command changed, in order. The keys change with every one.
  var commands: List[Set[str]]
  /// Up to which command the log was cut.
  var cut: int

  /// What each store holds in memory, and the last command applied to all.
  var applied: int
  var held: str -> int

  var stage: Stage
  /// The stores of which files are being merged.
  var merging: Set[str]

  var root: Root
  var listed: str -> Listed
  var losses: int
  /// How often a checkpoint was opened that a store kept beside its newest.
  var tookBack: int
  /// Whether merged files were listed while a checkpoint was kept.
  var mergedKept: bool

  /// The last of the first `upTo` commands that changed `store`.
  def last(store: str, upTo: int): int =
    1.to(Commands).filter(at => at <= upTo).fold(0, (found, at) =>
      if (at > found and commands[at - 1].contains(store)) at else found)

  /// The checkpoint of `store` that the keys' names, if it holds it.
  def named(store: str): Set[Checkpoint] = {
    val mine = listed.get(store)
    mine.prior.union(Set(mine.newest)).filter(c => c.number == root.names.get(store))
  }

  val isIdle: bool = stage == Idle

  action init = all {
    commands' = List(),
    cut' = 0,
    applied' = 0,
    held' = Beside.mapBy(_ => 0),
    stage' = Idle,
    merging' = Set(),
    root' = { upTo: 0, names: Beside.mapBy(_ => 0) },
    listed' = Beside.mapBy(_ => { newest: { number: 0, holds: 0 }, prior: Set() }),
    losses' = 0,
    tookBack' = 0,
    mergedKept' = false,
  }

  action memorySame = all {
    commands' = commands,
    applied' = applied,
    held' = held,
  }

  action diskSame = all {
    root' = root,
    listed' = listed,
    losses' = losses,
    tookBack' = tookBack,
    mergedKept' = mergedKept,
  }

  // ------------------------------------------------------------------
  // The replica
  // ------------------------------------------------------------------

  /// A command that changes the keys and `stores` is logged and applied.
  action change(stores: Set[str]): bool = all {
    applied == length(commands),
    applied < Commands,
    commands' = commands.append(stores),
    applied' = applied + 1,
    held' = Beside.mapBy(s => if (stores.contains(s)) applied + 1 else held.get(s)),
    cut' = cut,
    stage' = stage,
    merging' = merging,
    diskSame,
  }

  /// A replica that started again applies the next command of its log.
  action replay: bool = all {
    applied < length(commands),
    applied >= cut,
    val stores = commands[applied]
    held' = Beside.mapBy(s => if (stores.contains(s)) applied + 1 else held.get(s)),
    applied' = applied + 1,
    commands' = commands,
    cut' = cut,
    stage' = stage,
    merging' = merging,
    diskSame,
  }

  /// What changed is set aside in every store at once.
  action freeze: bool = all {
    isIdle,
    applied > root.upTo,
    stage' = Writes({ upTo: applied, holds: held }),
    cut' = cut,
    merging' = merging,
    memorySame,
    diskSame,
  }

  /// All that was set aside is in files.
  action written: bool = all {
    match stage {
      | Writes(frozen) => stage' = Stages((frozen, Set()))
      | _ => all { false, stage' = stage }
    },
    cut' = cut,
    merging' = merging,
    memorySame,
    diskSame,
  }

  /// `store` lists its new checkpoint, and keeps the one before.
  action list(store: str): bool = all {
    match stage {
      | Stages(so) => all {
          not(so._2.contains(store)),
          stage' = Stages((so._1, so._2.union(Set(store)))),
          val newest = listed.get(store).newest
          listed' = listed.set(store, {
            newest: { number: newest.number + 1, holds: so._1.holds.get(store) },
            prior: Set(newest),
          }),
        }
      | _ => all { false, stage' = stage, listed' = listed }
    },
    root' = root,
    losses' = losses,
    tookBack' = tookBack,
    mergedKept' = mergedKept,
    cut' = cut,
    merging' = merging,
    memorySame,
  }

  /// The keys list theirs, which makes the whole the newest.
  action name: bool = all {
    match stage {
      | Stages(so) => all {
          so._2 == Beside,
          stage' = Settles(Beside),
          root' = { upTo: so._1.upTo, names: Beside.mapBy(s => listed.get(s).newest.number) },
        }
      | _ => all { false, stage' = stage, root' = root }
    },
    listed' = listed,
    losses' = losses,
    tookBack' = tookBack,
    mergedKept' = mergedKept,
    cut' = cut,
    merging' = merging,
    memorySame,
  }

  /// `store` lets go of the checkpoint it kept.
  action settle(store: str): bool = all {
    match stage {
      | Settles(left) => all {
          left.contains(store),
          stage' = if (left == Set(store)) Idle else Settles(left.exclude(Set(store))),
        }
      | _ => all { false, stage' = stage }
    },
    listed' = listed.setBy(store, was => { ...was, prior: Set() }),
    root' = root,
    losses' = losses,
    tookBack' = tookBack,
    mergedKept' = mergedKept,
    cut' = cut,
    merging' = merging,
    memorySame,
  }

  /// A list could not be written: the replica goes on without checkpoints.
  action giveUp: bool = all {
    not(isIdle),
    stage != GaveUp,
    stage' = GaveUp,
    cut' = cut,
    merging' = merging,
    memorySame,
    diskSame,
  }

  /// The commands that the keys' checkpoint holds leave the log.
  action trim: bool = all {
    cut < root.upTo,
    cut' = root.upTo,
    stage' = stage,
    merging' = merging,
    memorySame,
    diskSame,
  }

  /// The files of `store` begin to be merged.
  action merge(store: str): bool = all {
    not(merging.contains(store)),
    listed.get(store).prior == Set(),
    merging' = merging.union(Set(store)),
    cut' = cut,
    stage' = stage,
    memorySame,
    diskSame,
  }

  /// `store` lists the merged files instead of those they are of, and what it
  /// listed besides as it was.
  action merged(store: str): bool = all {
    merging.contains(store),
    merging' = merging.exclude(Set(store)),
    mergedKept' = (mergedKept or listed.get(store).prior != Set()),
    listed' = listed.setBy(store, was => { ...was, prior: was.prior }),
    root' = root,
    losses' = losses,
    tookBack' = tookBack,
    cut' = cut,
    stage' = stage,
    memorySame,
  }

  /// The power goes, and the replica opens its stores again.
  action lose: bool = all {
    losses < Losses,
    Beside.forall(s => named(s) != Set()),
    losses' = losses + 1,
    commands' = commands,
    cut' = cut,
    applied' = root.upTo,
    held' = Beside.mapBy(s => named(s).fold(0, (_, c) => c.holds)),
    listed' = Beside.mapBy(s => {
      newest: named(s).fold({ number: 0, holds: 0 }, (_, c) => c),
      prior: Set(),
    }),
    tookBack' = if (Beside.exists(s => listed.get(s).newest.number != root.names.get(s)))
      tookBack + 1 else tookBack,
    mergedKept' = mergedKept,
    root' = root,
    stage' = Idle,
    merging' = Set(),
  }

  action step = any {
    nondet stores = Beside.powerset().oneOf()
    change(stores),
    replay,
    freeze,
    written,
    nondet store = Beside.oneOf()
    any { list(store), settle(store), merge(store), merged(store) },
    name,
    giveUp,
    trim,
    lose,
  }

  // ------------------------------------------------------------------
  // What must hold
  // ------------------------------------------------------------------

  /// Every store has the checkpoint that the keys' names.
  val opens: bool = Beside.forall(s => named(s) != Set())

  /// Those checkpoints are of the same command.
  val asOne: bool = Beside.forall(s => named(s).forall(c => c.holds == last(s, root.upTo)))

  /// The log holds every command after it.
  val recovers: bool = cut <= root.upTo

  /// What is in memory is what the commands applied come to.
  val faithful: bool = Beside.forall(s => held.get(s) == last(s, applied))

  val safety: bool = and { opens, asOne, recovers, faithful }

  // States worth reaching.
  val neverTookBack: bool = tookBack == 0
  val neverForward: bool = not(and {
    losses > 0,
    root.upTo > 1,
    applied > root.upTo,
  })
  val neverMergedKept: bool = not(mergedKept)
}

module two {
  import stores(Beside = Set("graph", "volumes"), Commands = 4, Losses = 2).*

  /// A checkpoint of one command to both stores, staged in the graph.
  run half =
    init
      .then(change(Set("graph", "volumes")))
      .then(freeze)
      .then(written)
      .then(list("graph"))

  /// The stores back as they were after the last whole checkpoint.
  def back(upTo: int): bool = and {
    safety,
    applied == upTo,
    Beside.forall(s => held.get(s) == last(s, upTo)),
  }

  /// Power that goes while only one store listed the checkpoint takes
  /// it back.
  run aHalfListedCheckpointIsTakenBackTest =
    half
      .expect(safety)
      .then(lose)
      .expect(back(0) and tookBack == 1)
      .then(replay)
      .expect(back(1))

  /// So it does while all but the keys did.
  run aCheckpointTheKeysDoNotNameIsTakenBackTest =
    half
      .then(list("volumes"))
      .expect(safety)
      .then(lose)
      .expect(back(0))

  /// Once the keys name it, it counts, settled or not.
  run aNamedCheckpointCountsTest =
    half
      .then(list("volumes"))
      .then(name)
      .expect(safety)
      .then(settle("volumes"))
      .expect(safety)
      .then(trim)
      .then(lose)
      .expect(back(1) and tookBack == 0)

  /// The keys do not name a checkpoint before every store listed it.
  run theKeysComeLastTest = half.then(name).fail()

  /// A store keeps the checkpoint before until then.
  run whatIsKeptStaysUntilTheKeysNameTheNextTest = half.then(settle("graph")).fail()

  /// What changes while the files are written is of the next checkpoint.
  run whatChangesMeanwhileIsNotInItTest =
    init
      .then(change(Set("graph", "volumes")))
      .then(freeze)
      .then(change(Set("volumes")))
      .then(written)
      .then(list("volumes"))
      .then(list("graph"))
      .then(name)
      .then(lose)
      .expect(back(1))
      .then(replay)
      .expect(back(2))

  /// A merge that began before a checkpoint was staged leaves the one before
  /// it kept, also when the keys never come to name the new one.
  run aMergeLeavesWhatIsKeptTest =
    init
      .then(change(Set("graph")))
      .then(merge("graph"))
      .then(freeze)
      .then(written)
      .then(list("graph"))
      .then(giveUp)
      .then(merged("graph"))
      .expect(safety)
      .then(lose)
      .expect(back(0))

  /// The log keeps what the keys' checkpoint does not hold.
  run theLogKeepsWhatIsNotCheckpointedTest =
    half.then(list("volumes")).then(trim).fail()

  /// Two checkpoints, one after the other, and power that goes in the second.
  run theSecondIsTakenBackToTheFirstTest =
    half
      .then(list("volumes"))
      .then(name)
      .then(settle("graph"))
      .then(settle("volumes"))
      .then(change(Set("graph")))
      .then(freeze)
      .then(written)
      .then(list("graph"))
      .expect(safety)
      .then(lose)
      .expect(back(1) and tookBack == 1)
}
