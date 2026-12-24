// -*- mode: Bluespec; -*-

/// Many namespaces on one shard: how one is opened, written to within its
/// share, moved to another shard or to one of its own, and erased, while
/// its neighbours on the shard go on. Of it, the code has how a namespace's
/// keys lie on the shard (`oleaph_bft::Tenant`) and that only its
/// writers write to it, and only to it (`oleaph_bft::Shared`), how the
/// directory opens one and asks for it to be erased
/// (`oleaph_meta::tenants::Tenants`), and how a shard runs the errands for
/// that (`oleaph_bft::Errand`), on a proof that the directory asks it;
/// the rest is a design. The code erases one in as many steps as its keys
/// need, and no one writes to it after the first. The directory forgets it,
/// and its name, on a proof of how many errands the shard ran.
///
/// A namespace is known by a number, which its keys start with on the shard
/// that holds it. Its record is part of the shard's state and goes where
/// its keys go: who may write, what is left of its share, and how much it
/// was written to, which it is billed by.
///
/// The directory says which shard holds which namespace. It is a sequence
/// of its own, apart from the registry (`specs/registry`), which would
/// otherwise take a change for every namespace. It tells each shard what to
/// do in a list of errands, which the shard runs in order, one after
/// another, each once: a shard keeps one number, how many it ran, and
/// needs to remember neither the namespaces it opened nor the ones it
/// erased.
///
/// - Opened: the directory gives the namespace a number none had before.
/// - Moved: the directory asks the shard that holds the namespace to give
///   it, and the other to expect it. The giver decides, as in
///   `specs/convey`: it gives the namespace away, or it declines. Until the
///   directory learns which, by a proof of the giver's state, it asks
///   nothing more of the namespace.
/// - Carved out: the giver splits, and the namespace is the only one of a
///   new shard on the same nodes. No other is ever placed there.
/// - Erased: the shard drops the namespace's keys and record. The directory
///   says it is gone once no shard holds any of it, nor a copy to give.
///
/// A write is signed for one shard and one namespace, and the shard keeps
/// a receipt of each it took, so that a faulty member cannot have it apply
/// twice, or elsewhere. The receipts stay with the shard when the namespace
/// leaves: it may come back while the write could still apply.
///
/// Each namespace has a share of the writes a shard takes between two ticks
/// of its clock. What it writes past that comes out of one allowance for
/// all, so that a busy one uses what is idle and leaves the others their
/// shares. The rule is part of the state: every replica refuses the same
/// writes, whoever made the block. It counts writes, not what running them
/// costs, so it can be judged in the order of the block before any of them
/// runs, and the writes then run side by side; what a namespace used may
/// be added to its record once for all the writes of a block.
///
/// The model is at the level of whole commands:
///
/// - Each shard, and the directory, applies commands in one order, so an
///   action is atomic at one of them. Proofs are of the newest state; what
///   is read off one stays so.
/// - Anyone may send a write signed by anyone for any shard and namespace,
///   as a client with a stale directory does, and claim it is another's. A
///   write once sent may be put in a block of any shard, for any
///   namespace, any number of times.
/// - The contents move in one step: `specs/handover` checks how they are
///   copied while writes go on. A copy given lasts until the taker has it.
/// - Receipts are never forgotten here. In the code they are once the write
///   they are of expired.
module tenancies {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// Who owns namespaces, and what these may be called.
  const Owners: Set[str]
  const Names: Set[str]
  /// The highest key of a namespace, which start at 1.
  const MaxKey: int
  /// The shards many namespaces share: `1..Shared`.
  const Shared: int
  /// The writes a namespace may make between two ticks, and those all of a
  /// shard may make past theirs together.
  const Share: int
  const Spare: int
  /// The most namespaces, moves and writes: bounds for the checker.
  const MostNamespaces: int
  const MostMoves: int
  const MostWrites: int

  pure val Keys: Set[int] = 1.to(MaxKey)
  pure val Commons: Set[int] = 1.to(Shared)

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// What the directory says of a namespace: `open`, `moving` by the move
  /// `serial` to `to`, `erasing`, or `gone`.
  type Entry = {
    name: str, owner: str, shard: int, stage: str, serial: int, to: int,
  }

  /// What the directory asks of a shard: to `open` the namespace `number`
  /// for `owner`, to `give` it to shard `to` or `carve` it out as shard
  /// `to` by the move `serial`, to `expect` it from shard `from`, or to
  /// `erase` it.
  type Errand = {
    kind: str, number: int, owner: str, serial: int, from: int, to: int,
  }

  /// A write to `key`, which `signer` signed for the namespace `number` on
  /// `shard`, and which claims to be `by`'s. Its id is its place in `sent`.
  type Write = { by: str, signer: str, shard: int, number: int, key: int }

  /// A namespace as the shard that holds it does: its values are the ids of
  /// the writes that left them.
  type Tenant = { owner: str, left: int, used: int, data: int -> int }

  /// A shard: the namespaces it holds, those it expects, by the move and
  /// the shard they come from, the receipts of the writes it took, what is
  /// left of the allowance for all, how many errands it ran, and what it
  /// answered to the moves it was asked for: `gave` or `declined`.
  type Shard = {
    tenants: int -> Tenant,
    expected: int -> (int, int),
    receipts: Set[int],
    spare: int,
    ran: int,
    answers: int -> str,
  }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The directory, by the namespaces' numbers.
  var directory: int -> Entry
  /// The errands of each shard, by the shard.
  var errands: int -> List[Errand]
  /// How many moves the directory asked for.
  var moves: int
  var shards: int -> Shard
  /// The namespaces given away and not dropped by the giver yet, by the
  /// move.
  var copies: int -> { number: int, tenant: Tenant }
  /// Every write ever sent.
  var sent: List[Write]
  /// Ghost: the writes taken, in order: by which namespace, and whether its
  /// share paid.
  var taken: List[{ id: int, number: int, own: bool }]
  /// Ghost: how many of a namespace's writes its share paid since the
  /// last tick where it is.
  var paid: int -> int
  /// Ghost: the namespaces erased where they were.
  var erased: Set[int]

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  pure def without(m: int -> a, key: int): int -> a =
    m.keys().exclude(Set(key)).mapBy(k => m.get(k))

  pure val Empty: Shard = {
    tenants: Map(), expected: Map(), receipts: Set(), spare: Spare, ran: 0, answers: Map(),
  }

  pure def asked(lists: int -> List[Errand], shard: int, errand: Errand): int -> List[Errand] =
    lists.put(shard, (if (lists.keys().contains(shard)) lists.get(shard) else List()).append(errand))

  /// The next errand of shard `s`, if there is one: a list of at most one.
  def ahead(s: int): List[Errand] =
    val mine = if (errands.keys().contains(s)) errands.get(s) else List()
    val ran = shards.get(s).ran
    if (ran < mine.length()) List(mine[ran]) else List()

  /// Whether `w` is what `by` asked for: the namespace `number` on
  /// shard `s`.
  pure def genuine(w: Write, s: int, number: int): bool = and {
    w.signer == w.by,
    w.shard == s,
    w.number == number,
  }

  /// `h` with one write of `number` paid for: out of its share, or else
  /// the allowance.
  pure def charged(h: Shard, number: int): Shard =
    val tenant = h.tenants.get(number)
    if (tenant.left > 0)
      { ...h, tenants: h.tenants.set(number, { ...tenant, left: tenant.left - 1 }) }
    else { ...h, spare: h.spare - 1 }

  /// Shard `s`, in state `h`, once its block holds `w`, with id `id`, for
  /// the namespace `number`.
  pure def judged(h: Shard, s: int, w: Write, id: int, number: int): Shard =
    if (not(h.tenants.keys().contains(number))) h
    else if (not(genuine(w, s, number))) h
    else if (h.tenants.get(number).owner != w.by) h
    else if (h.receipts.contains(id)) h
    else if (h.tenants.get(number).left == 0 and h.spare == 0) h
    else
      val after = charged(h, number)
      {
        ...after,
        tenants: after.tenants.setBy(number, t => { ...t, used: t.used + 1, data: t.data.put(w.key, id) }),
        receipts: after.receipts.union(Set(id)),
      }

  // ------------------------------------------------------------------
  // The directory
  // ------------------------------------------------------------------

  /// It names a new namespace `name`, of `owner`, on the shared shard `s`.
  action open(name: str, owner: str, s: int): bool =
    val number = directory.keys().size() + 1
    all {
      number <= MostNamespaces,
      Commons.contains(s),
      directory.keys().forall(n => directory.get(n).name == name implies directory.get(n).stage == "gone"),
      directory' = directory.put(number, {
        name: name, owner: owner, shard: s, stage: "open", serial: 0, to: 0,
      }),
      errands' = errands.asked(s, {
        kind: "open", number: number, owner: owner, serial: 0, from: 0, to: 0,
      }),
      moves' = moves,
      shards' = shards, copies' = copies, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased,
    }

  /// It asks for the namespace `number` to move to the shared shard `to`.
  action move(number: int, taker: int): bool =
    val entry = directory.get(number)
    val errand = {
      kind: "give", number: number, owner: entry.owner, serial: moves + 1, from: entry.shard, to: taker,
    }
    all {
      moves < MostMoves,
      entry.stage == "open",
      Commons.contains(taker),
      taker != entry.shard,
      directory' = directory.set(number, { ...entry, stage: "moving", serial: moves + 1, to: taker }),
      errands' = errands.asked(entry.shard, errand).asked(taker, { ...errand, kind: "expect" }),
      moves' = moves + 1,
      shards' = shards, copies' = copies, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased,
    }

  /// It asks for the namespace `number` to have a shard of its own, whose
  /// id is new.
  action carve(number: int): bool =
    val entry = directory.get(number)
    val fresh = Shared + moves + 1
    all {
      moves < MostMoves,
      entry.stage == "open",
      Commons.contains(entry.shard),
      directory' = directory.set(number, { ...entry, stage: "moving", serial: moves + 1, to: fresh }),
      errands' = errands.asked(entry.shard, {
        kind: "carve", number: number, owner: entry.owner,
        serial: moves + 1, from: entry.shard, to: fresh,
      }),
      moves' = moves + 1,
      shards' = shards, copies' = copies, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased,
    }

  /// It learns from the giver's state how the move of `number` went.
  action settle(number: int): bool =
    val entry = directory.get(number)
    val answers = shards.get(entry.shard).answers
    all {
      entry.stage == "moving",
      answers.keys().contains(entry.serial),
      val held = if (answers.get(entry.serial) == "gave") entry.to else entry.shard
      directory' = directory.set(number, { ...entry, shard: held, stage: "open" }),
      errands' = errands, moves' = moves,
      shards' = shards, copies' = copies, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased,
    }

  /// Its owner has the namespace `number` erased.
  action erase(number: int): bool =
    val entry = directory.get(number)
    all {
      entry.stage == "open",
      directory' = directory.set(number, { ...entry, stage: "erasing" }),
      errands' = errands.asked(entry.shard, {
        kind: "erase", number: number, owner: entry.owner, serial: 0, from: 0, to: 0,
      }),
      moves' = moves,
      shards' = shards, copies' = copies, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased,
    }

  /// It learns that the shard erased it, and that whoever gave it away
  /// before dropped its copy.
  action bury(number: int): bool =
    val entry = directory.get(number)
    val asks = errands.get(entry.shard)
    all {
      entry.stage == "erasing",
      asks.indices().exists(i => and {
        asks[i].kind == "erase",
        asks[i].number == number,
        i < shards.get(entry.shard).ran,
      }),
      copies.keys().forall(serial => copies.get(serial).number != number),
      directory' = directory.set(number, { ...entry, stage: "gone" }),
      errands' = errands, moves' = moves,
      shards' = shards, copies' = copies, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased,
    }

  // ------------------------------------------------------------------
  // The shards
  // ------------------------------------------------------------------

  /// Shard `s` runs its next errand; if it is a move, it gives the
  /// namespace away if `willing`, and declines if not. One about a namespace
  /// it still expects waits until that arrived or was declined.
  action runs(s: int, willing: bool): bool = all {
    ahead(s).length() > 0,
    val errand = ahead(s)[0]
    val n = errand.number
    val h = { ...shards.get(s), ran: shards.get(s).ran + 1 }
    val leaves = willing and Set("give", "carve").contains(errand.kind)
    val rest = without(h.tenants, n)
    val answered = h.answers.put(errand.serial, if (willing) "gave" else "declined")
    all {
      not(h.expected.keys().contains(n)),
      if (errand.kind == "open") all {
        shards' = shards.set(s, { ...h, tenants: h.tenants.put(n, {
          owner: errand.owner, left: Share, used: 0, data: Map(),
        }) }),
        copies' = copies,
        paid' = paid.put(n, 0),
        erased' = erased,
      }
      else if (errand.kind == "expect") all {
        shards' = shards.set(s, { ...h, expected: h.expected.put(n, (errand.serial, errand.from)) }),
        copies' = copies, paid' = paid, erased' = erased,
      }
      else if (errand.kind == "erase") all {
        shards' = shards.set(s, { ...h, tenants: rest }),
        copies' = copies, paid' = paid,
        erased' = erased.union(Set(n)),
      }
      else if (not(leaves)) all {
        shards' = shards.set(s, { ...h, answers: answered }),
        copies' = copies, paid' = paid, erased' = erased,
      }
      else if (errand.kind == "give") all {
        shards' = shards.set(s, { ...h, tenants: rest, answers: answered }),
        copies' = copies.put(errand.serial, { number: n, tenant: h.tenants.get(n) }),
        paid' = paid, erased' = erased,
      }
      else all {
        shards' = shards
          .set(s, { ...h, tenants: rest, answers: answered })
          .put(errand.to, { ...Empty, tenants: Map(n -> h.tenants.get(n)) }),
        copies' = copies, paid' = paid, erased' = erased,
      },
    },
    directory' = directory, errands' = errands, moves' = moves,
    sent' = sent, taken' = taken,
  }

  /// Shard `s` takes the namespace `number` it expects, as the copy of the
  /// move `serial` holds it.
  action land(s: int, number: int, serial: int): bool =
    val h = shards.get(s)
    all {
      h.expected.keys().contains(number),
      copies.keys().contains(serial),
      copies.get(serial).number == number,
      h.expected.get(number)._1 == serial,
      shards' = shards.set(s, {
        ...h,
        tenants: h.tenants.put(number, copies.get(serial).tenant),
        expected: without(h.expected, number),
      }),
      directory' = directory, errands' = errands, moves' = moves, copies' = copies,
      sent' = sent, taken' = taken, paid' = paid, erased' = erased,
    }

  /// Shard `s` learns that the giver declined, and expects `number` no more.
  action dismiss(s: int, number: int): bool =
    val h = shards.get(s)
    all {
      h.expected.keys().contains(number),
      val serial = h.expected.get(number)._1
      val answers = shards.get(h.expected.get(number)._2).answers
      all {
        answers.keys().contains(serial),
        answers.get(serial) == "declined",
      },
      shards' = shards.set(s, { ...h, expected: without(h.expected, number) }),
      directory' = directory, errands' = errands, moves' = moves, copies' = copies,
      sent' = sent, taken' = taken, paid' = paid, erased' = erased,
    }

  /// The giver drops its copy of the move `serial`, as the taker, shard
  /// `s`, proves that it ran the errand to expect it and does so no more.
  action drop(s: int, serial: int): bool =
    val h = shards.get(s)
    val asks = if (errands.keys().contains(s)) errands.get(s) else List()
    val number = copies.get(serial).number
    all {
      asks.indices().exists(i => and {
        asks[i].kind == "expect",
        asks[i].serial == serial,
        i < h.ran,
      }),
      not(h.expected.keys().contains(number) and h.expected.get(number)._1 == serial),
      copies' = without(copies, serial),
      directory' = directory, errands' = errands, moves' = moves, shards' = shards,
      sent' = sent, taken' = taken, paid' = paid, erased' = erased,
    }

  /// A block of shard `s` holds the write `id`, for the namespace `number`.
  action take(s: int, id: int, number: int): bool =
    val h = shards.get(s)
    val after = judged(h, s, sent[id], id, number)
    val took = after.receipts != h.receipts
    val own = took and h.tenants.get(number).left > 0
    all {
      shards' = shards.set(s, after),
      taken' = if (took) taken.append({ id: id, number: number, own: own }) else taken,
      paid' = if (own) paid.setBy(number, p => p + 1) else paid,
      directory' = directory, errands' = errands, moves' = moves, copies' = copies,
      sent' = sent, erased' = erased,
    }

  /// The clock of shard `s` ticks: the shares are whole again.
  action tick(s: int): bool =
    val h = shards.get(s)
    all {
      shards' = shards.set(s, {
        ...h,
        spare: Spare,
        tenants: h.tenants.keys().mapBy(n => { ...h.tenants.get(n), left: Share }),
      }),
      paid' = paid.keys().mapBy(n => if (h.tenants.keys().contains(n)) 0 else paid.get(n)),
      directory' = directory, errands' = errands, moves' = moves, copies' = copies,
      sent' = sent, taken' = taken, erased' = erased,
    }

  /// Someone sends `w`.
  action send(w: Write): bool = all {
    sent.length() < MostWrites,
    sent' = sent.append(w),
    directory' = directory, errands' = errands, moves' = moves, copies' = copies,
    shards' = shards, taken' = taken, paid' = paid, erased' = erased,
  }

  action init = all {
    directory' = Map(),
    errands' = Map(),
    moves' = 0,
    shards' = Commons.mapBy(_ => Empty),
    copies' = Map(),
    sent' = List(),
    taken' = List(),
    paid' = Map(),
    erased' = Set(),
  }

  action step = any {
    nondet name = Names.oneOf()
    nondet owner = Owners.oneOf()
    nondet s = Commons.oneOf()
    open(name, owner, s),
    all {
      directory != Map(),
      nondet number = directory.keys().oneOf()
      nondet taker = Commons.oneOf()
      any {
        move(number, taker), carve(number), settle(number), bury(number),
        // Seldom, so that most live long enough to be written to.
        nondet mood = 1.to(8).oneOf()
        all { mood == 1, erase(number) },
      },
    },
    // Most errands are run willingly.
    nondet s = shards.keys().oneOf()
    nondet mood = 1.to(4).oneOf()
    runs(s, mood > 1),
    all {
      copies != Map(),
      nondet serial = copies.keys().oneOf()
      nondet s = shards.keys().oneOf()
      any { land(s, copies.get(serial).number, serial), drop(s, serial) },
    },
    all {
      directory != Map(),
      nondet s = shards.keys().oneOf()
      nondet number = directory.keys().oneOf()
      dismiss(s, number),
    },
    all {
      directory != Map(),
      nondet by = Owners.oneOf()
      nondet signer = Owners.oneOf()
      nondet s = shards.keys().oneOf()
      nondet number = directory.keys().oneOf()
      nondet key = Keys.oneOf()
      send({ by: by, signer: signer, shard: s, number: number, key: key }),
    },
    // As the client of an owner does, with the newest directory.
    all {
      directory != Map(),
      nondet number = directory.keys().oneOf()
      nondet key = Keys.oneOf()
      val entry = directory.get(number)
      send({ by: entry.owner, signer: entry.owner, shard: entry.shard, number: number, key: key }),
    },
    all {
      sent.length() > 0,
      nondet id = sent.indices().oneOf()
      all { shards.keys().contains(sent[id].shard), take(sent[id].shard, id, sent[id].number) },
    },
    all {
      sent.length() > 0,
      nondet s = shards.keys().oneOf()
      nondet id = sent.indices().oneOf()
      nondet number = directory.keys().oneOf()
      take(s, id, number),
    },
    nondet s = shards.keys().oneOf()
    tick(s),
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// The shards that hold the namespace `number`.
  def holders(number: int): Set[int] =
    shards.keys().filter(s => shards.get(s).tenants.keys().contains(number))

  /// The moves by which `number` is on its way: given away, and its taker
  /// expects it still or has yet to.
  def underWay(number: int): Set[int] = copies.keys().filter(serial => and {
    copies.get(serial).number == number,
    errands.keys().exists(s =>
      val asks = errands.get(s)
      asks.indices().exists(i => and {
        asks[i].kind == "expect",
        asks[i].serial == serial,
        or {
          i >= shards.get(s).ran,
          and {
            shards.get(s).expected.keys().contains(number),
            shards.get(s).expected.get(number)._1 == serial,
          },
        },
      })),
  })

  /// The last write taken of each key of `number`.
  def latest(number: int): int -> int =
    taken.foldl(Map(), (acc, t) => if (t.number == number) acc.put(sent[t.id].key, t.id) else acc)

  def count(number: int): int =
    taken.foldl(0, (acc, t) => if (t.number == number) acc + 1 else acc)

  /// Whether `tenant` is all `number` should be: what was written to it,
  /// last, and as many writes as were taken, and a share that only its
  /// own writes took from.
  def entire(number: int, tenant: Tenant): bool = and {
    tenant.owner == directory.get(number).owner,
    tenant.data == latest(number),
    tenant.used == count(number),
    tenant.left == Share - paid.get(number),
  }

  /// One place holds a namespace, from when it is opened until it is
  /// erased, and none after; and nothing of it is lost on the way.
  val kept: bool = directory.keys().forall(n =>
    val opened = paid.keys().contains(n)
    val places = holders(n).size() + underWay(n).size()
    and {
      places == (if (opened and not(erased.contains(n))) 1 else 0),
      holders(n).forall(s => entire(n, shards.get(s).tenants.get(n))),
      underWay(n).forall(serial => entire(n, copies.get(serial).tenant)),
    })

  /// No write applied but one its owner signed for the namespace, and none
  /// twice.
  val asOwnersAsked: bool = and {
    taken.indices().forall(i =>
      val w = sent[taken[i].id]
      w.number == taken[i].number and w.signer == directory.get(w.number).owner),
    taken.indices().map(i => taken[i].id).size() == taken.length(),
  }

  /// Nothing is left of a namespace the directory calls gone, but that a
  /// shard may still expect it by a move that was declined.
  val gone: bool = directory.keys().forall(n => directory.get(n).stage == "gone" implies and {
    holders(n) == Set(),
    copies.keys().forall(serial => copies.get(serial).number != n),
  })

  /// A shard carved out holds no other namespace than the one it was made
  /// for, nor ever will.
  val alone: bool = shards.keys().exclude(Commons).forall(s => and {
    shards.get(s).tenants.keys().union(shards.get(s).expected.keys()).size() <= 1,
    directory.keys().filter(n => directory.get(n).shard == s and directory.get(n).stage != "gone").size() <= 1,
  })

  /// The writes past the shares never take more than there is for all.
  val within: bool = shards.keys().forall(s => and {
    shards.get(s).spare >= 0,
    shards.get(s).tenants.keys().forall(n => shards.get(s).tenants.get(n).left >= 0),
  })

  /// Where the directory sends a namespace's clients holds it, once the
  /// shard ran its errands and expects it no more.
  val found: bool = directory.keys().forall(n =>
    val entry = directory.get(n)
    entry.stage == "open" implies {
      val h = shards.get(entry.shard)
      or {
        ahead(entry.shard).length() > 0,
        h.expected.keys().contains(n),
        h.tenants.keys().contains(n),
      }
    })

  /// False once a write that was taken comes back to its shard, which
  /// holds the namespace again after it was elsewhere.
  val noneReturned: bool = not(taken.indices().exists(i =>
    val w = sent[taken[i].id]
    and {
      holders(w.number).contains(w.shard),
      shards.get(w.shard).answers.keys().exists(serial => and {
        shards.get(w.shard).answers.get(serial) == "gave",
        serial < directory.get(w.number).serial,
        errands.get(w.shard).indices().exists(k =>
          errands.get(w.shard)[k].serial == serial and errands.get(w.shard)[k].number == w.number),
      }),
    }))
  /// False once writes of one namespace were taken on two shards.
  val noneFollowed: bool = not(taken.indices().exists(i => taken.indices().exists(j =>
    taken[i].number == taken[j].number and sent[taken[i].id].shard != sent[taken[j].id].shard)))
  /// False once one was refused for want of share and allowance, next to a
  /// neighbour that has its share still.
  val noneCrowded: bool = not(shards.keys().exists(s =>
    val h = shards.get(s)
    h.spare == 0 and h.tenants.keys().exists(n => h.tenants.get(n).left == 0) and
      h.tenants.keys().exists(n => h.tenants.get(n).left > 0)))

  val safety: bool = and { kept, asOwnersAsked, gone, alone, within, found }
}

/// Two shared shards, two owners, and three namespaces, moves and writes of
/// each kind at most.
module s2n3 {
  import tenancies(
    Owners = Set("ann", "bob"), Names = Set("x", "y"), MaxKey = 2,
    Shared = 2, Share = 1, Spare = 1,
    MostNamespaces = 3, MostMoves = 3, MostWrites = 5,
  ).*

  pure def write(by: str, s: int, number: int, key: int): Write =
    { by: by, signer: by, shard: s, number: number, key: key }

  /// Ann's namespace 1 and Bob's namespace 2 share shard 1.
  run sharedTest =
    init
      .then(open("x", "ann", 1))
      .then(runs(1, true))
      .then(open("y", "bob", 1))
      .then(runs(1, true))
      .expect(shards.get(1).tenants.keys() == Set(1, 2) and safety)

  /// Each writes the same key of their own, and neither sees the other's.
  run apartTest =
    sharedTest
      .then(send(write("ann", 1, 1, 1)))
      .then(send(write("bob", 1, 2, 1)))
      .then(take(1, 0, 1))
      .then(take(1, 1, 2))
      .expect(shards.get(1).tenants.get(1).data == Map(1 -> 0))
      .expect(shards.get(1).tenants.get(2).data == Map(1 -> 1) and safety)

  /// Nobody writes to another's namespace, under their own name or the
  /// owner's.
  run strangerTest =
    sharedTest
      .then(send(write("bob", 1, 1, 1)))
      .then(take(1, 0, 1))
      .expect(taken == List() and safety)
  run impostorTest =
    sharedTest
      .then(send({ ...write("ann", 1, 1, 1), signer: "bob" }))
      .then(take(1, 0, 1))
      .expect(taken == List() and safety)

  /// Nor does a member put a write in another namespace of the same owner.
  run astrayTest =
    init
      .then(open("x", "ann", 1))
      .then(runs(1, true))
      .then(open("y", "ann", 1))
      .then(runs(1, true))
      .then(send(write("ann", 1, 1, 1)))
      .then(take(1, 0, 2))
      .expect(taken == List() and safety)

  /// Ann uses up her share and all there is to spare; Bob still has his.
  run crowdedTest =
    sharedTest
      .then(send(write("ann", 1, 1, 1)))
      .then(send(write("ann", 1, 1, 2)))
      .then(send(write("ann", 1, 1, 1)))
      .then(send(write("bob", 1, 2, 1)))
      .then(take(1, 0, 1))
      .then(take(1, 1, 1))
      .then(take(1, 2, 1))
      .expect(taken.length() == 2 and shards.get(1).spare == 0 and safety)
      .then(take(1, 3, 2))
      .expect(taken.length() == 3 and safety)
      .then(tick(1))
      .then(take(1, 2, 1))
      .expect(taken.length() == 4 and safety)

  /// Ann's namespace moves to shard 2 after a write.
  run movedTest =
    sharedTest
      .then(send(write("ann", 1, 1, 1)))
      .then(take(1, 0, 1))
      .then(move(1, 2))
      .then(runs(2, true))
      .then(runs(1, true))
      .expect(holders(1) == Set() and underWay(1) == Set(1) and safety)
      .then(land(2, 1, 1))
      .then(settle(1))
      .expect(shards.get(2).tenants.get(1).data == Map(1 -> 0))
      .expect(directory.get(1).shard == 2 and shards.get(1).tenants.keys() == Set(2) and safety)

  /// It comes back; the write it took before does not apply again.
  run returnedTest =
    movedTest
      .then(move(1, 1))
      .then(runs(1, true))
      .then(runs(2, true))
      .then(land(1, 1, 2))
      .then(tick(1))
      .then(take(1, 0, 1))
      .expect(taken.length() == 1 and holders(1) == Set(1) and safety)

  /// The copy of an earlier move does not stand in for that of a later one.
  run oldCopyTest =
    returnedTest
      .then(settle(1))
      .then(move(1, 2))
      .then(runs(2, true))
      .then(land(2, 1, 1))
      .fail()

  /// A move the giver declines leaves everything as it was.
  run declinedTest =
    sharedTest
      .then(move(1, 2))
      .then(runs(2, true))
      .then(runs(1, false))
      .then(settle(1))
      .then(dismiss(2, 1))
      .expect(directory.get(1).shard == 1 and holders(1) == Set(1) and safety)

  /// Nothing else is asked of a namespace on its way.
  run oneMoveAtATimeTest = sharedTest.then(move(1, 2)).then(carve(1)).fail()
  run noEraseOnTheWayTest = sharedTest.then(move(1, 2)).then(erase(1)).fail()

  /// The shard that expects a namespace erases it only once it is there.
  run eraseWaitsTest =
    sharedTest
      .then(move(1, 2))
      .then(runs(1, true))
      .then(settle(1))
      .then(erase(1))
      .then(runs(2, true))
      .then(runs(2, true))
      .fail()

  /// Ann's namespace gets a shard of its own, and Bob's stays.
  run carvedTest =
    sharedTest
      .then(send(write("ann", 1, 1, 1)))
      .then(take(1, 0, 1))
      .then(carve(1))
      .then(runs(1, true))
      .then(settle(1))
      .expect(directory.get(1).shard == 3 and shards.get(3).tenants.get(1).data == Map(1 -> 0))
      .expect(holders(2) == Set(1) and safety)

  /// The shard it was carved out of may see its write again, and so may
  /// the new one: neither takes it.
  run carvedOnceTest =
    carvedTest
      .then(take(1, 0, 1))
      .then(tick(3))
      .then(take(3, 0, 1))
      .expect(taken.length() == 1 and safety)

  /// Nobody else is placed on the new shard.
  run nobodyMovesInTest = carvedTest.then(move(2, 3)).fail()
  run nobodyOpensThereTest = carvedTest.then(open("z", "bob", 3)).fail()

  /// An erased namespace is gone, and its name is free, with a new number.
  run erasedTest =
    sharedTest
      .then(send(write("ann", 1, 1, 1)))
      .then(erase(1))
      .then(runs(1, true))
      .then(bury(1))
      .expect(directory.get(1).stage == "gone" and holders(1) == Set() and safety)
      .then(open("x", "ann", 1))
      .then(runs(1, true))
      .expect(directory.get(1).stage == "gone" and directory.get(3).stage == "open")
      .then(take(1, 0, 3))
      .expect(taken == List() and safety)

  /// It is not called gone while whoever gave it away has a copy, which
  /// the giver keeps until the taker has the namespace.
  run copyLeftTest =
    movedTest.then(erase(1)).then(runs(2, true)).then(bury(1)).fail()
  run copyDroppedTest =
    movedTest
      .then(erase(1))
      .then(runs(2, true))
      .then(drop(2, 1))
      .then(bury(1))
      .expect(safety)
  run dropTooEarlyTest =
    sharedTest.then(move(1, 2)).then(runs(1, true)).then(drop(2, 1)).fail()
  run dropBeforeItLandsTest =
    sharedTest.then(move(1, 2)).then(runs(1, true)).then(runs(2, true)).then(drop(2, 1)).fail()

  /// A name in use is not given twice.
  run nameTakenTest = sharedTest.then(open("x", "bob", 2)).fail()
}
