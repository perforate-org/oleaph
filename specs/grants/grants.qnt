// -*- mode: Bluespec; -*-

/// Who is told what, as who may see it changes.
///
/// A namespace keeps who sees what under one key (`Grants` in
/// `crates/access/gql/grants`) and its graph on any shards. A
/// reader that asked before knows who saw what then, and asks by that at
/// once, so that being sure costs no round trip (`Queries::look`):
///
/// - it picks a moment, and reads the graph and the grants as of it, in any
///   order and however long apart (`specs/snapshot` checks that such reads are
///   of one state of the namespace, so here a shard is what was written to
///   it and when);
/// - when the grants are the ones that it went by, the answer is told;
/// - when they are not, the answer is dropped, and it asks again by those
///   that it read, at another moment.
///
/// The property is that whoever is told something could see it at a moment
/// when it was so, and that moment is not before they asked: neither what was
/// written once they may no longer see it, nor what was so before they
/// might.
module grants {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  const Readers: Set[str]
  /// The last moment the clock ticks to.
  const Latest: int

  /// No moment.
  pure val Never: int = -1

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// What a query came to so far.
  type Asking = {
    // When it was asked (a ghost).
    since: int,
    // The moment it reads as of; `Never` between two.
    moment: int,
    // The grants that it goes by: who may see.
    by: Set[str],
    // What it read of the graph, a number for each write, if it has.
    found: int,
  }

  /// What a reader was told (a ghost).
  type Told = { who: str, since: int, what: int }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The moment that commands apply at.
  var now: int
  /// Who may see from each moment until the next, and what there is to see:
  /// the number of the last write.
  var allowed: int -> Set[str]
  var written: int -> int
  /// The queries under way.
  var asking: str -> Asking
  /// The grants that each reader read last.
  var known: str -> Set[str]
  var told: Set[Told]

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  pure val Idle: Asking = { since: Never, moment: Never, by: Set(), found: Never }

  action init = all {
    now' = 1,
    allowed' = Map(0 -> Set(), 1 -> Set()),
    written' = Map(0 -> 0, 1 -> 0),
    asking' = Readers.mapBy(_ => Idle),
    known' = Readers.mapBy(_ => Set()),
    told' = Set(),
  }

  /// Time passes: what is so stays so until it is changed.
  action tick: bool = all {
    now < Latest,
    now' = now + 1,
    allowed' = allowed.put(now + 1, allowed.get(now)),
    written' = written.put(now + 1, written.get(now)),
    asking' = asking, known' = known, told' = told,
  }

  /// `who` may see from now on, and nobody else.
  action grant(who: Set[str]): bool = all {
    allowed' = allowed.set(now, who),
    now' = now, written' = written, asking' = asking, known' = known, told' = told,
  }

  /// Something else is there to see.
  action write: bool = all {
    written' = written.set(now, written.get(now) + 1),
    now' = now, allowed' = allowed, asking' = asking, known' = known, told' = told,
  }

  /// `r` asks, by the grants that it knows.
  action ask(r: str): bool = all {
    asking.get(r) == Idle,
    asking' = asking.set(r, { since: now, moment: now, by: known.get(r), found: Never }),
    now' = now, allowed' = allowed, written' = written, known' = known, told' = told,
  }

  /// The query of `r` reads the graph as of its moment, which nothing is
  /// written at any more.
  action look(r: str): bool = {
    val at = asking.get(r).moment
    all {
      at != Never,
      at < now,
      asking.get(r).found == Never,
      asking' = asking.setBy(r, a => { ...a, found: written.get(at) }),
      now' = now, allowed' = allowed, written' = written, known' = known, told' = told,
    }
  }

  /// The query of `r`, which read the graph, looks who could see it as of
  /// the same moment: what it found is told if it went by that.
  ///
  /// Whoever may not see is told that there is nothing, which is no one's
  /// secret.
  action settle(r: str): bool = {
    val a = asking.get(r)
    val held = allowed.get(a.moment)
    all {
      a.found != Never,
      known' = known.set(r, held),
      if (held == a.by) all {
        told' = if (a.by.contains(r)) told.union(Set({ who: r, since: a.since, what: a.found })) else told,
        asking' = asking.set(r, Idle),
      } else all {
        told' = told,
        asking' = asking.set(r, { ...a, moment: now, by: held, found: Never }),
      },
      now' = now, allowed' = allowed, written' = written,
    }
  }

  action step = {
    nondet r = oneOf(Readers)
    nondet who = Readers.powerset().oneOf()
    any {
      tick,
      grant(who),
      write,
      ask(r),
      look(r),
      settle(r),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Whoever was told something could see it, at a moment when it was so and
  /// that is not before they asked.
  val safety: bool = told.forall(t =>
    t.since.to(now).exists(at => written.get(at) == t.what and allowed.get(at).contains(t.who)))

  // Witnesses: a simulation finds a state where each is false.

  /// Nobody is told anything.
  val toldNothing: bool = told == Set()
  /// No query is asked again by other grants.
  val askedOnce: bool = asking.keys().forall(r => asking.get(r).moment == asking.get(r).since)
  /// Nobody is told what they may not see any more.
  val toldThePast: bool = not(told.exists(t =>
    not(allowed.get(now).contains(t.who)) and written.get(now) != t.what))
}

/// Two readers.
module two {
  import grants(Readers = Set("R", "Q"), Latest = 6).*

  /// R was told once that it may see, and knows it.
  action knowing: bool =
    init
      .then(grant(Set("R")))
      .then(ask("R"))
      .then(tick)
      .then(look("R"))
      .then(settle("R"))
      .then(tick)
      .then(look("R"))
      .then(settle("R"))

  /// A query by old grants is asked again by the new ones, and told by them.
  run aQueryIsAskedAgainByNewerGrantsTest =
    knowing.expect(and {
      known.get("R") == Set("R"),
      told == Set({ who: "R", since: 1, what: 0 }),
      safety,
    })

  /// What is written once R may not see is not told, though the query goes
  /// by what R knows.
  run aSecretWrittenOnceRevokedIsNotToldTest =
    knowing
      .then(grant(Set()))
      .then(write)
      .then(ask("R"))
      .then(tick)
      .then(look("R"))
      .then(settle("R"))
      .expect(told.size() == 1 and known.get("R") == Set() and safety)

  /// R read a secret when it might not see. What it may see since it was let
  /// is another thing.
  run aLaterGrantShowsNothingOfBeforeTest =
    knowing
      .then(grant(Set()))
      .then(write)
      .then(ask("R"))
      .then(tick)
      .then(look("R"))
      .then(write)
      .then(grant(Set("R")))
      .then(tick)
      .then(settle("R"))
      .expect(told.size() == 1 and safety)

  /// R asked while it might see, and the graph is read once it may not: it
  /// is told what there was.
  run aLateReadIsOfTheMomentTest =
    knowing
      .then(ask("R"))
      .then(tick)
      .then(grant(Set()))
      .then(write)
      .then(look("R"))
      .then(settle("R"))
      .expect(told.exists(t => t.since == 3 and t.what == 0) and safety)

  /// A query that is asked again forgets what it found: here a secret, before
  /// R was let see something else.
  run whatWasFoundBeforeIsForgottenTest =
    knowing
      .then(grant(Set()))
      .then(write)
      .then(ask("R"))
      .then(tick)
      .then(look("R"))
      .then(settle("R"))
      .then(write)
      .then(grant(Set("R")))
      .then(tick)
      .then(look("R"))
      .then(settle("R"))
      .then(tick)
      .then(look("R"))
      .then(settle("R"))
      .expect(told.exists(t => t.what == 2) and safety)
}
