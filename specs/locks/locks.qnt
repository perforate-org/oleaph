// -*- mode: Bluespec; -*-

/// A lock that applications agree on, as connections take it by
/// `pg_advisory_lock` and its like, each of them on any node.
///
/// Whoever has the lock has a key of its own beside those of others who do,
/// all on one shard, and another key, on any shard, says that this holder is
/// still there (`Kept` in `crates/access/doors/postgres`,
/// `connection/locks/kept.rs`). The latter expires unless it is renewed, and
/// a holder whose key is gone never comes back: a connection that takes a
/// lock later is another holder. So a node that is cut off or dies keeps
/// nobody waiting for long.
///
/// - To take the lock one reads who has it, asks which of them are still
///   there, and, if none is that is in the way, puts its own key in place of
///   theirs, provided that nobody has changed who has it since it was read.
///   Whether they are there is asked outside of that transaction, which is
///   sound because who is gone stays gone.
/// - A connection goes by what it knows (`Stay`, `connection/locks/stay.rs`):
///   it counts its term from before it asked for it to be renewed, so it
///   never believes that it has the lock for longer than others do. Here all
///   read one clock; what matters of theirs is only that they run as fast.
/// - A transaction that began with the lock commits only if its key is still
///   there then (`Transaction::rely`), however late the connection learns
///   that it is not.
///
/// The properties are that no two connections believe at once that they have
/// a lock that they cannot both have, and that no transaction that began with
/// it commits while somebody else has it.
///
/// Who gives up when several wait for each other is not modelled: that is
/// about being served, not about safety.
module locks {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  const Connections: Set[str]
  /// Those of them who share the lock with one another.
  const Sharing: Set[str]
  /// How long a holder is there after it said so.
  const Term: int
  /// The last moment the clock ticks to, and how often a connection may begin
  /// anew as another holder.
  const Latest: int
  const Rounds: int

  /// No moment.
  pure val Never: int = -1

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// One connection from when it says first that it is there until it is
  /// lost.
  type Holder = { who: str, round: int }

  /// What a connection does.
  type Doing =
    // It has not the lock.
      Without
    // It read who has the lock, by that change of it.
    | Read({ held: Set[Holder], change: int })
    // Of those, it knows which are gone, and none is in the way.
    | Sure({ gone: Set[Holder], change: int })
    // It has the lock.
    | With

  type Connection = {
    round: int,
    doing: Doing,
    // Until when it is there as far as it knows.
    until: int,
    // When it began to say that it is there, if it waits to hear of that,
    // and what it will hear.
    said: int,
    heard: Heard,
    // Whether it is in a transaction that it began with the lock.
    relies: bool,
  }

  type Heard = Nothing | Still | Gone

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  var now: int
  /// Until when each holder is there; none is that is not among them.
  var there: Holder -> int
  /// Who has the lock, and how often that was changed.
  var held: Set[Holder]
  var change: int
  var connections: str -> Connection
  /// Whom each transaction that committed went past (a ghost).
  var past: Set[Holder]
  /// Those who had the lock once and were put aside as gone (a ghost).
  var aside: Set[Holder]

  // ------------------------------------------------------------------
  // Definitions
  // ------------------------------------------------------------------

  def me(who: str): Holder = { who: who, round: connections.get(who).round }

  def isThere(holder: Holder): bool =
    holder.in(there.keys()) and there.get(holder) > now

  /// Whether not both may have the lock.
  pure def excludes(one: Holder, other: Holder): bool =
    not(one.who.in(Sharing) and other.who.in(Sharing))

  /// Those of `holders` who are in the way of `who`.
  def against(who: str, holders: Set[Holder]): Set[Holder] =
    holders.filter(other => other != me(who) and excludes(me(who), other))

  /// Whether `who` still goes by what it has.
  def isKnown(who: str): bool = connections.get(who).until > now

  def believes(who: str): bool = connections.get(who).doing == With and isKnown(who)

  pure def anew(round: int): Connection = {
    round: round,
    doing: Without,
    until: Never,
    said: Never,
    heard: Nothing,
    relies: false,
  }

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action init = all {
    now' = 0,
    there' = Map(),
    held' = Set(),
    change' = 0,
    connections' = Connections.mapBy(_ => anew(0)),
    past' = Set(),
    aside' = Set(),
  }

  action still = all {
    there' = there,
    held' = held,
    change' = change,
    past' = past,
    aside' = aside,
  }

  action tick = all {
    now < Latest,
    now' = now + 1,
    still,
    connections' = connections,
  }

  /// `who` begins to say that it is there.
  action say(who: str): bool = all {
    connections.get(who).said == Never,
    now' = now,
    still,
    connections' = connections.setBy(who, old => { ...old, said: now, heard: Nothing }),
  }

  /// That comes to its shard: for the first time, or to a holder that is
  /// still there.
  action hear(who: str): bool = {
    val old = connections.get(who)
    val isFirst = old.until == Never
    val isStill = isFirst or isThere(me(who))
    all {
      old.said != Never,
      old.heard == Nothing,
      now' = now,
      there' = if (isStill) there.put(me(who), now + Term) else there,
      held' = held,
      change' = change,
      past' = past,
      aside' = aside,
      connections' = connections.set(who, { ...old, heard: if (isStill) Still else Gone }),
    }
  }

  /// `who` learns what came of it.
  action learn(who: str): bool = {
    val old = connections.get(who)
    all {
      old.heard != Nothing,
      old.heard == Still or old.round < Rounds,
      now' = now,
      still,
      connections' = connections.set(who,
        if (old.heard == Still)
          { ...old, until: old.said + Term, said: Never, heard: Nothing }
        else anew(old.round + 1)),
    }
  }

  /// `who` could not learn in time that it is there: it goes by nothing that
  /// it had.
  action lose(who: str): bool = {
    val old = connections.get(who)
    all {
      old.until != Never,
      not(isKnown(who)),
      old.round < Rounds,
      now' = now,
      still,
      connections' = connections.set(who, anew(old.round + 1)),
    }
  }

  /// `who` reads who has the lock.
  action look(who: str): bool = all {
    connections.get(who).doing == Without,
    isKnown(who),
    now' = now,
    still,
    connections' = connections.setBy(who, old =>
      { ...old, doing: Read({ held: held, change: change }) }),
  }

  /// `who` asks which of them are still there.
  action ask(who: str): bool = match connections.get(who).doing {
    | Read(read) => {
        val others = against(who, read.held)
        val sure = Sure({ gone: others, change: read.change })
        all {
          now' = now,
          still,
          connections' = connections.setBy(who, old =>
            { ...old, doing: if (others.exists(other => isThere(other))) Without else sure }),
        }
      }
    | _ => all { false, now' = now, still, connections' = connections }
  }

  /// `who` takes the lock, if nobody else changed who has it.
  action take(who: str): bool = match connections.get(who).doing {
    | Sure(sure) => {
        val isSame = sure.change == change
        all {
          now' = now,
          there' = there,
          held' = if (isSame) held.exclude(sure.gone).union(Set(me(who))) else held,
          change' = if (isSame) change + 1 else change,
          past' = past,
          aside' = if (isSame) aside.union(sure.gone) else aside,
          connections' = connections.setBy(who, old =>
            { ...old, doing: if (isSame) With else Without }),
        }
      }
    | _ => all { false, now' = now, still, connections' = connections }
  }

  /// `who` gives the lock back.
  action giveBack(who: str): bool = all {
    believes(who),
    not(connections.get(who).relies),
    now' = now,
    there' = there,
    held' = held.exclude(Set(me(who))),
    change' = change + 1,
    past' = past,
    aside' = aside,
    connections' = connections.setBy(who, old => { ...old, doing: Without }),
  }

  /// `who` begins a transaction with the lock.
  action begin(who: str): bool = all {
    believes(who),
    not(connections.get(who).relies),
    now' = now,
    still,
    connections' = connections.setBy(who, old => { ...old, relies: true }),
  }

  /// It comes to be committed, which it is if `who` still has the lock.
  action commit(who: str): bool = {
    val holds = me(who).in(held)
    all {
      connections.get(who).relies,
      now' = now,
      there' = there,
      held' = held,
      change' = change,
      past' = if (holds) past.union(against(who, held)) else past,
      aside' = aside,
      connections' = connections.setBy(who, old => { ...old, relies: false }),
    }
  }

  action step = any {
    tick,
    nondet who = Connections.oneOf()
    any {
      say(who),
      hear(who),
      learn(who),
      lose(who),
      look(who),
      ask(who),
      take(who),
      giveBack(who),
      begin(who),
      commit(who),
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/postgresql.md#locks
  //# hold across all nodes
  /// No two believe that they have what they cannot both have.
  val oneAtATime = tuples(Connections, Connections).forall(((one, other)) =>
    one != other and believes(one) and believes(other) implies
      not(excludes(me(one), me(other))))

  //= docs/postgresql.md#locks
  //# a transaction that it began while it held a lock is not committed
  /// No transaction that began with the lock went past somebody who had it.
  val nonePast = past == Set()

  /// Who believes that it has the lock does.
  val knownIsHeld = Connections.forall(who => believes(who) implies me(who).in(held))

  val safety = and { oneAtATime, nonePast, knownIsHeld }

  // Witnesses: states worth checking, each said not to be reached.
  val nobodyHadIt = Connections.forall(who => not(believes(who)))
  val nobodyShared = held.size() < 2
  // Random runs seldom come to these two, so a scenario does.
  val nobodyWasPutAside = aside == Set()
  val nobodyWasLate = Connections.forall(who =>
    connections.get(who).relies implies me(who).in(held))

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  /// `who` says that it is there and learns of it at once.
  run comes(who: str): bool = say(who).then(hear(who)).then(learn(who))

  run takes(who: str): bool = look(who).then(ask(who)).then(take(who))

  run waits(ticks: int): bool = ticks.reps(_ => tick)
}

/// Two who exclude each other, and two who share the lock.
module four {
  import locks(
    Connections = Set("one", "other", "reader", "second"),
    Sharing = Set("reader", "second"),
    Term = 2,
    Latest = 8,
    Rounds = 3
  ).*

  run oneHasItUntilItGivesItBackTest =
    init
      .then(comes("one")).then(comes("other"))
      .then(takes("one"))
      .expect(believes("one"))
      .then(look("other")).then(ask("other"))
      .expect(connections.get("other").doing == Without)
      .then(giveBack("one"))
      .then(takes("other"))
      .expect(believes("other") and safety)

  run someShareItTest =
    init
      .then(comes("reader")).then(comes("second")).then(comes("one"))
      .then(takes("reader")).then(takes("second"))
      .expect(believes("reader") and believes("second") and safety)
      .then(look("one")).then(ask("one"))
      .expect(connections.get("one").doing == Without)

  run ofTwoAtOnceOneTakesItTest =
    init
      .then(comes("one")).then(comes("other"))
      .then(look("one")).then(look("other"))
      .then(ask("one")).then(ask("other"))
      .then(take("one")).then(take("other"))
      .expect(believes("one") and not(believes("other")) and safety)

  /// The transaction of one who fell silent is not committed once another has
  /// the lock.
  run whoIsSilentLosesItTest =
    init
      .then(comes("one")).then(takes("one")).then(begin("one"))
      .then(waits(2))
      .expect(not(believes("one")))
      .then(comes("other")).then(takes("other"))
      .expect(believes("other") and not(nobodyWasLate) and not(nobodyWasPutAside))
      .then(commit("one"))
      .expect(safety)

  /// What was said long ago does not make it last from now on.
  run aTermBeginsAsItIsAskedForTest =
    init
      .then(say("one")).then(hear("one"))
      .then(waits(1))
      .then(learn("one")).then(takes("one"))
      .then(waits(1))
      .then(comes("other")).then(takes("other"))
      .expect(believes("other") and not(believes("one")) and safety)

  /// One who says too late that it is there does not come back.
  run whoIsGoneStaysGoneTest =
    init
      .then(comes("one")).then(takes("one"))
      .then(waits(1)).then(say("one"))
      .then(waits(1))
      .then(comes("other")).then(look("other")).then(ask("other"))
      .then(hear("one")).then(learn("one"))
      .then(take("other"))
      .expect(believes("other") and not(believes("one")) and safety)
}
