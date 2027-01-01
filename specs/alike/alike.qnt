// -*- mode: Bluespec; -*-

/// How the replicas of a `cft` shard find one whose state is no longer that of
/// the others (`oleaph_cft`'s `node/likeness.rs`), though all applied the same
/// log: another release that does a command otherwise, a processor that
/// computes wrong, memory or a disk that lost a bit.
///
/// Each replica keeps a footprint of all that its commands did: a hash of the
/// one before and of what the command changed. So two that applied as much of
/// the log have one footprint if they did the same, and never have the same one
/// again once they did not. A leader asks the others now and then what theirs
/// was at an index, and counts. Where a majority of the voters, of both sets
/// while they change, had the same, whoever had another is told, and stops once
/// it finds so itself. The leader too, if it is the one. Where none is a
/// majority, nobody stops.
///
/// The model is at the level of the replicas' footprints:
///
/// - The log is any log: the model tells only how far each replica applied it,
///   and where one did otherwise. `specs/raft` checks that it is one log.
/// - Any replica may believe that it leads, and many at once: nothing here
///   rests on there being one leader.
/// - Messages are never taken out, so each may come late, twice or never.
/// - A replica may go on from the image of another at any time, which holds
///   that one's footprint, and not those before it.
module alike {
  /// The sets of voters a majority of each of which is one: two while the
  /// voters change.
  const Sets: Set[Set[int]]
  const Learners: Set[int]
  /// The last index of the log: a bound for the checker.
  const Last: int
  /// Whether any number may go astray, or at most half of each set do.
  const IsWild: bool

  pure val Nodes: Set[int] = Sets.flatten().union(Learners)

  /// What a footprint is of: a digit for each index, 0 where the replica did as
  /// it should. Footprints at the same index are equal if all digits are.
  type Mark = int

  /// How far it applied, the marks it still knows by index, and whether it
  /// stopped.
  type Replica = { applied: int, marks: int -> Mark, hasStopped: bool }

  /// The last question of a leader, at an index, and what it heard.
  type Round = { at: int, heard: int -> Mark }

  /// `Astray` says that a majority had `mark` at `at`, and `to` another.
  type Mail =
    | Ask({ from: int, at: int })
    | Tell({ from: int, to: int, at: int, mark: Mark })
    | Astray({ to: int, at: int, mark: Mark })

  var replicas: int -> Replica
  var rounds: int -> Round
  var mail: Set[Mail]
  /// Ghost: who was ever astray.
  var strayed: Set[int]
  /// Ghost: every mark that anyone had at an index.
  var had: Set[{ node: int, at: int, mark: Mark }]
  /// Ghost: who stopped, and by which mark.
  var stopped: Set[{ node: int, at: int, mark: Mark }]

  pure def isMajority(nodes: Set[int]): bool =
    Sets.forall(s => 2 * nodes.intersect(s).size() > s.size())

  /// The marks that a majority of the voters had, as `heard` tells: one or none.
  pure def agreed(heard: int -> Mark): Set[Mark] =
    heard.keys().map(n => heard.get(n)).filter(mark =>
      isMajority(heard.keys().filter(n => heard.get(n) == mark))
    )

  action init: bool = all {
    replicas' = Nodes.mapBy(_ => { applied: 0, marks: Map(0 -> 0), hasStopped: false }),
    rounds' = Map(),
    mail' = Set(),
    strayed' = Set(),
    had' = Nodes.map(n => { node: n, at: 0, mark: 0 }),
    stopped' = Set(),
  }

  /// `node` applies the next entry, and does `other` than it should unless that
  /// is 0.
  action apply(node: int, other: int): bool =
    val me = replicas.get(node)
    val at = me.applied + 1
    val mark = 3 * me.marks.get(me.applied) + other
    val astray = if (mark == 0) strayed else strayed.union(Set(node))
    all {
      not(me.hasStopped),
      me.applied < Last,
      IsWild or Sets.forall(s => 2 * astray.intersect(s).size() <= s.size()),
      replicas' = replicas.set(node, { ...me, applied: at, marks: me.marks.put(at, mark) }),
      strayed' = astray,
      had' = had.union(Set({ node: node, at: at, mark: mark })),
      rounds' = rounds, mail' = mail, stopped' = stopped,
    }

  /// `node` goes on from an image of `from`, which is ahead.
  action restore(node: int, from: int): bool =
    val at = replicas.get(from).applied
    val mark = replicas.get(from).marks.get(at)
    val astray = if (mark == 0) strayed else strayed.union(Set(node))
    all {
      not(replicas.get(node).hasStopped),
      at > replicas.get(node).applied,
      IsWild or Sets.forall(s => 2 * astray.intersect(s).size() <= s.size()),
      replicas' = replicas.set(node, { applied: at, marks: Map(at -> mark), hasStopped: false }),
      strayed' = astray,
      had' = had.union(Set({ node: node, at: at, mark: mark })),
      // It follows another: it no longer leads.
      rounds' = rounds.keys().exclude(Set(node)).mapBy(n => rounds.get(n)),
      mail' = mail, stopped' = stopped,
    }

  /// `node`, which believes that it leads, asks for the marks at where it is.
  action ask(node: int): bool =
    val me = replicas.get(node)
    all {
      not(me.hasStopped),
      me.applied > 0,
      rounds' = rounds.put(node, {
        at: me.applied, heard: Map(node -> me.marks.get(me.applied)),
      }),
      mail' = mail.union(Set(Ask({ from: node, at: me.applied }))),
      replicas' = replicas, strayed' = strayed, had' = had, stopped' = stopped,
    }

  /// `node` answers a question, once it applied that much, if it still knows.
  action answer(node: int, asked: { from: int, at: int }): bool =
    val me = replicas.get(node)
    all {
      not(me.hasStopped),
      asked.from != node,
      me.marks.keys().contains(asked.at),
      mail' = mail.union(Set(
        Tell({ from: node, to: asked.from, at: asked.at, mark: me.marks.get(asked.at) })
      )),
      replicas' = replicas, rounds' = rounds, strayed' = strayed, had' = had, stopped' = stopped,
    }

  /// A leader hears an answer to what it asked last. If a majority had one mark,
  /// it tells those who had another, or stops if it had.
  action hear(told: { from: int, to: int, at: int, mark: Mark }): bool = all {
    rounds.keys().contains(told.to),
    val me = replicas.get(told.to)
    val round = rounds.get(told.to)
    val heard = round.heard.put(told.from, told.mark)
    val right = agreed(heard)
    val own = right.filter(mark => heard.get(told.to) != mark)
    all {
      not(me.hasStopped),
      round.at == told.at,
      rounds' = rounds.set(told.to, { ...round, heard: heard }),
      mail' = mail.union(
        tuples(heard.keys(), right)
          .filter(((n, mark)) => n != told.to and heard.get(n) != mark)
          .map(((n, mark)) => Astray({ to: n, at: told.at, mark: mark }))
      ),
      replicas' = replicas.set(told.to, { ...me, hasStopped: own != Set() }),
      stopped' = stopped.union(own.map(mark => { node: told.to, at: told.at, mark: mark })),
      strayed' = strayed, had' = had,
    }
  }

  /// `node` learns that it was astray, and stops if it finds so itself: it may
  /// have gone on from another's image since.
  action heed(found: { to: int, at: int, mark: Mark }): bool =
    val me = replicas.get(found.to)
    all {
      not(me.hasStopped),
      me.marks.keys().contains(found.at),
      me.marks.get(found.at) != found.mark,
      replicas' = replicas.set(found.to, { ...me, hasStopped: true }),
      stopped' = stopped.union(Set({ node: found.to, at: found.at, mark: found.mark })),
      rounds' = rounds, mail' = mail, strayed' = strayed, had' = had,
    }

  action deliver(node: int, one: Mail): bool = match one {
    | Ask(asked) => answer(node, asked)
    | Tell(told) => hear(told)
    | Astray(found) => heed(found)
  }

  action step: bool = {
    nondet node = oneOf(Nodes)
    nondet from = oneOf(Nodes)
    nondet other = oneOf(Set(0, 1, 2))
    any {
      apply(node, 0),
      apply(node, other),
      restore(node, from),
      ask(node),
      all {
        mail != Set(),
        nondet one = oneOf(mail)
        deliver(node, one),
      },
    }
  }

  /// Nobody stops whose state is what the log makes, as long as no more than
  /// half of a set of voters ever went astray.
  val rightRuns: bool =
    IsWild or stopped.forall(s => strayed.contains(s.node))

  /// Nor then does one that took a right state since.
  val rightStays: bool = IsWild or Nodes.forall(n =>
    val me = replicas.get(n)
    me.hasStopped implies me.marks.get(me.applied) != 0
  )

  /// Whoever stopped was outvoted: a majority had that other mark there.
  val outvoted: bool = stopped.forall(s =>
    isMajority(Nodes.filter(n => had.contains({ node: n, at: s.at, mark: s.mark })))
  )

  val safety: bool = and { rightRuns, rightStays, outvoted }

  /// Not so in some runs: the simulations are to reach these.
  val neverTold: bool = not(mail.exists(one => match one {
    | Astray(found) => replicas.get(found.to).hasStopped
    | Ask(_) => false
    | Tell(_) => false
  }))
  val neverItself: bool = not(rounds.keys().exists(n =>
    replicas.get(n).hasStopped and stopped.exists(s => s.node == n and s.at == rounds.get(n).at)
  ))

  /// `node` hears what `from` had at `at`, which it asked for.
  action hears(node: int, from: int, at: int): bool =
    hear({ from: from, to: node, at: at, mark: replicas.get(from).marks.get(at) })
}

/// Three voters and a learner.
module k3 {
  import alike(Sets = Set(Set(1, 2, 3)), Learners = Set(4), Last = 3, IsWild = false).*

  action asks: bool = ask(1)

  /// One that is astray stops, and no other does.
  run toldTest =
    init
      .then(apply(1, 0)).then(apply(2, 0)).then(apply(3, 1))
      .then(asks)
      .then(answer(3, { from: 1, at: 1 }))
      .then(hears(1, 3, 1))
      .then(all { assert(agreed(rounds.get(1).heard) == Set()), answer(2, { from: 1, at: 1 }) })
      .then(hears(1, 2, 1))
      .then(heed({ to: 3, at: 1, mark: 0 }))
      .then(all {
        assert(replicas.get(3).hasStopped), assert(safety),
        assert(mail.contains(Astray({ to: 3, at: 1, mark: 0 }))),
        heed({ to: 2, at: 1, mark: 0 }).fail(),
      })

  /// The leader stops if it is the one.
  run itselfTest =
    init
      .then(apply(1, 2)).then(apply(2, 0)).then(apply(3, 0))
      .then(asks)
      .then(hears(1, 2, 1))
      .then(all { assert(not(replicas.get(1).hasStopped)), hears(1, 3, 1) })
      .then(all { assert(replicas.get(1).hasStopped), assert(safety), ask(1).fail() })

  /// A learner has no say, but is told.
  run learnerTest =
    init
      .then(apply(1, 0)).then(apply(2, 0)).then(apply(4, 1)).then(apply(3, 1))
      .then(asks)
      .then(hears(1, 4, 1))
      .then(hears(1, 3, 1))
      .then(all { assert(agreed(rounds.get(1).heard) == Set()), hears(1, 2, 1) })
      .then(all {
        assert(Set(3, 4).forall(n => mail.contains(Astray({ to: n, at: 1, mark: 0 })))),
        assert(safety),
        heed({ to: 4, at: 1, mark: 0 }),
      })

  /// What went wrong long ago still shows.
  run laterTest =
    init
      .then(apply(3, 1)).then(apply(3, 0)).then(apply(3, 0))
      .then(apply(1, 0)).then(apply(1, 0)).then(apply(1, 0))
      .then(apply(2, 0)).then(apply(2, 0)).then(apply(2, 0))
      .then(asks)
      .then(hears(1, 2, 3))
      .then(hears(1, 3, 3))
      .then(heed({ to: 3, at: 3, mark: 0 }))

  /// Each is asked of the same index, and answers for it alone.
  run behindTest =
    init
      .then(apply(1, 0)).then(asks)
      .then(all { assert(replicas.get(2).applied == 0), answer(2, { from: 1, at: 1 }).fail() })

  run aheadTest =
    init
      .then(apply(1, 0)).then(asks)
      .then(apply(2, 0)).then(apply(2, 1))
      .then(answer(2, { from: 1, at: 1 }))
      .then(all { assert(mail.contains(Tell({ from: 2, to: 1, at: 1, mark: 0 }))), apply(1, 0) })

  /// One that took another's state since does not stop.
  run mendedTest =
    init
      .then(apply(1, 0)).then(apply(2, 0)).then(apply(3, 1))
      .then(asks)
      .then(hears(1, 3, 1)).then(hears(1, 2, 1))
      .then(apply(1, 0))
      .then(restore(3, 1))
      .then(heed({ to: 3, at: 1, mark: 0 }).fail())

  /// An answer to an earlier question does not count for a later one.
  run staleTest =
    init
      .then(apply(1, 0)).then(apply(2, 0)).then(asks)
      .then(answer(2, { from: 1, at: 1 }))
      .then(apply(1, 0)).then(asks)
      .then(hears(1, 2, 1).fail())
}

/// Two voters, of whom none is a majority.
module k2 {
  import alike(Sets = Set(Set(1, 2)), Learners = Set(), Last = 2, IsWild = false).*

  run tiedTest =
    init
      .then(apply(1, 0)).then(apply(2, 1))
      .then(ask(1))
      .then(hears(1, 2, 1))
      .then(all {
        assert(agreed(rounds.get(1).heard) == Set()),
        assert(not(replicas.get(1).hasStopped)),
        ask(2),
      })
}

/// Voters that change from three to three others, one of whom stays.
module joint {
  import alike(
    Sets = Set(Set(1, 2, 3), Set(3, 4, 5)), Learners = Set(), Last = 2, IsWild = false
  ).*

  /// A majority of one set is none of both.
  run bothTest =
    init
      .then(apply(1, 0)).then(apply(2, 0)).then(apply(3, 1)).then(apply(4, 0)).then(apply(5, 0))
      .then(ask(1))
      .then(hears(1, 3, 1)).then(hears(1, 2, 1)).then(hears(1, 4, 1))
      .then(all { assert(agreed(rounds.get(1).heard) == Set()), hears(1, 5, 1) })
      .then(heed({ to: 3, at: 1, mark: 0 }))
}

/// Any number of them may go astray.
module wild {
  import alike(Sets = Set(Set(1, 2, 3)), Learners = Set(4), Last = 2, IsWild = true).*
}
