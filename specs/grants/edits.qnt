// -*- mode: Bluespec; -*-

/// Who changes what, as who may change it changes.
///
/// A space keeps who may do what under one key (`Grants` in
/// `crates/access/gql/grants`) and its graph on any shards. Whoever changes
/// the graph as somebody runs their request over it as of one moment
/// (`Editor::found` in `crates/access/query`):
///
/// - it goes by the grants that it knows, and reads those of that moment
///   too: when they are not the same, nothing is told and nothing changed, and
///   the request runs again by those that it read;
/// - what it changes is changed only while the graph and the grants are as it
///   read them, in one transaction with what it relies on (`specs/txn`).
///
/// A request that somebody signed may come more than once, from them or from
/// whoever saw it. What it was answered is kept with what it changes, under a
/// key of its own that it reads first and relies on: it is done once.
///
/// The property is that whatever is changed for somebody is changed while
/// they may, and once for each request.
module edits {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// Those who ask, each one request.
  const Writers: Set[str]
  /// How often the request of each comes.
  const Copies: Set[int]
  /// The last moment the clock ticks to.
  const Latest: int

  /// No moment.
  pure val Never: int = -1

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// One time that a request came.
  type Coming = { who: str, copy: int }

  type Stage =
    // It did not come yet.
    | Away
    // It is to run by the grants that are known.
    | Fresh
    // It ran over the graph as of `moment`, by the grants `by`, and found
    // that it is number `found` of its changes, and whether what it was
    // answered is kept.
    | Ran({ moment: int, by: Set[str], found: int, isKept: bool })
    // It changed something.
    | Made
    // It was answered as before.
    | Recalled
    // It was told that they may not.
    | Refused

  /// A change, by its number (a ghost).
  type Change = { who: str, number: int, isAllowed: bool }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The moment that commands apply at.
  var now: int
  /// Who may change the graph from each moment until the next, how often it was
  /// changed, and whose requests are kept as done.
  var allowed: int -> Set[str]
  var changed: int -> int
  var kept: int -> Set[str]
  /// The grants that were read last.
  var known: Set[str]
  var stages: Coming -> Stage
  var changes: Set[Change]

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  pure val Comings: Set[Coming] =
    tuples(Writers, Copies).map(((who, copy)) => { who: who, copy: copy })

  action init = all {
    now' = 1,
    allowed' = Map(0 -> Set(), 1 -> Set()),
    changed' = Map(0 -> 0, 1 -> 0),
    kept' = Map(0 -> Set(), 1 -> Set()),
    known' = Set(),
    stages' = Comings.mapBy(_ => Away),
    changes' = Set(),
  }

  /// Time passes: what is so stays so until it is changed.
  action tick: bool = all {
    now < Latest,
    now' = now + 1,
    allowed' = allowed.put(now + 1, allowed.get(now)),
    changed' = changed.put(now + 1, changed.get(now)),
    kept' = kept.put(now + 1, kept.get(now)),
    known' = known, stages' = stages, changes' = changes,
  }

  /// `who` may change the graph from now on, and nobody else.
  action grant(who: Set[str]): bool = all {
    allowed' = allowed.set(now, who),
    now' = now, changed' = changed, kept' = kept, known' = known, stages' = stages,
    changes' = changes,
  }

  action come(c: Coming): bool = all {
    stages.get(c) == Away,
    stages' = stages.set(c, Fresh),
    now' = now, allowed' = allowed, changed' = changed, kept' = kept, known' = known,
    changes' = changes,
  }

  /// The request runs over the graph as of `at`, which nothing is written at
  /// any more.
  action run_(c: Coming, at: int): bool = all {
    stages.get(c) == Fresh,
    at < now,
    stages' = stages.set(c, Ran({
      moment: at, by: known, found: changed.get(at), isKept: kept.get(at).contains(c.who),
    })),
    now' = now, allowed' = allowed, changed' = changed, kept' = kept, known' = known,
    changes' = changes,
  }

  /// What it found is told, or changed.
  action settle(c: Coming): bool = match stages.get(c) {
    | Ran(ran) => {
      val held = allowed.get(ran.moment)
      val isAsRead = and {
        allowed.get(now) == held,
        changed.get(now) == ran.found,
        kept.get(now).contains(c.who) == ran.isKept,
      }
      val isMade = not(ran.isKept) and held == ran.by and held.contains(c.who) and isAsRead
      val after =
        if (ran.isKept) Recalled
        else if (held != ran.by) Fresh
        else if (not(held.contains(c.who))) Refused
        else if (isAsRead) Made
        else Fresh
      val change = {
        who: c.who, number: ran.found + 1, isAllowed: allowed.get(now).contains(c.who),
      }
      all {
        stages' = stages.set(c, after),
        known' = held,
        changed' = if (isMade) changed.set(now, ran.found + 1) else changed,
        kept' = if (isMade) kept.setBy(now, done => done.union(Set(c.who))) else kept,
        changes' = if (isMade) changes.union(Set(change)) else changes,
        now' = now, allowed' = allowed,
      }
    }
    | _ => all {
      false,
      now' = now, allowed' = allowed, changed' = changed, kept' = kept, known' = known,
      stages' = stages, changes' = changes,
    }
  }

  action step = {
    nondet c = oneOf(Comings)
    nondet who = Writers.powerset().oneOf()
    nondet at = 0.to(now).oneOf()
    any {
      tick,
      grant(who),
      come(c),
      run_(c, at),
      settle(c),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/queries.md#changing-the-graph
  //# A statement changes nothing at all if any part of it was not granted.
  /// Whatever is changed for somebody is changed while they may.
  val permitted: bool = changes.forall(c => c.isAllowed)
  //= docs/queries.md#over-http
  //# Such a request takes effect once, however often it arrives.
  /// No request is done twice, and no change is lost under another.
  val once: bool = and {
    Writers.forall(who => changes.filter(c => c.who == who).size() <= 1),
    changes.size() == changed.get(now),
  }
  val safety: bool = permitted and once

  // Witnesses: a simulation finds a state where each is false.

  /// Nobody changes anything.
  val nothingMade: bool = changes == Set()
  /// Nobody is refused.
  val nobodyRefused: bool = Comings.forall(c => stages.get(c) != Refused)
  /// All changes are of those who still may.
  val nobodyRevoked: bool = changes.forall(c => allowed.get(now).contains(c.who))
}

/// Two writers, whose requests come twice.
module pair {
  import edits(Writers = Set("W", "V"), Copies = Set(1, 2), Latest = 5).*

  pure def w(copy: int): Coming = { who: "W", copy: copy }
  pure val v: Coming = { who: "V", copy: 1 }

  /// W may change the graph, and their request ran twice by grants that say
  /// so.
  action running: bool =
    init
      .then(grant(Set("W")))
      .then(come(w(1)))
      .then(come(w(2)))
      .then(tick)
      .then(run_(w(1), 1))
      .then(settle(w(1)))
      .then(run_(w(1), 1))
      .then(run_(w(2), 1))

  run aRequestThatComesTwiceIsDoneOnceTest =
    running
      .then(settle(w(1)))
      .then(settle(w(2)))
      .then(tick)
      .then(run_(w(2), 2))
      .then(settle(w(2)))
      .expect(and {
        stages.get(w(1)) == Made,
        stages.get(w(2)) == Recalled,
        changes.size() == 1,
        safety,
      })

  /// What ran while W might is not changed once they may not.
  run nothingIsChangedOnceRevokedTest =
    running
      .then(grant(Set()))
      .then(settle(w(1)))
      .then(tick)
      .then(run_(w(1), 2))
      .then(settle(w(1)))
      .then(run_(w(1), 2))
      .then(settle(w(1)))
      .expect(stages.get(w(1)) == Refused and changes == Set() and safety)

  /// By old grants, W is told nothing.
  run anOldGrantTellsNothingTest =
    init
      .then(come(w(1)))
      .then(grant(Set("W")))
      .then(tick)
      .then(run_(w(1), 1))
      .then(settle(w(1)))
      .expect(stages.get(w(1)) == Fresh and known == Set("W") and safety)

  /// What was changed since is not changed by what was read before.
  run anotherChangeComesFirstTest =
    init
      .then(grant(Set("W", "V")))
      .then(come(w(1)))
      .then(come(v))
      .then(tick)
      .then(run_(w(1), 1))
      .then(settle(w(1)))
      .then(run_(w(1), 1))
      .then(run_(v, 1))
      .then(settle(w(1)))
      .then(settle(v))
      .expect(stages.get(v) == Fresh and changes.size() == 1 and safety)
      .then(tick)
      .then(run_(v, 2))
      .then(settle(v))
      .expect(stages.get(v) == Made and changes.size() == 2 and safety)
}
