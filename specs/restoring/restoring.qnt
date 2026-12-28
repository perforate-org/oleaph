// -*- mode: Bluespec; -*-

/// A shared shard starts again from an archive, as another shard, and the
/// directory leads its spaces there.
///
/// The new shard is the old one as it was at some moment: it holds what that held
/// then, and ran the errands that it had run. The directory went on since. So
/// what the new shard holds of a space may be all there is, or older than what
/// another shard holds, or nothing. A quorum of the directory's operators says
/// which shard goes on from which (`replace`), since the old one can prove
/// nothing any more. The rest rests on proofs, one space at a time (`adopt`).
///
/// - A space that stayed on the old shard since the moment is led to the new
///   one. What was written after the moment is lost, and nothing else.
/// - One that was opened after it is opened again.
/// - One that came after it is lost: the shard that gave it may have erased its
///   copy by then. Its owner has it erased. It is never opened again, empty, for them.
/// - One that was leaving goes on to where it was to go, from the new shard.
///   It may have arrived without the directory knowing. So the taker is first
///   told to take it from the new shard alone, and proves whether it had it by
///   then: only if not is anyone led to the new shard.
/// - One that was coming goes on to the new shard.
///   A space may have left, come back and be leaving again, all since the moment:
///   then what the new shard has of it is older than what came back. It gives that
///   to nobody, and the space is lost unless the taker has it.
/// - One that is elsewhere, or erased, may still lie on the new shard: whoever
///   sees it there has it erased. Until then nobody is led to that copy, and a
///   shard that is to expect a space drops an older copy first.
///
/// The old shard may still run, cut off or in the hands of whoever broke it. It
/// asks nothing of the directory any more, but goes on taking writes from those who
/// were led there before. Shard 1 is the old one, and `Heir` goes on from it.
///
/// Left out: who may ask for a move or to erase (`specs/tenants`), how a space's
/// contents go over while it is written to (`specs/leaving`), and that a quorum
/// of operators checked the state (`oleaph rewind`, and the hash they sign).
module restoring {
  const MostSpaces: int
  const MostMoves: int
  const MostWrites: int

  pure val Old = 1
  pure val Other = 2
  pure val Heir = 3
  pure val Shards = Set(Old, Other, Heir)

  /// What a shard has of a space: it is `here` since the move `serial`, or was
  /// `given` by it to `other`, or is `awaited` by it from `other`.
  type Record = { kind: str, serial: int, other: int, data: Set[int] }
  /// What a shard holds, and how many errands it ran.
  type Shard = { holds: int -> Record, ran: int }
  type Errand = { kind: str, number: int, serial: int, other: int }
  /// Where the directory has a space: `open`, `moving` to `to`, `asking`
  /// `to` whether it arrived there, `erasing`, `lost` or `gone`. `opened`,
  /// `expected` and `place` are places of errands; `behind` is the shard that is
  /// to erase a copy, 0 if none, and the place of that errand. Of one that is
  /// `asking`, `has` says whether the new shard has it to give.
  type Entry = {
    stage: str, shard: int, opened: int, serial: int, to: int, expected: int, place: int,
    behind: { shard: int, place: int }, has: bool,
  }

  var directory: int -> Entry
  var errands: int -> List[Errand]
  var moves: int
  var shards: int -> Shard
  /// What anyone may prove was given.
  var copies: Set[{ number: int, serial: int, giver: int, to: int, data: Set[int] }]
  /// The old shard at each moment the archive shows, with how many writes were
  /// taken by then.
  var past: Set[{ shard: Shard, writes: int }]
  /// Whether the new shard goes on from the old, and how many errands it had
  /// run at the moment, and what it held.
  var heir: { started: bool, ran: int, first: Shard }
  /// The shards that the directory ever led the owner of a space to.
  var led: int -> Set[int]
  /// Ghost: the writes taken: of which space, by which shard.
  var taken: List[{ number: int, shard: int }]
  /// Ghost: how many writes were taken by the moment.
  var kept: int

  pure val Nowhere = { shard: 0, place: 0 }
  pure def without(m: int -> a, key: int): int -> a =
    m.keys().exclude(Set(key)).mapBy(k => m.get(k))
  pure def asked(lists: int -> List[Errand], s: int, e: Errand): int -> List[Errand] =
    lists.setBy(s, list => list.append(e))
  pure def errand(kind: str, number: int, serial: int, other: int): Errand =
    { kind: kind, number: number, serial: serial, other: other }

  /// Whether the directory still has `entry` on the old shard, or on its way
  /// there, though another goes on from it.
  def isBehind(entry: Entry): bool = and {
    heir.started,
    entry.stage != "gone",
    or {
      entry.shard == Old,
      entry.stage == "moving" and entry.to == Old,
      entry.behind.shard == Old,
    },
  }

  def isUsable(s: int): bool = if (heir.started) s != Old else s != Heir

  action init = all {
    directory' = Map(),
    errands' = Shards.mapBy(_ => List()),
    moves' = 0,
    shards' = Shards.mapBy(_ => { holds: Map(), ran: 0 }),
    copies' = Set(),
    past' = Set({ shard: { holds: Map(), ran: 0 }, writes: 0 }),
    heir' = { started: false, ran: 0, first: { holds: Map(), ran: 0 } },
    led' = Map(),
    taken' = List(),
    kept' = 0,
  }

  /// The directory as it is but for the space `number`, which is `entry` now,
  /// and `lists` of errands.
  action lists(number: int, entry: Entry, asks: int -> List[Errand]): bool = all {
    directory' = directory.put(number, entry),
    errands' = asks,
    led' = if (entry.stage == "open" or entry.stage == "moving")
      led.put(number, (if (led.keys().contains(number)) led.get(number) else Set()).union(Set(entry.shard)))
    else led,
  }

  action still = all {
    moves' = moves, shards' = shards, copies' = copies, past' = past, heir' = heir,
    taken' = taken, kept' = kept,
  }

  action idle = all { directory' = directory, errands' = errands, led' = led }

  // ------------------------------------------------------------------
  // The directory, as in `specs/tenants`
  // ------------------------------------------------------------------

  action open(s: int): bool =
    val number = directory.keys().size() + 1
    all {
      number <= MostSpaces,
      isUsable(s),
      lists(number, {
        stage: "open", shard: s, opened: errands.get(s).length(), serial: 0, to: 0, expected: 0,
        place: 0, behind: Nowhere, has: false,
      }, errands.asked(s, errand("open", number, 0, 0))),
      still,
    }

  action move(number: int, taker: int): bool =
    val entry = directory.get(number)
    val serial = moves + 1
    all {
      serial <= MostMoves,
      isUsable(taker),
      not(isBehind(entry)),
      entry.stage == "open",
      entry.shard != taker,
      entry.behind == Nowhere,
      lists(number, {
        ...entry, stage: "moving", serial: serial, to: taker, expected: errands.get(taker).length(),
      }, errands.asked(entry.shard, errand("give", number, serial, taker))
        .asked(taker, errand("expect", number, serial, entry.shard))),
      moves' = serial,
      shards' = shards, copies' = copies, past' = past, heir' = heir, taken' = taken, kept' = kept,
    }

  action erase(number: int): bool =
    val entry = directory.get(number)
    all {
      not(isBehind(entry)),
      Set("open", "lost").contains(entry.stage),
      lists(number, { ...entry, stage: "erasing", place: errands.get(entry.shard).length() },
        errands.asked(entry.shard, errand("erase", number, 0, 0))),
      still,
    }

  /// Whether shard `s` has the space `number` since the move `serial`.
  def isHere(s: int, number: int, serial: int): bool =
    val holds = shards.get(s).holds
    and {
      holds.keys().contains(number),
      holds.get(number).kind == "here",
      holds.get(number).serial == serial,
    }

  action learn(number: int): bool =
    val entry = directory.get(number)
    all {
      not(isBehind(entry)),
      if (entry.behind != Nowhere) all {
        shards.get(entry.behind.shard).ran > entry.behind.place,
        lists(number, { ...entry, behind: Nowhere }, errands),
      } else if (entry.stage == "moving") all {
        isHere(entry.to, number, entry.serial),
        lists(number, {
          ...entry, stage: "open", shard: entry.to, opened: entry.expected,
          behind: { shard: entry.shard, place: errands.get(entry.shard).length() },
        }, errands.asked(entry.shard, errand("erase", number, 0, 0))),
      } else all {
        entry.stage == "erasing",
        shards.get(entry.shard).ran > entry.place,
        lists(number, { ...entry, stage: "gone" }, errands),
      },
      still,
    }

  // ------------------------------------------------------------------
  // The shards
  // ------------------------------------------------------------------

  /// Shard `h` once it ran `e`.
  pure def after(h: Shard, e: Errand): Shard =
    val n = e.number
    val has = h.holds.keys().contains(n)
    val holds =
      if (e.kind == "erase") h.holds.without(n)
      else if (e.kind == "open")
        if (has) h.holds else h.holds.put(n, { kind: "here", serial: 0, other: 0, data: Set() })
      else if (e.kind == "give")
        if (not(has)) h.holds
        else
          val mine = h.holds.get(n)
          if (mine.kind == "here" and mine.serial < e.serial or mine.kind == "given" and mine.serial == e.serial)
            h.holds.put(n, { ...mine, kind: "given", serial: e.serial, other: e.other })
          else h.holds
      else
        val awaited = { kind: "awaited", serial: e.serial, other: e.other, data: Set() }
        if (not(has)) h.holds.put(n, awaited)
        else
          val mine = h.holds.get(n)
          if (mine.serial < e.serial or mine.kind == "awaited" and mine.serial == e.serial)
            h.holds.put(n, awaited)
          else h.holds
    { holds: holds, ran: h.ran + 1 }

  action runs(s: int): bool =
    val list = errands.get(s)
    val h = shards.get(s)
    all {
      s == Heir implies heir.started,
      h.ran < list.length(),
      val e = list[h.ran]
      val done = after(h, e)
      all {
        shards' = shards.set(s, done),
        copies' = if (e.kind == "give" and done.holds.keys().contains(e.number)
            and done.holds.get(e.number).kind == "given")
          val mine = done.holds.get(e.number)
          copies.union(Set({
            number: e.number, serial: mine.serial, giver: s, to: mine.other, data: mine.data,
          }))
        else copies,
      },
      idle, moves' = moves, past' = past, heir' = heir, taken' = taken, kept' = kept,
    }

  /// A space that `s` awaits comes, as its giver gave it.
  action land(s: int, number: int): bool =
    val h = shards.get(s)
    all {
      h.holds.keys().contains(number),
      h.holds.get(number).kind == "awaited",
      val mine = h.holds.get(number)
      val sources = copies.filter(c =>
        c.number == number and c.serial == mine.serial and c.giver == mine.other and c.to == s)
      all {
        sources != Set(),
        nondet source = sources.oneOf()
        shards' = shards.set(s, {
          ...h, holds: h.holds.put(number, { ...mine, kind: "here", other: 0, data: source.data }),
        }),
      },
      idle, moves' = moves, copies' = copies, past' = past, heir' = heir, taken' = taken, kept' = kept,
    }

  /// The owner of a space writes to a shard the directory led them to.
  action write(s: int, number: int): bool =
    val h = shards.get(s)
    all {
      taken.length() < MostWrites,
      led.get(number).contains(s),
      h.holds.keys().contains(number),
      h.holds.get(number).kind == "here",
      shards' = shards.set(s, {
        ...h, holds: h.holds.setBy(number, r => { ...r, data: r.data.union(Set(taken.length())) }),
      }),
      taken' = taken.append({ number: number, shard: s }),
      idle, moves' = moves, copies' = copies, past' = past, heir' = heir, kept' = kept,
    }

  /// The archive keeps the old shard as it is.
  action archive: bool = all {
    not(heir.started),
    past.size() < 3,
    past' = past.union(Set({ shard: shards.get(Old), writes: taken.length() })),
    idle, moves' = moves, shards' = shards, copies' = copies, heir' = heir, taken' = taken, kept' = kept,
  }

  // ------------------------------------------------------------------
  // Another shard goes on
  // ------------------------------------------------------------------

  /// The operators of the directory say that the new shard goes on from the old as
  /// it was at a moment.
  action goesOn(moment: { shard: Shard, writes: int }): bool = all {
    not(heir.started),
    shards' = shards.set(Heir, moment.shard),
    // Its errands go on from those it ran.
    errands' = errands.set(Heir, errands.get(Old).slice(0, moment.shard.ran)),
    heir' = { started: true, ran: moment.shard.ran, first: moment.shard },
    kept' = moment.writes,
    directory' = directory, led' = led,
    moves' = moves, copies' = copies, past' = past, taken' = taken,
  }

  action replace: bool =
    nondet moment = past.oneOf()
    goesOn(moment)

  /// The directory leads the space `number` from the old shard to the new, on a
  /// proof `mine` of what the new one has of it. That may be of any time since
  /// the new one began: nothing was asked of it about this space yet.
  action adoptOn(number: int, mine: Record): bool =
    val entry = directory.get(number)
    val ran = heir.ran
    val end = errands.get(Heir).length()
    // Whether the new shard went through what brought the space to where it is.
    val isNow = entry.opened < ran
    all {
      isBehind(entry),
      if (entry.behind.shard == Old)
        // Only a copy was to be erased there.
        if (mine.kind == "none") lists(number, { ...entry, behind: Nowhere }, errands)
        else lists(number, { ...entry, behind: { shard: Heir, place: end } },
          errands.asked(Heir, errand("erase", number, 0, 0)))
      else if (entry.shard != Old)
        // It was coming. The new shard may have it, or expect it already.
        if (mine.kind == "here" and mine.serial == entry.serial) lists(number, {
          ...entry, stage: "open", shard: Heir, opened: entry.expected,
          behind: { shard: entry.shard, place: errands.get(entry.shard).length() },
        }, errands.asked(entry.shard, errand("erase", number, 0, 0)))
        else
          val known = entry.expected < ran
          val told = errands.asked(entry.shard, errand("give", number, entry.serial, Heir))
          lists(number, { ...entry, to: Heir, expected: if (known) entry.expected else end },
            if (known) told
            else told.asked(Heir, errand("expect", number, entry.serial, entry.shard)))
      else if (entry.stage == "erasing")
        lists(number, { ...entry, shard: Heir, place: end },
          errands.asked(Heir, errand("erase", number, 0, 0)))
      else if (entry.stage == "moving")
        // It was leaving: the taker says whether it has it.
        val has = isNow and Set("here", "given").contains(mine.kind)
        val told = errands.asked(entry.to, errand("expect", number, entry.serial, Heir))
        lists(number, {
          ...entry, stage: "asking", shard: Heir, has: has, opened: if (has) entry.opened else end,
        }, if (has) told else told.asked(Heir, errand("erase", number, 0, 0)))
      else if (isNow and mine.kind == "here") lists(number, { ...entry, shard: Heir }, errands)
      else if (isNow or errands.get(Old)[entry.opened].kind == "expect")
        lists(number, { ...entry, stage: "lost", shard: Heir, opened: end },
          errands.asked(Heir, errand("erase", number, 0, 0)))
      else lists(number, { ...entry, shard: Heir, opened: end },
        errands.asked(Heir, errand("open", number, 0, 0))),
      still,
    }

  pure def recordOf(h: Shard, number: int): Record =
    if (h.holds.keys().contains(number)) h.holds.get(number)
    else { kind: "none", serial: 0, other: 0, data: Set() }

  action adopt(number: int): bool = all {
    heir.started,
    nondet h = Set(heir.first, shards.get(Heir)).oneOf()
    adoptOn(number, recordOf(h, number)),
  }

  /// The taker of a space that was leaving shows whether it has it.
  action answered(number: int): bool =
    val entry = directory.get(number)
    val theirs = recordOf(shards.get(entry.to), number)
    // Whatever the new shard has of it is not needed: it was told so, if it
    // has nothing to give.
    val without = if (entry.has) errands.asked(Heir, errand("erase", number, 0, 0)) else errands
    val left = {
      shard: Heir, place: if (entry.has) errands.get(Heir).length() else entry.opened,
    }
    all {
      entry.stage == "asking",
      theirs.serial == entry.serial,
      if (theirs.kind == "here") lists(number, {
        ...entry, stage: "open", shard: entry.to, opened: entry.expected, behind: left,
      }, without)
      else all {
        theirs.kind == "awaited",
        theirs.other == Heir,
        if (entry.has) lists(number, { ...entry, stage: "moving" },
          errands.asked(Heir, errand("give", number, entry.serial, entry.to)))
        else lists(number, {
          ...entry, stage: "lost", shard: entry.to, opened: entry.expected, behind: left,
        }, without),
      },
      still,
    }

  /// The new shard shows that it holds a space that is not to be there.
  action clear(number: int): bool =
    val entry = directory.get(number)
    all {
      heir.started,
      shards.get(Heir).holds.keys().contains(number),
      // An older proof does not ask it again.
      shards.get(Heir).ran == errands.get(Heir).length(),
      not(isBehind(entry)),
      entry.stage == "gone" or and {
        entry.shard != Heir,
        entry.stage == "moving" implies entry.to != Heir,
        entry.behind.shard != Heir,
      },
      errands' = errands.asked(Heir, errand("erase", number, 0, 0)),
      directory' = directory, led' = led, still,
    }

  action step = any {
    nondet s = Shards.oneOf() open(s),
    all { directory.keys() != Set(),
      nondet number = directory.keys().oneOf()
      nondet s = Shards.oneOf()
      any {
        move(number, s), erase(number), learn(number), land(s, number), write(s, number),
        adopt(number), answered(number), clear(number),
      },
    },
    nondet s = Shards.oneOf() runs(s),
    archive,
    replace,
  }

  // ------------------------------------------------------------------
  // What holds
  // ------------------------------------------------------------------

  /// Whether the write `id` may be lost: the old shard took it after the moment.
  def isLate(id: int): bool = heir.started and taken[id].shard == Old and id >= kept

  /// Whether the shard the directory names has the space as it is to.
  def isThere(number: int): bool =
    val entry = directory.get(number)
    and {
      entry.stage == "open",
      not(isBehind(entry)),
      shards.get(entry.shard).ran > entry.opened,
    }

  //= docs/backup.md#replace-a-shared-shard
  //# A space that was on shard 91 is as it was at the moment you chose. What
  //# was written later is lost.
  /// Where the directory says that a space is, it is with every write that was
  /// taken, but those the old shard took after the moment.
  val whole = directory.keys().forall(n => isThere(n) implies {
    val holds = shards.get(directory.get(n).shard).holds
    and {
      holds.keys().contains(n),
      holds.get(n).kind == "here",
      taken.indices().forall(id =>
        taken[id].number == n and not(isLate(id)) implies holds.get(n).data.contains(id)),
    }
  })

  /// No two shards take writes to a space, but for the old one.
  val single = directory.keys().forall(n =>
    led.get(n).filter(s => (heir.started implies s != Old) and shards.get(s).holds.keys().contains(n)
      and shards.get(s).holds.get(n).kind == "here").size() <= 1)

  /// Only a space that came to the old shard after the moment, or was on its way, is lost.
  val losses = directory.keys().forall(n =>
    directory.get(n).stage == "lost" implies heir.started)

  /// Nothing is left on any shard but the old of a space that is gone, once the
  /// new shard was cleared of strays.
  val gone = directory.keys().forall(n => directory.get(n).stage == "gone" implies
    not(shards.get(Other).holds.keys().contains(n)))

  /// Nothing waits for ever: once every shard but the old ran its errands and
  /// the directory led all from the old one, a space is where it is to be,
  /// or is coming there.
  val settles = and {
    heir.started,
    directory.keys().forall(n => not(isBehind(directory.get(n)))),
    Set(Other, Heir).forall(s => shards.get(s).ran == errands.get(s).length()),
  } implies directory.keys().forall(n => {
    val entry = directory.get(n)
    val s = if (entry.stage == "moving") entry.to else entry.shard
    val holds = shards.get(s).holds
    (entry.stage == "open" or entry.stage == "moving") implies and {
      holds.keys().contains(n),
      or {
        holds.get(n).kind == "here",
        copies.exists(c => c.number == n and c.serial == holds.get(n).serial
          and c.giver == holds.get(n).other and c.to == s),
      },
    }
  })

  val safety = whole and single and losses and gone and settles

  // Whether some run gets there: each is to be broken.
  val neverLed = not(heir.started and directory.keys().exists(n =>
    directory.get(n).stage == "open" and directory.get(n).shard == Heir))
  val neverLost = directory.keys().forall(n => directory.get(n).stage != "lost")
  val neverReturns = directory.keys().forall(n =>
    not(directory.get(n).stage == "open" and directory.get(n).shard == Heir and isHere(Heir, n, 3)))

  // ------------------------------------------------------------------
  // Scenarios
  // ------------------------------------------------------------------

  /// The new shard goes on from the old as it was once it ran `ran` errands.
  action goesOnFrom(ran: int): bool =
    nondet moment = past.filter(p => p.shard.ran == ran).oneOf()
    goesOn(moment)

  /// Space 1 on shard `s`, written to once.
  action opened(s: int): bool = init.then(open(s)).then(runs(s)).then(write(s, 1))

  def stands(stage: str, s: int): bool = directory.get(1).stage == stage and directory.get(1).shard == s
  def holds(s: int, ids: Set[int]): bool = shards.get(s).holds.get(1).data == ids

  run aSpaceThatStayedTest =
    opened(Old).then(archive).then(write(Old, 1)).then(goesOnFrom(1))
      .then(adopt(1)).then(write(Heir, 1))
      .expect(safety and stands("open", Heir) and holds(Heir, Set(0, 2)))

  run aSpaceOpenedSinceTest =
    opened(Old).then(goesOnFrom(0)).then(adopt(1)).then(runs(Heir)).then(write(Heir, 1))
      .expect(safety and stands("open", Heir) and holds(Heir, Set(1)))

  /// Space 1 arrives at the old shard, and its giver erases its copy.
  action arrives: bool =
    runs(Old).then(land(Old, 1)).then(learn(1)).then(runs(Other)).then(learn(1))

  run aSpaceThatCameSinceTest =
    opened(Other).then(move(1, Old)).then(runs(Other)).then(arrives)
      .then(goesOnFrom(0)).then(adopt(1)).expect(safety and stands("lost", Heir))
      .then(erase(1)).then(runs(Heir)).then(runs(Heir)).then(learn(1)).expect(safety and stands("gone", Heir))

  run aSpaceOnItsWayAtTheMomentTest =
    opened(Other).then(move(1, Old)).then(runs(Other)).then(runs(Old)).then(archive)
      .then(land(Old, 1)).then(learn(1)).then(runs(Other)).then(learn(1))
      .then(goesOnFrom(1)).then(adopt(1))
      .expect(safety and stands("lost", Heir))

  /// Space 1 leaves the old shard, which the archive shows before.
  action leaves: bool =
    opened(Old).then(archive).then(write(Old, 1)).then(move(1, Other)).then(runs(Old)).then(runs(Other))

  run aSpaceThatWasLeavingTest =
    leaves.then(goesOnFrom(1)).then(adopt(1)).then(runs(Other)).then(answered(1)).then(write(Heir, 1))
      .then(runs(Heir)).then(land(Other, 1)).then(learn(1))
      .expect(safety and stands("open", Other) and holds(Other, Set(0, 2)))

  run aSpaceThatHadLeftTest =
    leaves.then(land(Other, 1)).then(goesOnFrom(1)).then(adopt(1)).then(runs(Other)).then(answered(1))
      .then(write(Other, 1))
      .expect(safety and stands("open", Other) and holds(Other, Set(0, 1, 2)))
      // The new shard erased the older copy by the time it is to come back.
      .then(runs(Heir)).then(learn(1)).then(move(1, Heir)).then(runs(Other)).then(runs(Heir)).then(land(Heir, 1))
      .then(learn(1)).expect(safety and holds(Heir, Set(0, 1, 2)))

  run anOldCopyIsErasedTest =
    leaves.then(land(Other, 1)).then(goesOnFrom(1)).then(adopt(1)).then(runs(Other))
      .then(answered(1)).then(runs(Heir)).then(learn(1))
      .expect(safety and stands("open", Other) and not(shards.get(Heir).holds.keys().contains(1)))

  /// Space 1, on the old shard since the archive shows it there, leaves and comes
  /// back with what was written elsewhere, and is to leave again.
  action returns: bool =
    leaves.then(land(Other, 1)).then(learn(1)).then(runs(Old)).then(learn(1)).then(write(Other, 1))
      .then(move(1, Old)).then(runs(Other)).then(arrives).then(move(1, Other))

  run aSpaceThatReturnedSinceTest =
    returns.then(goesOnFrom(1)).then(adopt(1)).then(runs(Other)).then(runs(Other)).then(answered(1))
      .expect(safety and stands("lost", Other)).then(runs(Heir)).then(learn(1))
      .expect(not(shards.get(Heir).holds.keys().contains(1)))

  run aSpaceThatCameAndIsLeavingTest =
    opened(Other).then(move(1, Old)).then(runs(Other)).then(runs(Old)).then(archive)
      .then(land(Old, 1)).then(learn(1)).then(runs(Other)).then(learn(1)).then(move(1, Other))
      .then(goesOnFrom(1)).then(adopt(1)).then(runs(Other)).then(runs(Other)).then(answered(1))
      .expect(safety and stands("lost", Other))

  run aSpaceThatIsComingBackTest =
    leaves.then(land(Other, 1)).then(learn(1)).then(runs(Old)).then(learn(1)).then(write(Other, 1))
      .then(move(1, Old)).then(goesOnFrom(1)).then(adopt(1)).then(runs(Heir)).then(runs(Other))
      .then(runs(Other)).then(land(Heir, 1)).then(learn(1))
      .expect(safety and stands("open", Heir) and holds(Heir, Set(0, 1, 2)))

  run aSpaceGoneSinceIsClearedTest =
    opened(Old).then(archive).then(erase(1)).then(runs(Old)).then(learn(1)).then(goesOnFrom(1))
      .then(clear(1)).then(runs(Heir))
      .expect(safety and not(shards.get(Heir).holds.keys().contains(1)))

  run aSpaceThatHadComeTest =
    opened(Other).then(move(1, Old)).then(runs(Other)).then(runs(Old)).then(land(Old, 1))
      .then(archive).then(goesOnFrom(1)).then(adopt(1)).then(write(Heir, 1)).then(runs(Other)).then(learn(1))
      .expect(safety and stands("open", Heir) and holds(Heir, Set(0, 1)))

  run aSpaceThatWasComingTest =
    opened(Other).then(move(1, Old)).then(runs(Other)).then(goesOnFrom(0)).then(adopt(1))
      .then(runs(Heir)).then(runs(Other)).then(land(Heir, 1)).then(learn(1)).then(write(Heir, 1))
      .expect(safety and stands("open", Heir) and holds(Heir, Set(0, 1)))

  run aSpaceThatWasExpectedTest =
    opened(Other).then(move(1, Old)).then(runs(Other)).then(runs(Old)).then(archive)
      .then(land(Old, 1)).then(goesOnFrom(1)).then(adopt(1))
      .then(runs(Other)).expect(settles).then(land(Heir, 1)).then(learn(1))
      .expect(safety and stands("open", Heir) and holds(Heir, Set(0)))

  run aSpaceBeingErasedTest =
    opened(Old).then(archive).then(erase(1)).then(goesOnFrom(1)).then(adopt(1))
      .then(runs(Heir)).then(learn(1))
      .expect(safety and stands("gone", Heir) and not(shards.get(Heir).holds.keys().contains(1)))

  run aCopyLeftBehindTest =
    leaves.then(land(Other, 1)).then(learn(1)).then(goesOnFrom(1))
      .then(adopt(1)).then(runs(Heir)).then(learn(1)).then(move(1, Heir)).expect(safety and stands("moving", Other))

  // What is refused; the scenarios above show that all before the last step is not.

  run notMovedBeforeItIsLedTest =
    opened(Old).then(archive).then(write(Old, 1)).then(goesOnFrom(1)).then(move(1, Other)).fail()

  run notLearnedOfTheOldTest =
    opened(Other).then(move(1, Old)).then(runs(Other)).then(runs(Old)).then(archive)
      .then(land(Old, 1)).then(goesOnFrom(1)).then(learn(1)).fail()

  run notWrittenToBeforeTheTakerAnswersTest =
    leaves.then(goesOnFrom(1)).then(adopt(1)).then(write(Heir, 1)).fail()

  run notAnsweredBeforeItIsAskedTest =
    leaves.then(goesOnFrom(1)).then(adopt(1)).then(answered(1)).fail()

  run notClearedBeforeTheTakerAnswersTest =
    leaves.then(goesOnFrom(1)).then(adopt(1)).then(clear(1)).fail()

  run notClearedOnceItIsToComeTest =
    leaves.then(land(Other, 1)).then(goesOnFrom(1)).then(adopt(1)).then(runs(Other)).then(answered(1))
      .then(runs(Heir)).then(learn(1)).then(move(1, Heir)).then(runs(Heir)).then(clear(1)).fail()

  run notClearedTwiceTest =
    opened(Old).then(archive).then(erase(1)).then(runs(Old)).then(learn(1)).then(goesOnFrom(1))
      .then(clear(1)).then(clear(1)).fail()

  run notGoneBeforeItIsErasedTest =
    opened(Old).then(archive).then(erase(1)).then(goesOnFrom(1)).then(adopt(1)).then(learn(1)).fail()
}

module m3 {
  import restoring(MostSpaces = 2, MostMoves = 3, MostWrites = 4).*
}
