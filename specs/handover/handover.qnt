// -*- mode: Bluespec; -*-

/// A handover of a span of a shard's keys, with the partitions of the
/// graph that go with them, to another shard of the same space, which
/// already holds others, while both go on serving. It is one transaction
/// across shards (`specs/txn`), decided at the shard that gives the span
/// away: its part there says that the span is given and what it holds, its
/// part at the taker that the span is taken and that the taker staged what
/// it holds. Spanner moves a directory between Paxos groups alike: it
/// copies in the background, and moves what little changed since in one
/// transaction with the change of hands.
///
/// Whoever carries the span stages it at the taker, a piece at a time, as
/// it is read from the giver, which goes on taking writes; staging again
/// replaces only what changed. The giver then holds the span still, for a
/// while: it refuses writes and prepares nothing there, and serves reads.
/// The carrier stages the last changes, and prepares both parts. The hold
/// lapses by itself, and is there only so that writes do not outrun the
/// carrier: the giver prepares its part only if the span holds just what
/// the part says, and the taker only if what it staged is that.
///
/// The partitions of the graph that go with the span first go apart from
/// those that stay, in a graph of their own at the giver, which takes writes
/// meanwhile (`specs/halves`). Only then are there pieces of it to stage.
///
/// The model is at the level of one handover and the shards' states:
///
/// - Each shard applies commands in one order, so an action is atomic at
///   one shard.
/// - The span is every key, `1..MaxKey`, and each piece is one of them. A
///   value is the name of whoever wrote it. The giver holds other keys
///   too, which stay, and among them the primary key of the handover.
/// - Writers write and delete keys of the span at any time, at the shard
///   that holds it by then; a shard that does not refuses (`misrouted`).
/// - Another transaction across shards, `X`, is decided at key 1, where it
///   writes, and has a part on a third shard, which stays locked there
///   until someone asks the shard that holds key 1 how it was decided, or
///   has it aborted there. So what the giver decided goes with the span.
/// - The deadline passes at any time, once; a carrier that takes longer has
///   the taker expect the span longer first, which is not modelled. The
///   carrier may stop after any step; anyone settles the taker's part as
///   the giver decided, and the taker drops what was staged for nothing.
///
/// The properties: one shard at most holds the span; no write is lost,
/// whichever holds it, or while neither does, between the giver's commit
/// and the taker's; the span changes hands exactly if the giver committed;
/// and `X` is decided alike everywhere, whoever is asked.
module handovers {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// Who writes the keys.
  const Writers: Set[str]
  /// The highest key.
  const MaxKey: int

  pure val Keys: Set[int] = 1.to(MaxKey)
  /// The key where `X` writes and is decided.
  pure val Primary: int = 1

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// What a shard holds of the span: its values, and how `X` was decided
  /// there, `commit` or `abort`, or `""` while it was not.
  type Held = { values: int -> str, verdict: str }

  /// Everything there is:
  ///
  /// - `giver`, `taker`: what each holds of the span, nothing while it
  ///   does not hold the span itself.
  /// - `gives`, `takes`: how far each part came: `""`, `prepared`,
  ///   `committed` or `aborted`.
  /// - `still`: whether the giver holds the span still.
  /// - `staged`: what the taker staged.
  /// - `named`: what the parts say the span holds, and `drafted` whether
  ///   they were written.
  /// - `xHere`: whether `X`'s part is prepared at the giver, and `xThere`
  ///   how far its part on the third shard came: `""`, `prepared`,
  ///   `commit` or `abort`.
  /// - `latest`: ghost, each key's last value, as its writers left it.
  /// - `xCommitted`: ghost, whether `X` ever committed.
  /// - `lateCommit`: ghost, whether the giver committed past the deadline.
  type World = {
    giver: Held,
    taker: Held,
    gives: str,
    takes: str,
    still: bool,
    staged: Held,
    named: Held,
    drafted: bool,
    expired: bool,
    xHere: bool,
    xThere: str,
    latest: int -> str,
    xCommitted: bool,
    lateCommit: bool,
  }

  pure val Nothing: Held = { values: Map(), verdict: "" }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  var w: World
  /// What became of the last step.
  var outcome: str

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  /// `m` without key `k`.
  pure def without(m: int -> str, k: int): int -> str =
    m.keys().exclude(Set(k)).mapBy(other => m.get(other))

  /// `m` with key `k` as `from` has it.
  pure def copied(m: int -> str, from: int -> str, k: int): int -> str =
    if (from.keys().contains(k)) m.put(k, from.get(k)) else without(m, k)

  /// Whether the giver, or the taker, holds the span.
  def givers: bool = w.gives != "committed"
  def takers: bool = w.takes == "committed"

  /// Whether the giver takes no write to key `k`, nor any part there.
  def shut(k: int): bool =
    w.still or w.gives == "prepared" or (w.xHere and k == Primary)

  action become(after: World, why: str): bool = all {
    w' = after,
    outcome' = why,
  }

  action unchanged(why: str): bool = become(w, why)

  // ------------------------------------------------------------------
  // Writers
  // ------------------------------------------------------------------

  /// Key `k` becomes as `change` makes a map of values, at the shard that
  /// holds the span.
  action change(k: int, changed: (int -> str) => int -> str): bool =
    if (givers and shut(k)) unchanged("locked")
    else if (givers)
      become({
        ...w,
        giver: { ...w.giver, values: changed(w.giver.values) },
        latest: changed(w.latest),
      }, "written")
    else if (takers)
      become({
        ...w,
        taker: { ...w.taker, values: changed(w.taker.values) },
        latest: changed(w.latest),
      }, "written")
    else unchanged("misrouted")

  action write(who: str, k: int): bool = change(k, m => m.put(k, who))

  action erase(k: int): bool = change(k, m => without(m, k))

  // ------------------------------------------------------------------
  // The other transaction
  // ------------------------------------------------------------------

  /// `X` prepares its part on the third shard.
  action xPrepareThere: bool =
    if (w.xThere != "") unchanged("busy")
    else become({ ...w, xThere: "prepared" }, "prepared")

  /// `X` prepares its part at key 1, unless it was decided there.
  action xPrepareHere: bool =
    if (not(givers)) unchanged("misrouted")
    else if (shut(Primary) or w.giver.verdict != "") unchanged("locked")
    else become({ ...w, xHere: true }, "prepared")

  /// `X`'s coordinator commits it, both parts prepared, at the giver.
  action xCommit: bool =
    if (not(w.xHere) or w.xThere != "prepared") unchanged("busy")
    else
      become({
        ...w,
        giver: { values: w.giver.values.put(Primary, "X"), verdict: "commit" },
        latest: w.latest.put(Primary, "X"),
        xHere: false,
        xCommitted: true,
      }, "committed")

  /// Someone has `X` aborted where key 1 is, unless it was decided there:
  /// a shard that knows nothing of it records that it aborted.
  action xAbort: bool =
    if (givers)
      if (w.giver.verdict != "" or w.gives == "prepared") unchanged("decided")
      else become({ ...w, giver: { ...w.giver, verdict: "abort" }, xHere: false }, "aborted")
    else if (takers)
      if (w.taker.verdict != "") unchanged("decided")
      else become({ ...w, taker: { ...w.taker, verdict: "abort" } }, "aborted")
    else unchanged("misrouted")

  /// The third shard's part is settled as whoever holds key 1 says.
  action xSettle: bool = {
    val said = if (givers) w.giver.verdict else if (takers) w.taker.verdict else ""
    if (w.xThere != "prepared" or said == "") unchanged("undecided")
    else become({ ...w, xThere: said }, "settled")
  }

  // ------------------------------------------------------------------
  // The handover
  // ------------------------------------------------------------------

  /// The carrier stages key `k` at the taker, as the giver has it now, and
  /// what the giver decided.
  action stage(k: int): bool =
    if (not(givers) or w.takes != "") unchanged("busy")
    else
      become({
        ...w,
        staged: { values: copied(w.staged.values, w.giver.values, k), verdict: w.giver.verdict },
      }, "staged")

  /// The taker drops what was staged, once the deadline of its carrier
  /// passed, unless it prepared its part: whoever carries the span after
  /// that stages it anew.
  action drop: bool =
    if (w.takes != "" or not(w.expired)) unchanged("busy")
    else become({ ...w, staged: Nothing }, "swept")

  /// The giver holds the span still.
  action hold: bool =
    if (w.still or w.gives != "") unchanged("busy")
    else become({ ...w, still: true }, "still")

  /// The hold lapses.
  action lapse: bool =
    if (not(w.still)) unchanged("busy")
    else become({ ...w, still: false }, "lapsed")

  /// The carrier writes the parts, of the span as it is at the giver.
  action draft: bool =
    if (w.gives != "" or w.takes != "") unchanged("busy")
    else become({ ...w, named: w.giver, drafted: true }, "drafted")

  /// The giver prepares its part, if the span is as the part says and no
  /// other part prepared is in its way.
  action give: bool =
    if (not(w.drafted) or w.gives != "") unchanged("busy")
    else if (w.xHere) unchanged("locked")
    else if (w.giver != w.named) unchanged("changed")
    else become({ ...w, gives: "prepared", still: false }, "prepared")

  /// The taker prepares its part, if it staged what the part says.
  action take: bool =
    if (not(w.drafted) or w.takes != "") unchanged("busy")
    else if (w.staged != w.named) unchanged("missing")
    else become({ ...w, takes: "prepared" }, "prepared")

  /// The carrier commits at the giver, which takes it only before the
  /// deadline: from then on the giver holds nothing of the span.
  action commit: bool =
    if (w.gives != "prepared" or w.takes != "prepared") unchanged("busy")
    else if (w.expired) unchanged("late")
    else
      become({
        ...w,
        giver: Nothing,
        gives: "committed",
        lateCommit: w.lateCommit or w.expired,
      }, "committed")

  /// Someone has the handover aborted at the giver, unless it committed.
  action abort: bool =
    if (not(w.drafted) or Set("committed", "aborted").contains(w.gives)) unchanged("decided")
    else become({ ...w, gives: "aborted" }, "aborted")

  /// The taker's part is settled as the giver decided.
  action settle: bool =
    if (w.takes != "prepared") unchanged("busy")
    else if (w.gives == "committed")
      become({ ...w, taker: w.staged, takes: "committed", staged: Nothing }, "taken")
    else if (w.gives == "aborted")
      become({ ...w, takes: "aborted", staged: Nothing }, "dropped")
    else unchanged("undecided")

  /// The deadline passes.
  action expire: bool = become({ ...w, expired: true }, "expired")

  action init: bool = all {
    w' = {
      giver: Nothing,
      taker: Nothing,
      gives: "",
      takes: "",
      still: false,
      staged: Nothing,
      named: Nothing,
      drafted: false,
      expired: false,
      xHere: false,
      xThere: "",
      latest: Map(),
      xCommitted: false,
      lateCommit: false,
    },
    outcome' = "",
  }

  action step: bool = {
    nondet who = oneOf(Writers)
    nondet k = oneOf(Keys)
    any {
      write(who, k), erase(k),
      xPrepareThere, xPrepareHere, xCommit, xAbort, xSettle,
      stage(k), drop, hold, lapse, draft, give, take, commit, abort, settle, expire,
    }
  }

  // ------------------------------------------------------------------
  // Invariants
  // ------------------------------------------------------------------

  /// One shard at most holds the span, and holds it exactly as its writers
  /// left it; while neither does, the taker has it ready, just so.
  val kept: bool =
    if (givers) not(takers) and w.giver.values == w.latest
    else if (takers) w.taker.values == w.latest
    else w.takes == "prepared" and w.staged.values == w.latest

  /// The span is taken only if it was given, and dropped only if it was
  /// not.
  val whole: bool = and {
    w.takes == "committed" implies w.gives == "committed",
    w.takes == "aborted" implies w.gives == "aborted",
  }

  /// `X` is decided alike everywhere.
  val agreed: bool = and {
    w.xThere == "commit" implies w.xCommitted,
    w.xThere == "abort" implies not(w.xCommitted),
    takers implies (w.xCommitted iff w.taker.verdict == "commit"),
  }

  /// The giver commits only before the deadline.
  val inTime: bool = not(w.lateCommit)

  val safety: bool = kept and whole and agreed and inTime
}

/// Two writers, two keys.
module w2k2 {
  import handovers(Writers = Set("a", "b"), MaxKey = 2).*

  /// The span changes hands while it is written: what changed after it was
  /// staged is staged again, once the giver holds it still.
  run aSpanChangesHandsTest =
    init
      .then(write("a", 1))
      .then(stage(1))
      .then(stage(2))
      .then(write("b", 2))
      .then(all { assert(outcome == "written"), hold })
      .then(write("a", 2))
      .then(all { assert(outcome == "locked"), erase(1) })
      .then(all { assert(outcome == "locked"), draft })
      .then(take)
      .then(all { assert(outcome == "missing"), stage(2) })
      .then(give)
      .then(all { assert(outcome == "prepared"), commit })
      .then(all { assert(outcome == "busy"), take })
      .then(all { assert(outcome == "prepared"), settle })
      .then(all { assert(outcome == "undecided"), assert(safety), commit })
      .then(all { assert(outcome == "committed"), assert(safety), write("a", 1) })
      .then(all { assert(outcome == "misrouted"), settle })
      .then(all {
        assert(outcome == "taken"),
        assert(w.taker.values == Map(1 -> "a", 2 -> "b")),
        assert(safety),
        write("b", 1),
      })
      .then(all { assert(outcome == "written"), assert(safety), abort })
      .then(all { assert(outcome == "decided"), assert(safety), expire })

  /// Writes that go on past the hold stop the handover, and lose nothing.
  run aLapsedHoldIsNotGivenTest =
    init
      .then(write("a", 1))
      .then(hold)
      .then(stage(1))
      .then(draft)
      .then(lapse)
      .then(write("b", 1))
      .then(all { assert(outcome == "written"), give })
      .then(all { assert(outcome == "changed"), take })
      .then(all { assert(outcome == "prepared"), abort })
      .then(settle)
      .then(all {
        assert(outcome == "dropped"),
        assert(w.giver.values == Map(1 -> "b")),
        assert(w.taker == Nothing),
        assert(safety),
        expire,
      })

  /// Past the deadline the giver takes no commit, and once someone has the
  /// handover aborted there, both shards go on as before.
  run aCarrierGoneLeavesTheSpanTest =
    init
      .then(write("a", 2))
      .then(stage(2))
      .then(draft)
      .then(give)
      .then(take)
      .then(expire)
      .then(commit)
      .then(all { assert(outcome == "late"), write("b", 2) })
      .then(all { assert(outcome == "locked"), abort })
      .then(all { assert(outcome == "aborted"), settle })
      .then(all { assert(outcome == "dropped"), write("b", 2) })
      .then(all {
        assert(outcome == "written"),
        assert(w.giver.values == Map(2 -> "b")),
        assert(safety),
        expire,
      })

  /// What a carrier left is dropped past its deadline, but not under a part
  /// prepared of it.
  run whatIsLeftIsDroppedTest =
    init
      .then(write("a", 1))
      .then(stage(1))
      .then(drop)
      .then(all { assert(outcome == "busy"), expire })
      .then(drop)
      .then(all { assert(outcome == "swept"), assert(w.staged == Nothing), draft })
      .then(take)
      .then(all { assert(outcome == "missing"), stage(1) })
      .then(take)
      .then(all { assert(outcome == "prepared"), drop })
      .then(all { assert(outcome == "busy"), assert(safety), give })

  /// The third shard asks the taker how a transaction decided at the giver
  /// came out.
  run aDecisionGoesWithItsKeyTest =
    init
      .then(xPrepareThere)
      .then(xPrepareHere)
      .then(all { assert(outcome == "prepared"), draft })
      .then(give)
      .then(all { assert(outcome == "locked"), xCommit })
      .then(all { assert(outcome == "committed"), draft })
      .then(stage(1))
      .then(give)
      .then(take)
      .then(commit)
      .then(xSettle)
      .then(all { assert(outcome == "undecided"), settle })
      .then(xAbort)
      .then(all { assert(outcome == "decided"), xSettle })
      .then(all {
        assert(w.xThere == "commit"),
        assert(w.taker.values == Map(1 -> "X")),
        assert(safety),
        expire,
      })
}
