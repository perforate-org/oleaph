// -*- mode: Bluespec; -*-

/// Many spaces on one shard: how one is opened, written to within its
/// share, moved to another shard or to one it has to itself, and erased, while
/// its neighbours on the shard go on. Of it, the code has how a space's
/// keys lie on the shard (`oleaph_bft::Tenant`) and that only its
/// writers write to it, and only to it (`oleaph_bft::Shared`), how the
/// directory opens one, has it moved and has it erased
/// (`oleaph_meta::tenants::Tenants`), and how a shard runs the errands for
/// that (`oleaph_bft::Errand`), on a proof that the directory asks it. The code erases one in as many steps as its
/// keys need, and no one writes to it after the first. The directory forgets
/// it, and its name, on a proof of how many errands the shard ran.
///
/// A space is known by a number, which its keys start with on the shard
/// that holds it. Its record is part of the shard's state and goes where
/// its keys go: who may write, what is left of its share, and how much it
/// was written to, which it is billed by.
///
/// The directory says which shard holds which space. It is a sequence
/// of its own, apart from the registry (`specs/registry`), which would
/// otherwise take a change for every space. It tells each shard what to
/// do in a list of errands, which the shard runs in order, one after
/// another, each once: a shard keeps one number, how many it ran, and
/// needs to remember neither the spaces it opened nor the ones it
/// erased.
///
/// - Opened: the directory gives the space a number none had before. In
///   the code its owner asks, or anyone for them, and where the directory
///   names openers only those; here it opens one for whomever, whenever.
/// - Moved: the directory asks the shard that holds the space to give
///   it, and the other to expect it. The giver takes writes to it until
///   anyone brought nearly all of it to the taker, then no more, and keeps
///   it as it was. Until the
///   directory learns that it arrived, by a proof of the taker's state, it
///   asks nothing more of the space; then it asks the giver to erase
///   what it kept, and until it learns that this is done it has the
///   space erased if asked, but not moved again. In the code it asks at
///   the word of a steward, or on proofs that the one shard is busy and the
///   other is not; here whenever it likes, so nothing that is checked rests
///   on what such a proof says or on how old it is.
/// - Reserved: the directory notes that a shard is one space's alone,
///   and has the space moved there unless it is there. It asks so of a
///   shard that holds no other and is to hold none, and places none there
///   after, until the space left and the shard is shared, or reserved
///   for another.
/// - Erased: the shard drops the space's keys and record. The directory
///   says it is gone once no shard holds any of it, nor what it gave.
///
/// - Brought back: its owner has a space be again what it was at a moment gone
///   by. Another shard than the one that has it takes what the shard that had it
///   then held of it, which that proves by what it recorded, whatever it holds
///   by now. Meanwhile the space stays where it is and is written to, and its
///   owner may leave it so. Once all came, it moves there as any does, but for
///   its contents: whose it is, what was paid and what it cost are as they are
///   now.
///
/// A write is signed for one shard and one space, and the shard keeps
/// a receipt of each it took, so that a faulty member cannot have it apply
/// twice, or elsewhere. The receipts stay with the shard when the space
/// leaves: it may come back while the write could still apply.
///
/// Each space has a share of the writes a shard takes between two ticks
/// of its clock. What it writes past that comes out of one allowance for
/// all, so that a busy one uses what is idle and leaves the others their
/// shares. The rule is part of the state: every replica refuses the same
/// writes, whoever made the block. It counts writes, not what running them
/// costs, so it can be judged in the order of the block before any of them
/// runs, and the writes then run side by side; what a space used may
/// be added to its record once for all the writes of a block.
///
/// Writes are paid for ahead: each costs a credit, and so does each key held
/// at a tick. What the shard keeps of a space itself is held as well, as
/// `Frame` keys are, so that an empty one is paid for too. A space keeps enough aside to hold all that for `Keep`
/// ticks more, and a write that would leave less is refused: so once it runs
/// out, its owner has that long to read it all. The code bills for what was
/// held when it next writes, and lets one that only removes use what it keeps
/// (`oleaph_bft::Prices`). The cashier signs how much was paid in all, not how
/// much more, so what they signed may come twice, late, or out of order.
///
/// One that ran out of all of it costs its shard what nobody pays, and keeps
/// its name from others, though it may be empty. Whoever likes has the shard see to it, by its own clock: first
/// the shard writes down that the space owes, which its owner can read;
/// `Grace` ticks later, if it still does, that it ended. That is for good: it
/// takes no more pay, so nothing that was paid for is ever erased, however old
/// the proof is on which the directory then has it erased. In the code a shard
/// does so only if its charter says after how long (`oleaph_bft::Till`).
///
/// The model is at the level of whole commands:
///
/// - Each shard, and the directory, applies commands in one order, so an
///   action is atomic at one of them. A proof of what a shard held may be
///   as old as it likes: that a space is there, and what it was when it
///   was given.
/// - Anyone may send a write signed by anyone for any shard and space,
///   as a client with a stale directory does, and claim it is another's. A
///   write once sent may be put in a block of any shard, for any
///   space, any number of times.
/// - The giver gives a space, and its contents move, in one step each. In
///   the code they are copied in chunks while its owner writes to it, which
///   `specs/leaving` checks.
/// - Which committee a shard is in the hands of is not told here. In the code
///   the directory tells clients that, a steward's word at first, and the
///   successions its committees signed from then on: `specs/registry` checks
///   how one follows another.
/// - Receipts are never forgotten here. In the code they are once the write
///   they are of expired.
module tenancies {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// Who owns spaces, and what these may be called.
  const Owners: Set[str]
  const Names: Set[str]
  /// The highest key of a space, which start at 1.
  const MaxKey: int
  /// The shards many spaces share: `1..Shared`.
  const Shared: int
  /// The writes a space may make between two ticks, and those all of a
  /// shard may make past theirs together.
  const Share: int
  const Spare: int
  /// As how many keys what a shard keeps of a space itself counts.
  const Frame: int
  /// For how many ticks what a space keeps aside holds its keys.
  const Keep: int
  /// How many ticks after its shard wrote down that it owes one ends.
  const Grace: int
  /// What the cashier may say was paid for a space in all.
  const Sums: Set[int]
  /// The most spaces, moves and writes: bounds for the checker.
  const MostSpaces: int
  const MostMoves: int
  const MostWrites: int
  /// The most moments a space may be brought back to.
  const MostMoments: int

  pure val Keys: Set[int] = 1.to(MaxKey)
  pure val Commons: Set[int] = 1.to(Shared)

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// What the directory says of a space: `open`, `moving` by the move
  /// `serial` to `to`, `recalling` while that is to take what it once held,
  /// `erasing` by the errand at `place`, or `gone`; and
  /// the shard it moved from, 0 if none, while that may keep it, with the
  /// place of the errand to erase it there.
  type Entry = {
    name: str, owner: str, shard: int, stage: str, serial: int, to: int, place: int,
    behind: { shard: int, place: int },
  }

  /// What the directory asks of a shard: to `open` the space `number`
  /// for `owner`, to `give` it to shard `to` by the move `serial`, to
  /// `expect` it by that move, to `recall` it, which is to expect it too, but
  /// with what shard `from.shard` held of it at the moment `from.moment`, or to
  /// `erase` it.
  type Errand = {
    kind: str, number: int, owner: str, serial: int, to: int, from: Past,
  }

  /// What a shard was at a moment, by its place among the moments.
  type Past = { shard: int, moment: int }

  /// What there is of a moment gone by: what the shards recorded that they
  /// held of each space, also of one they gave away and kept, and on which
  /// shard the directory knows each was. A ghost: what each held.
  type Moment = {
    recorded: int -> (int -> (int -> int)), places: int -> int, held: int -> (int -> int),
  }

  /// A write to `key`, which `signer` signed for the space `number` on
  /// `shard`, and which claims to be `by`'s. Its id is its place in `sent`.
  type Write = { by: str, signer: str, shard: int, number: int, key: int }

  /// A space as the shard that holds it does: its values are the ids of
  /// the writes that left them. It came by the move `since`, 0 if it was
  /// opened there. So much was `paid` for it in all, and it `cost` so much.
  /// Its `standing` is `good`, `owing` since so many ticks as it `waited`, or
  /// `ended`. Ghosts: the ticks it saw since its last write, and since it had
  /// a credit left.
  type Tenant = {
    owner: str, since: int, left: int, used: int, data: int -> int,
    paid: int, cost: int, standing: str, waited: int, idle: int, broke: int,
  }

  /// A shard: the spaces it holds, those it expects and those it gave
  /// and keeps, each by the move, which of those it expects are to be as they
  /// were and when, what they held then of those of which it came, the receipts of the writes it took, what
  /// is left of the allowance for all, and how many errands it ran.
  type Shard = {
    tenants: int -> Tenant,
    expected: int -> int,
    given: int -> int,
    recalled: int -> Past,
    brought: int -> (int -> int),
    receipts: Set[int],
    spare: int,
    ran: int,
  }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The directory, by the spaces' numbers.
  var directory: int -> Entry
  /// The errands of each shard, by the shard.
  var errands: int -> List[Errand]
  /// How many moves the directory asked for.
  var moves: int
  /// The space that the directory holds each reserved shard for.
  var reserved: int -> int
  var shards: int -> Shard
  /// What anyone may prove was given, by the move, also once the giver
  /// erased it.
  var copies: int -> { number: int, tenant: Tenant }
  /// What anyone may prove a shard held, by a move, even if no more.
  var shown: Set[{ shard: int, number: int, since: int }]
  /// Every write ever sent.
  var sent: List[Write]
  /// Ghost: the writes taken, in order: by which space, and by which
  /// move that was there.
  var taken: List[{ id: int, number: int, since: int }]
  /// Ghost: how many of a space's writes its share paid since the
  /// last tick where it is.
  var paid: int -> int
  /// Ghost: the spaces erased where they were.
  var erased: Set[int]
  /// What the cashier signed was paid for each space; and, a ghost, the
  /// most of it that a shard took.
  var till: { signed: Set[{ number: int, sum: int }], took: int -> int }
  /// What anyone may prove ended on a shard; and, a ghost, the spaces
  /// whose owners had them erased.
  var over: { ended: Set[{ shard: int, number: int }], asked: Set[int] }
  /// The moments gone by; what anyone may prove that all came to a shard which
  /// a space held then, by the move; and, ghosts, what each space is to hold,
  /// and the spaces that were brought back.
  var record: {
    moments: List[Moment], came: Set[{ shard: int, number: int, serial: int }],
    holds: int -> (int -> int), returned: Set[int],
  }

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  pure def without(m: int -> a, key: int): int -> a =
    m.keys().exclude(Set(key)).mapBy(k => m.get(k))

  pure val Empty: Shard = {
    tenants: Map(), expected: Map(), given: Map(), recalled: Map(), brought: Map(),
    receipts: Set(), spare: Spare, ran: 0,
  }

  pure def asked(lists: int -> List[Errand], shard: int, errand: Errand): int -> List[Errand] =
    lists.put(shard, (if (lists.keys().contains(shard)) lists.get(shard) else List()).append(errand))

  /// The place the next errand asked of `shard` takes.
  pure def placed(lists: int -> List[Errand], shard: int): int =
    if (lists.keys().contains(shard)) lists.get(shard).length() else 0

  pure val Nowhere: { shard: int, place: int } = { shard: 0, place: 0 }
  /// What an errand names that brings nothing back.
  pure val Now: Past = { shard: 0, moment: 0 }

  /// Whether the directory has a space on shard `s`, or on its way there
  /// or from there, but for the one `number`.
  def isOthers(s: int, number: int): bool = directory.keys().exists(n => and {
    n != number,
    directory.get(n).stage != "gone",
    directory.get(n).shard == s or and {
      Set("moving", "recalling").contains(directory.get(n).stage),
      directory.get(n).to == s,
    },
  })

  /// Whether shard `s` is reserved for another space than `number`.
  def isKept(s: int, number: int): bool =
    reserved.keys().contains(s) and reserved.get(s) != number

  /// The next errand of shard `s`, if there is one: a list of at most one.
  def ahead(s: int): List[Errand] =
    val mine = if (errands.keys().contains(s)) errands.get(s) else List()
    val ran = shards.get(s).ran
    if (ran < mine.length()) List(mine[ran]) else List()

  /// The most that a shard took the cashier's word for of `number`.
  def took(number: int): int =
    if (till.took.keys().contains(number)) till.took.get(number) else 0

  /// Whether `w` is what `by` asked for: the space `number` on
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

  /// What a space that has the keys `held` holds, itself included.
  pure def weight(held: Set[int]): int = held.size() + Frame

  /// Whether `tenant` has a credit for a write of `key`, and as many as it
  /// keeps aside after.
  pure def affords(tenant: Tenant, key: int): bool =
    tenant.paid - tenant.cost > weight(tenant.data.keys().union(Set(key))) * Keep

  /// Whether nobody pays for what `tenant` holds.
  pure def owes(tenant: Tenant): bool = tenant.paid <= tenant.cost

  /// Shard `s`, in state `h`, once its block holds `w`, with id `id`, for
  /// the space `number`.
  pure def judged(h: Shard, s: int, w: Write, id: int, number: int): Shard =
    if (not(h.tenants.keys().contains(number))) h
    else if (not(genuine(w, s, number))) h
    else if (h.tenants.get(number).owner != w.by) h
    else if (h.receipts.contains(id)) h
    else if (h.tenants.get(number).left == 0 and h.spare == 0) h
    else if (not(affords(h.tenants.get(number), w.key))) h
    else
      val after = charged(h, number)
      {
        ...after,
        tenants: after.tenants.setBy(number, t => {
          ...t, used: t.used + 1, data: t.data.put(w.key, id), cost: t.cost + 1, idle: 0,
        }),
        receipts: after.receipts.union(Set(id)),
      }

  // ------------------------------------------------------------------
  // The directory
  // ------------------------------------------------------------------

  /// It names a new space `name`, of `owner`, on the shared shard `s`.
  action open(name: str, owner: str, s: int): bool =
    val number = directory.keys().size() + 1
    all {
      number <= MostSpaces,
      not(reserved.keys().contains(s)),
      directory.keys().forall(n => directory.get(n).name == name implies directory.get(n).stage == "gone"),
      directory' = directory.put(number, {
        name: name, owner: owner, shard: s, stage: "open", serial: 0, to: 0, place: 0,
        behind: Nowhere,
      }),
      errands' = errands.asked(s, {
        kind: "open", number: number, owner: owner, serial: 0, to: 0, from: Now,
      }),
      reserved' = reserved, moves' = moves,
      shards' = shards, copies' = copies, shown' = shown, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased, till' = till, over' = over, record' = record,
    }

  /// It asks for the space `number` to move to the shared shard `to`.
  action move(number: int, taker: int): bool =
    val entry = directory.get(number)
    val errand = {
      kind: "give", number: number, owner: entry.owner, serial: moves + 1, to: taker, from: Now,
    }
    all {
      moves < MostMoves,
      entry.stage == "open",
      not(isKept(taker, number)),
      taker != entry.shard,
      entry.behind == Nowhere,
      directory' = directory.set(number, { ...entry, stage: "moving", serial: moves + 1, to: taker }),
      errands' = errands.asked(entry.shard, errand).asked(taker, { ...errand, kind: "expect" }),
      reserved' = reserved, moves' = moves + 1,
      shards' = shards, copies' = copies, shown' = shown, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased, till' = till, over' = over, record' = record,
    }

  /// It reserves shard `s` for the space `number`, and asks for that to
  /// move there, unless it is there.
  action reserve(number: int, s: int): bool =
    val entry = directory.get(number)
    val errand = {
      kind: "give", number: number, owner: entry.owner, serial: moves + 1, to: s, from: Now,
    }
    val moving = { ...entry, stage: "moving", serial: moves + 1, to: s }
    all {
      entry.stage == "open",
      not(isOthers(s, number)),
      reserved' = reserved.put(s, number),
      if (entry.shard == s) all {
        directory' = directory, errands' = errands, moves' = moves,
      } else all {
        moves < MostMoves,
        entry.behind == Nowhere,
        directory' = directory.set(number, moving),
        errands' = errands.asked(entry.shard, errand).asked(s, { ...errand, kind: "expect" }),
        moves' = moves + 1,
      },
      shards' = shards, copies' = copies, shown' = shown, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased, till' = till, over' = over, record' = record,
    }

  /// It places spaces again on shard `s`, which was reserved, once it has
  /// none there.
  action share(s: int): bool = all {
    reserved.keys().contains(s),
    not(isOthers(s, 0)),
    reserved' = without(reserved, s),
    directory' = directory, errands' = errands, moves' = moves,
    shards' = shards, copies' = copies, shown' = shown, sent' = sent,
    taken' = taken, paid' = paid, erased' = erased, till' = till, over' = over, record' = record,
  }

  /// It learns that the space `number` is where it asked for it to move,
  /// and has the shard that gave it erase what it kept.
  action settle(number: int): bool =
    val entry = directory.get(number)
    val there = { ...entry, shard: entry.to, stage: "open" }
    all {
      entry.stage == "moving",
      shown.exists(p => and {
        p.shard == entry.to,
        p.number == number,
        p.since == entry.serial,
      }),
      directory' = directory.set(number, {
        ...there, behind: { shard: entry.shard, place: errands.placed(entry.shard) },
      }),
      errands' = errands.asked(entry.shard, {
        kind: "erase", number: number, owner: entry.owner, serial: 0, to: 0, from: Now,
      }),
      reserved' = reserved, moves' = moves,
      shards' = shards, copies' = copies, shown' = shown, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased, till' = till, over' = over, record' = record,
    }

  /// It learns that the shard that gave the space `number` erased what
  /// it kept.
  action clear(number: int): bool =
    val entry = directory.get(number)
    all {
      entry.behind != Nowhere,
      shards.get(entry.behind.shard).ran > entry.behind.place,
      directory' = directory.set(number, { ...entry, behind: Nowhere }),
      errands' = errands, reserved' = reserved, moves' = moves,
      shards' = shards, copies' = copies, shown' = shown, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased, till' = till, over' = over, record' = record,
    }

  /// Its owner has the space `number` be as it was at a moment gone by: shard
  /// `taker` is to take what it held then.
  action recall(number: int, taker: int, moment: int): bool =
    val entry = directory.get(number)
    all {
      moves < MostMoves,
      entry.stage == "open",
      entry.behind == Nowhere,
      taker != entry.shard,
      not(reserved.keys().contains(taker)),
      not(reserved.keys().contains(entry.shard)),
      record.moments[moment].held.keys().contains(number),
      directory' = directory.set(number, {
        ...entry, stage: "recalling", serial: moves + 1, to: taker,
      }),
      errands' = errands.asked(taker, {
        kind: "recall", number: number, owner: entry.owner, serial: moves + 1, to: taker,
        from: { shard: record.moments[moment].places.get(number), moment: moment },
      }),
      reserved' = reserved, moves' = moves + 1,
      shards' = shards, copies' = copies, shown' = shown, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased, till' = till, over' = over, record' = record,
    }

  /// It learns that all came which the space `number` held then, and has the
  /// shard that has the space give it.
  action replace(number: int): bool =
    val entry = directory.get(number)
    all {
      entry.stage == "recalling",
      record.came.contains({ shard: entry.to, number: number, serial: entry.serial }),
      directory' = directory.set(number, { ...entry, stage: "moving" }),
      errands' = errands.asked(entry.shard, {
        kind: "give", number: number, owner: entry.owner, serial: entry.serial, to: entry.to,
        from: Now,
      }),
      reserved' = reserved, moves' = moves,
      shards' = shards, copies' = copies, shown' = shown, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased, till' = till, over' = over, record' = record,
    }

  /// Its owner has the space `number` stay as it is, and what came of it is
  /// erased.
  action keep(number: int): bool =
    val entry = directory.get(number)
    all {
      entry.stage == "recalling",
      directory' = directory.set(number, {
        ...entry, stage: "open", behind: { shard: entry.to, place: errands.placed(entry.to) },
      }),
      errands' = errands.asked(entry.to, {
        kind: "erase", number: number, owner: entry.owner, serial: 0, to: 0, from: Now,
      }),
      reserved' = reserved, moves' = moves,
      shards' = shards, copies' = copies, shown' = shown, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased, till' = till, over' = over, record' = record,
    }

  /// It asks the shard of the space `number` to erase it.
  action erasing(number: int): bool =
    val entry = directory.get(number)
    all {
      entry.stage == "open",
      directory' = directory.set(number, {
        ...entry, stage: "erasing", place: errands.placed(entry.shard),
      }),
      errands' = errands.asked(entry.shard, {
        kind: "erase", number: number, owner: entry.owner, serial: 0, to: 0, from: Now,
      }),
      reserved' = reserved, moves' = moves,
      shards' = shards, copies' = copies, shown' = shown, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased, till' = till,
    }

  /// Its owner has the space `number` erased.
  action erase(number: int): bool = all {
    erasing(number),
    over' = { ...over, asked: over.asked.union(Set(number)) }, record' = record,
  }

  /// It learns that the space `number` ended where it is, and has it
  /// erased.
  action lapse(number: int): bool = all {
    over.ended.contains({ shard: directory.get(number).shard, number: number }),
    erasing(number),
    over' = over, record' = record,
  }

  /// It learns that the shard erased it, after whoever gave it away before
  /// did.
  action bury(number: int): bool =
    val entry = directory.get(number)
    all {
      entry.stage == "erasing",
      entry.behind == Nowhere,
      shards.get(entry.shard).ran > entry.place,
      directory' = directory.set(number, { ...entry, stage: "gone" }),
      errands' = errands, reserved' = reserved, moves' = moves,
      shards' = shards, copies' = copies, shown' = shown, sent' = sent,
      taken' = taken, paid' = paid, erased' = erased, till' = till, over' = over, record' = record,
    }

  // ------------------------------------------------------------------
  // The shards
  // ------------------------------------------------------------------

  /// Shard `s` runs its next errand. One to erase a space erases what
  /// it holds of it, and what it gave of it and kept.
  action runs(s: int): bool = all {
    ahead(s).length() > 0,
    val errand = ahead(s)[0]
    val n = errand.number
    val h = { ...shards.get(s), ran: shards.get(s).ran + 1 }
    val rest = without(h.tenants, n)
    val expecting = { ...h, expected: h.expected.put(n, errand.serial) }
    if (errand.kind == "open") all {
      shards' = shards.set(s, { ...h, tenants: h.tenants.put(n, {
        owner: errand.owner, since: 0, left: Share, used: 0, data: Map(),
        paid: 0, cost: 0, standing: "good", waited: 0, idle: 0, broke: 0,
      }) }),
      shown' = shown.union(Set({ shard: s, number: n, since: 0 })),
      copies' = copies,
      paid' = paid.put(n, 0),
      erased' = erased,
      record' = { ...record, holds: record.holds.put(n, Map()) },
    }
    else if (errand.kind == "expect") all {
      shards' = shards.set(s, expecting),
      shown' = shown, copies' = copies, paid' = paid, erased' = erased, record' = record,
    }
    else if (errand.kind == "recall") all {
      shards' = shards.set(s, { ...expecting, recalled: h.recalled.put(n, errand.from) }),
      shown' = shown, copies' = copies, paid' = paid, erased' = erased, record' = record,
    }
    else if (errand.kind == "erase") all {
      shards' = shards.set(s, {
        ...h, tenants: rest, given: without(h.given, n), expected: without(h.expected, n),
        recalled: without(h.recalled, n), brought: without(h.brought, n),
      }),
      shown' = shown, copies' = copies, paid' = paid, record' = record,
      erased' = if (h.tenants.keys().contains(n)) erased.union(Set(n)) else erased,
    }
    else all {
      shards' = shards.set(s, { ...h, tenants: rest, given: h.given.put(n, errand.serial) }),
      copies' = copies.put(errand.serial, { number: n, tenant: h.tenants.get(n) }),
      shown' = shown, paid' = paid, erased' = erased, record' = record,
    },
    directory' = directory, errands' = errands, reserved' = reserved, moves' = moves,
    sent' = sent, taken' = taken, till' = till, over' = over,
  }

  /// Shard `s` takes what the space `number` held at the moment as which it is to
  /// bring it back, as the record of the shard that had it then shows.
  action bring(s: int, number: int): bool =
    val h = shards.get(s)
    all {
      h.recalled.keys().contains(number),
      not(h.brought.keys().contains(number)),
      val from = h.recalled.get(number)
      val recorded = record.moments[from.moment].recorded.get(from.shard)
      all {
        recorded.keys().contains(number),
        shards' = shards.set(s, { ...h, brought: h.brought.put(number, recorded.get(number)) }),
      },
      record' = { ...record, came: record.came.union(Set({
        shard: s, number: number, serial: h.expected.get(number),
      })) },
      shown' = shown, directory' = directory, errands' = errands, reserved' = reserved, moves' = moves,
      copies' = copies, sent' = sent, taken' = taken, paid' = paid, erased' = erased, till' = till,
      over' = over,
    }

  /// Shard `s` takes the space `number` it expects, as it was when the
  /// move `serial` gave it, but for what it holds if it is brought back.
  action land(s: int, number: int, serial: int): bool =
    val h = shards.get(s)
    val tenant = copies.get(serial).tenant
    val isBack = h.recalled.keys().contains(number)
    // What it held may cost more to hold than what it did until now, for which
    // it kept enough aside.
    val there =
      if (isBack) { ...tenant, data: h.brought.get(number), idle: Keep + 1 } else tenant
    all {
      h.expected.keys().contains(number),
      copies.keys().contains(serial),
      copies.get(serial).number == number,
      h.expected.get(number) == serial,
      shards' = shards.set(s, {
        ...h,
        tenants: h.tenants.put(number, { ...there, since: serial }),
        expected: without(h.expected, number),
        recalled: without(h.recalled, number),
        brought: without(h.brought, number),
      }),
      record' = if (isBack) {
        ...record,
        holds: record.holds.set(number, record.moments[h.recalled.get(number).moment].held.get(number)),
        returned: record.returned.union(Set(number)),
      } else record,
      shown' = shown.union(Set({ shard: s, number: number, since: serial })),
      directory' = directory, errands' = errands, reserved' = reserved, moves' = moves, copies' = copies,
      sent' = sent, taken' = taken, paid' = paid, erased' = erased, till' = till, over' = over,
    }

  /// What shard `s` holds of each space, or kept of it when it gave it.
  def holding(s: int): int -> (int -> int) =
    val h = shards.get(s)
    h.tenants.keys().union(h.given.keys()).mapBy(n =>
      if (h.tenants.keys().contains(n)) h.tenants.get(n).data
      else copies.get(h.given.get(n)).tenant.data)

  /// A second of the shards' clocks begins. One that came to a shard by then was
  /// there, as the directory knows by when that shard says it came, also where it
  /// learns so later; any other was where the directory has it.
  action mark: bool = all {
    record.moments.length() < MostMoments,
    record' = { ...record, moments: record.moments.append({
      recorded: shards.keys().mapBy(s => holding(s)),
      places: directory.keys().mapBy(n =>
        val taker = directory.get(n).to
        val came = directory.get(n).stage == "moving" and
          shown.contains({ shard: taker, number: n, since: directory.get(n).serial })
        if (came) taker else directory.get(n).shard),
      held: record.holds,
    }) },
    shards' = shards, shown' = shown, directory' = directory, errands' = errands, reserved' = reserved,
    moves' = moves, copies' = copies, sent' = sent, taken' = taken, paid' = paid, erased' = erased,
    till' = till, over' = over,
  }

  /// A block of shard `s` holds the write `id`, for the space `number`.
  action take(s: int, id: int, number: int): bool =
    val h = shards.get(s)
    val after = judged(h, s, sent[id], id, number)
    val took = after.receipts != h.receipts
    val own = took and h.tenants.get(number).left > 0
    all {
      shards' = shards.set(s, after),
      taken' = if (took) taken.append({
        id: id, number: number, since: h.tenants.get(number).since,
      }) else taken,
      paid' = if (own) paid.setBy(number, p => p + 1) else paid,
      record' = if (took) {
        ...record, holds: record.holds.setBy(number, held => held.put(sent[id].key, id)),
      } else record,
      directory' = directory, errands' = errands, reserved' = reserved, moves' = moves, copies' = copies, shown' = shown,
      sent' = sent, erased' = erased, till' = till, over' = over,
    }

  /// Shard `s`, which holds the space `number`, takes the cashier's word
  /// that `sum` was paid for it, unless it ended.
  action deposit(s: int, number: int, sum: int): bool =
    val h = shards.get(s)
    all {
      h.tenants.keys().contains(number),
      sum > h.tenants.get(number).paid,
      h.tenants.get(number).standing != "ended",
      shards' = shards.set(s, { ...h, tenants: h.tenants.setBy(number, t =>
        val after = { ...t, paid: sum }
        if (owes(after)) after else { ...after, standing: "good", waited: 0, broke: 0 }) }),
      till' = {
        signed: till.signed.union(Set({ number: number, sum: sum })),
        took: till.took.put(number, if (sum > took(number)) sum else took(number)),
      },
      directory' = directory, errands' = errands, reserved' = reserved, moves' = moves, copies' = copies, shown' = shown,
      sent' = sent, taken' = taken, paid' = paid, erased' = erased, over' = over, record' = record,
    }

  /// Shard `s` sees to it that the space `number` owes: it writes it down,
  /// or that it ended, once it owes for long enough since.
  action due(s: int, number: int): bool =
    val h = shards.get(s)
    val t = h.tenants.get(number)
    val ends = t.standing == "owing"
    all {
      h.tenants.keys().contains(number),
      owes(t),
      t.standing != "ended",
      ends implies t.waited >= Grace,
      shards' = shards.set(s, { ...h, tenants: h.tenants.set(number, {
        ...t, standing: if (ends) "ended" else "owing",
      }) }),
      over' = if (ends) { ...over, ended: over.ended.union(Set({ shard: s, number: number })) }
        else over,
      record' = record,
      directory' = directory, errands' = errands, reserved' = reserved, moves' = moves, copies' = copies, shown' = shown,
      sent' = sent, taken' = taken, paid' = paid, erased' = erased, till' = till,
    }

  /// The clock of shard `s` ticks: the shares are whole again, and what it
  /// holds costs.
  action tick(s: int): bool =
    val h = shards.get(s)
    all {
      shards' = shards.set(s, {
        ...h,
        spare: Spare,
        tenants: h.tenants.keys().mapBy(n =>
          val t = h.tenants.get(n)
          {
            ...t, left: Share, cost: t.cost + weight(t.data.keys()), idle: t.idle + 1,
            waited: if (t.standing == "owing") t.waited + 1 else t.waited,
            broke: if (owes(t)) t.broke + 1 else 0,
          }),
      }),
      paid' = paid.keys().mapBy(n => if (h.tenants.keys().contains(n)) 0 else paid.get(n)),
      directory' = directory, errands' = errands, reserved' = reserved, moves' = moves, copies' = copies, shown' = shown,
      sent' = sent, taken' = taken, erased' = erased, till' = till, over' = over, record' = record,
    }

  /// Someone sends `w`.
  action send(w: Write): bool = all {
    sent.length() < MostWrites,
    sent' = sent.append(w),
    directory' = directory, errands' = errands, reserved' = reserved, moves' = moves, copies' = copies, shown' = shown,
    shards' = shards, taken' = taken, paid' = paid, erased' = erased, till' = till, over' = over, record' = record,
  }

  action init = all {
    directory' = Map(),
    errands' = Map(),
    moves' = 0,
    reserved' = Map(),
    shards' = Commons.mapBy(_ => Empty),
    copies' = Map(),
    shown' = Set(),
    sent' = List(),
    taken' = List(),
    paid' = Map(),
    erased' = Set(),
    till' = { signed: Set(), took: Map() },
    over' = { ended: Set(), asked: Set() },
    record' = { moments: List(), came: Set(), holds: Map(), returned: Set() },
  }

  /// Steps in which spaces move, are written to by their owners and are
  /// asked nothing else, so that random runs see many move, and move back.
  action roam = any {
    nondet name = Names.oneOf()
    nondet owner = Owners.oneOf()
    nondet s = Commons.oneOf()
    open(name, owner, s),
    all {
      directory != Map(),
      nondet number = directory.keys().oneOf()
      nondet taker = Commons.oneOf()
      any { move(number, taker), reserve(number, taker) },
    },
    all {
      directory != Map(),
      nondet number = directory.keys().oneOf()
      any { settle(number), clear(number) },
    },
    mark,
    all {
      directory != Map(),
      nondet number = directory.keys().oneOf()
      any { replace(number), keep(number) },
    },
    all {
      directory != Map(),
      record.moments.length() > 0,
      nondet number = directory.keys().oneOf()
      nondet taker = Commons.oneOf()
      nondet moment = record.moments.indices().oneOf()
      recall(number, taker, moment),
    },
    all {
      directory != Map(),
      nondet s = shards.keys().oneOf()
      nondet number = directory.keys().oneOf()
      bring(s, number),
    },
    all {
      directory != Map(),
      nondet number = directory.keys().oneOf()
      nondet sum = Sums.oneOf()
      deposit(directory.get(number).shard, number, sum),
    },
    nondet s = shards.keys().oneOf()
    any { runs(s), share(s) },
    all {
      copies != Map(),
      nondet serial = copies.keys().oneOf()
      val number = copies.get(serial).number
      land(directory.get(number).to, number, serial),
    },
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
        move(number, taker), settle(number), clear(number), bury(number), lapse(number),
        // Seldom, so that most live long enough to be written to.
        nondet mood = 1.to(8).oneOf()
        any {
          all { mood == 1, erase(number) },
          all { mood == 2, reserve(number, taker) },
        },
      },
    },
    nondet s = shards.keys().oneOf()
    nondet mood = 1.to(8).oneOf()
    if (mood == 1) share(s) else runs(s),
    mark,
    all {
      directory != Map(),
      nondet number = directory.keys().oneOf()
      any { replace(number), keep(number) },
    },
    all {
      directory != Map(),
      record.moments.length() > 0,
      nondet number = directory.keys().oneOf()
      nondet taker = Commons.oneOf()
      nondet moment = record.moments.indices().oneOf()
      recall(number, taker, moment),
    },
    all {
      directory != Map(),
      nondet s = shards.keys().oneOf()
      nondet number = directory.keys().oneOf()
      bring(s, number),
    },
    all {
      copies != Map(),
      nondet serial = copies.keys().oneOf()
      nondet s = shards.keys().oneOf()
      land(s, copies.get(serial).number, serial),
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
    all {
      directory != Map(),
      nondet number = directory.keys().oneOf()
      nondet s = shards.keys().oneOf()
      due(s, number),
    },
    // The cashier says what was paid, or someone what the cashier once did.
    all {
      directory != Map(),
      nondet number = directory.keys().oneOf()
      nondet sum = Sums.oneOf()
      nondet s = shards.keys().oneOf()
      deposit(s, number, sum),
    },
    all {
      till.signed != Set(),
      nondet said = till.signed.oneOf()
      nondet s = shards.keys().oneOf()
      deposit(s, said.number, said.sum),
    },
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// The shards that hold the space `number`.
  def holders(number: int): Set[int] =
    shards.keys().filter(s => shards.get(s).tenants.keys().contains(number))

  /// The moves by which `number` is on its way: a shard gave it and keeps
  /// it, and its taker expects it still or has yet to.
  def underWay(number: int): Set[int] = copies.keys().filter(serial => and {
    copies.get(serial).number == number,
    shards.keys().exists(s =>
      val given = shards.get(s).given
      given.keys().contains(number) and given.get(number) == serial),
    errands.keys().exists(s =>
      val asks = errands.get(s)
      asks.indices().exists(i => and {
        Set("expect", "recall").contains(asks[i].kind),
        asks[i].serial == serial,
        or {
          i >= shards.get(s).ran,
          and {
            shards.get(s).expected.keys().contains(number),
            shards.get(s).expected.get(number) == serial,
          },
        },
      })),
  })

  def count(number: int): int =
    taken.foldl(0, (acc, t) => if (t.number == number) acc + 1 else acc)

  /// Whether `tenant` is all `number` should be: what was written to it,
  /// last, or what it held when it was brought back and since, and as many writes as were taken, and a share that only its
  /// own writes took from.
  def entire(number: int, tenant: Tenant): bool = and {
    tenant.owner == directory.get(number).owner,
    tenant.data == record.holds.get(number),
    tenant.used == count(number),
    tenant.left == Share - paid.get(number),
  }

  //= docs/shared-shards.md#where-spaces-go
  //# Data, owner and usage stay the same, and clients find the new place
  //# without a change.
  //= docs/shared-shards.md#take-a-space-back
  //# The space then holds what it held at that moment
  //= docs/shared-shards.md#take-a-space-back
  //# the other spaces on its shard stay as
  //# they are
  /// One place holds a space, from when it is opened until it is
  /// erased, and none after; and nothing of it is lost on the way.
  val kept: bool = directory.keys().forall(n =>
    val opened = paid.keys().contains(n)
    val places = holders(n).size() + underWay(n).size()
    and {
      places == (if (opened and not(erased.contains(n))) 1 else 0),
      holders(n).forall(s => entire(n, shards.get(s).tenants.get(n))),
      underWay(n).forall(serial => entire(n, copies.get(serial).tenant)),
    })

  //= docs/shared-shards.md#use-a-space
  //# Only that key reads, writes and erases it.
  /// No write applied but one its owner signed for the space, and none
  /// twice.
  val asOwnersAsked: bool = and {
    taken.indices().forall(i =>
      val w = sent[taken[i].id]
      w.number == taken[i].number and w.signer == directory.get(w.number).owner),
    taken.indices().map(i => taken[i].id).size() == taken.length(),
  }

  //= docs/shared-shards.md#use-a-space
  //# `erase` deletes everything in it for good.
  /// Nothing is left of a space the directory calls gone, on any
  /// shard.
  val gone: bool = directory.keys().forall(n => directory.get(n).stage == "gone" implies
    shards.keys().forall(s => and {
      not(shards.get(s).tenants.keys().contains(n)),
      not(shards.get(s).expected.keys().contains(n)),
      not(shards.get(s).given.keys().contains(n)),
    }))

  /// A shard has one record of a space: it holds it, or expects it, or
  /// gave it.
  val single: bool = shards.keys().forall(s =>
    val h = shards.get(s)
    and {
      h.recalled.keys().subseteq(h.expected.keys()),
      h.brought.keys().subseteq(h.recalled.keys()),
      h.tenants.keys().intersect(h.expected.keys()) == Set(),
      h.tenants.keys().intersect(h.given.keys()) == Set(),
      h.expected.keys().intersect(h.given.keys()) == Set(),
    })

  //= docs/shared-shards.md#give-a-space-a-shard-of-its-own
  //# After that no other space can be opened on shard 93 or moved to it, and
  //# the nodes do not move this one away by themselves.
  /// A shard that is reserved holds no other space, and expects none, but for
  /// what it was to bring back and is told to erase.
  val alone: bool = reserved.keys().forall(s =>
    val h = shards.get(s)
    val expected = h.expected.keys().filter(n => directory.get(n).behind.shard != s)
    h.tenants.keys().union(expected).subseteq(Set(reserved.get(s))))

  //= docs/shared-shards.md#limits
  //# one busy space does not hold up the others
  /// The writes past the shares never take more than there is for all.
  val within: bool = shards.keys().forall(s => and {
    shards.get(s).spare >= 0,
    shards.get(s).tenants.keys().forall(n => shards.get(s).tenants.get(n).left >= 0),
  })

  //= docs/shared-shards.md#charge-for-it
  //# telling it twice does not count twice
  /// What was paid for a space is what the cashier said last, wherever it
  /// went since.
  val credited: bool = shards.keys().forall(s =>
    val tenants = shards.get(s).tenants
    tenants.keys().forall(n => tenants.get(n).paid == took(n)))

  //= docs/shared-shards.md#charge-for-it
  //# When what is left covers only `<days>` more of storing what is there,
  //# writes are refused.
  /// One that nobody writes to nor pays for any more is paid for until
  /// `Keep` ticks after its last write.
  val lasting: bool = shards.keys().forall(s =>
    val tenants = shards.get(s).tenants
    tenants.keys().forall(n =>
      val t = tenants.get(n)
      t.used > 0 and t.idle <= Keep implies t.paid - t.cost >= weight(t.data.keys()) * (Keep - t.idle)))

  /// Whether `t`, if it ended, owed for as long as it was to.
  pure def fair(t: Tenant): bool =
    t.standing == "ended" implies and { owes(t), t.waited >= Grace, t.broke >= Grace }

  //= docs/shared-shards.md#charge-for-it
  //# that many days after the balance reached zero, the nodes delete it
  /// None ends but one that owed for as long since its shard wrote that down;
  /// and what ended does not come back.
  val warned: bool = and {
    shards.keys().forall(s =>
      val tenants = shards.get(s).tenants
      tenants.keys().forall(n => fair(tenants.get(n)))),
    copies.keys().forall(serial => fair(copies.get(serial).tenant)),
    over.ended.forall(e =>
      val tenants = shards.get(e.shard).tenants
      tenants.keys().contains(e.number) implies tenants.get(e.number).standing == "ended"),
  }

  /// Only one whose owner asked for it, or that ended, is ever erased.
  val meant: bool = directory.keys().forall(n =>
    Set("erasing", "gone").contains(directory.get(n).stage) implies or {
      over.asked.contains(n),
      over.ended.exists(e => e.number == n),
    })

  //= docs/shared-shards.md#where-spaces-go
  //# Data, owner and usage stay the same, and clients find the new place
  //# without a change.
  /// Where the directory sends a space's clients holds it, once the
  /// shard ran its errands.
  val found: bool = directory.keys().forall(n =>
    val entry = directory.get(n)
    entry.stage == "open" implies {
      val h = shards.get(entry.shard)
      or {
        ahead(entry.shard).length() > 0,
        h.tenants.keys().contains(n),
      }
    })

  /// False once a write that was taken comes back to its shard, which
  /// holds the space again after it was elsewhere.
  val noneReturned: bool = not(taken.indices().exists(i =>
    val w = sent[taken[i].id]
    and {
      holders(w.number).contains(w.shard),
      shards.get(w.shard).tenants.get(w.number).since > taken[i].since,
    }))
  /// False once writes of one space were taken on two shards.
  val noneFollowed: bool = not(taken.indices().exists(i => taken.indices().exists(j =>
    taken[i].number == taken[j].number and sent[taken[i].id].shard != sent[taken[j].id].shard)))
  /// False once one was refused for want of share and allowance, next to a
  /// neighbour that has its share still.
  val noneCrowded: bool = not(shards.keys().exists(s =>
    val h = shards.get(s)
    h.spare == 0 and h.tenants.keys().exists(n => h.tenants.get(n).left == 0) and
      h.tenants.keys().exists(n => h.tenants.get(n).left > 0)))

  /// False once one was refused for want of credits, which it had before.
  val noneBroke: bool = not(shards.keys().exists(s =>
    val tenants = shards.get(s).tenants
    tenants.keys().exists(n =>
      val t = tenants.get(n)
      and { t.data != Map(), Keys.forall(key => not(affords(t, key))) })))

  /// False once a space moved to the shard it has to itself.
  val noneReserved: bool = not(reserved.keys().exists(s =>
    val tenants = shards.get(s).tenants
    tenants.keys().contains(reserved.get(s)) and tenants.get(reserved.get(s)).since > 0))

  /// False once a space was brought back to where it held something else than
  /// its writers wrote last.
  val noneBroughtBack: bool = record.returned.forall(n => holders(n).forall(s =>
    shards.get(s).tenants.get(n).data.keys() == taken.indices()
      .filter(i => taken[i].number == n).map(i => sent[taken[i].id].key)))

  val safety: bool = and {
    kept, asOwnersAsked, gone, single, alone, within, credited, lasting, warned,
    meant, found,
  }
}

/// Two shared shards, two owners, and three spaces, moves and writes of
/// each kind at most.
module s2n3 {
  import tenancies(
    Owners = Set("ann", "bob"), Names = Set("x", "y"), MaxKey = 2,
    Shared = 2, Share = 1, Spare = 1, Frame = 1, Keep = 2, Grace = 2, Sums = Set(6, 12, 30),
    MostSpaces = 3, MostMoves = 3, MostWrites = 5, MostMoments = 2,
  ).*

  pure def write(by: str, s: int, number: int, key: int): Write =
    { by: by, signer: by, shard: s, number: number, key: key }

  /// Ann's space 1 and Bob's space 2 share shard 1, and are paid for.
  run sharedTest =
    init
      .then(open("x", "ann", 1))
      .then(runs(1))
      .then(open("y", "bob", 1))
      .then(runs(1))
      .expect(shards.get(1).tenants.keys() == Set(1, 2) and safety)
      .then(deposit(1, 1, 30))
      .then(deposit(1, 2, 30))

  /// Each writes the same key of their own, and neither sees the other's.
  run apartTest =
    sharedTest
      .then(send(write("ann", 1, 1, 1)))
      .then(send(write("bob", 1, 2, 1)))
      .then(take(1, 0, 1))
      .then(take(1, 1, 2))
      .expect(shards.get(1).tenants.get(1).data == Map(1 -> 0))
      .expect(shards.get(1).tenants.get(2).data == Map(1 -> 1) and safety)

  /// Nobody writes to another's space, under their own name or the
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

  /// Nor does a member put a write in another space of the same owner.
  run astrayTest =
    init
      .then(open("x", "ann", 1))
      .then(runs(1))
      .then(open("y", "ann", 1))
      .then(runs(1))
      .then(deposit(1, 1, 30))
      .then(deposit(1, 2, 30))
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

  /// Ann's space takes writes once it is paid for, for as long as it
  /// keeps two ticks of what it holds; and then holds it for those.
  run paidTest =
    init
      .then(open("x", "ann", 1))
      .then(runs(1))
      .then(send(write("ann", 1, 1, 1)))
      .then(send(write("ann", 1, 1, 2)))
      .then(send(write("ann", 1, 1, 1)))
      .then(take(1, 0, 1))
      .expect(taken == List() and safety)
      .then(deposit(1, 1, 6))
      .then(take(1, 0, 1))
      .expect(taken.length() == 1 and safety)
      // It has five left: too few to keep six for two keys and itself.
      .then(take(1, 1, 1))
      .expect(taken.length() == 1 and safety)
      .then(take(1, 2, 1))
      .expect(taken.length() == 2 and not(noneBroke) and safety)
      .then(tick(1))
      .then(tick(1))
      .expect(shards.get(1).tenants.get(1).cost == 6 and safety)

  /// What the cashier says is what was paid in all.
  run paidMoreTest =
    init
      .then(open("x", "ann", 1))
      .then(runs(1))
      .then(deposit(1, 1, 6))
      .then(deposit(1, 1, 12))
      .expect(shards.get(1).tenants.get(1).paid == 12 and safety)

  /// What the cashier said before pays nothing more, and less than that takes
  /// nothing back.
  run paidOnceTest = sharedTest.then(deposit(1, 1, 30)).fail()
  run paidLateTest = sharedTest.then(deposit(1, 1, 12)).fail()

  /// Ann's space holds a key for which nothing is left, and shard 1 wrote
  /// it down.
  run owingTest =
    init
      .then(open("x", "ann", 1))
      .then(runs(1))
      .then(send(write("ann", 1, 1, 1)))
      .then(deposit(1, 1, 6))
      .then(take(1, 0, 1))
      .then(tick(1))
      .then(tick(1))
      .then(tick(1))
      .then(due(1, 1))
      .expect(shards.get(1).tenants.get(1).standing == "owing" and safety)

  /// It does not owe while anything is left.
  run owesLaterTest =
    init
      .then(open("x", "ann", 1))
      .then(runs(1))
      .then(send(write("ann", 1, 1, 1)))
      .then(deposit(1, 1, 6))
      .then(take(1, 0, 1))
      .then(tick(1))
      .then(tick(1))
      .then(due(1, 1))
      .fail()

  /// An empty one that nobody pays for goes the same way, and its name with it.
  run emptyOwesTest = init.then(open("x", "ann", 1)).then(runs(1)).then(due(1, 1))
    .expect(shards.get(1).tenants.get(1).standing == "owing" and safety)
  run emptyLapsesTest =
    emptyOwesTest.then(tick(1)).then(tick(1)).then(due(1, 1)).then(lapse(1)).then(runs(1))
      .then(bury(1)).then(open("x", "bob", 1))
      .expect(directory.get(1).stage == "gone" and directory.get(2).owner == "bob" and safety)
  run emptyPaidTest =
    init.then(open("x", "ann", 1)).then(runs(1)).then(deposit(1, 1, 6)).then(tick(1))
      .then(due(1, 1)).fail()
  run emptyRunsOutTest =
    init.then(open("x", "ann", 1)).then(runs(1)).then(deposit(1, 1, 2)).then(tick(1))
      .then(tick(1)).then(due(1, 1))
      .expect(shards.get(1).tenants.get(1).standing == "owing" and safety)

  /// It ends two ticks later, and is erased then, though its owner never asked.
  run endedTest = owingTest.then(tick(1)).then(tick(1)).then(due(1, 1))
    .expect(shards.get(1).tenants.get(1).standing == "ended" and safety)
  run lapsedTest = endedTest.then(lapse(1)).then(runs(1)).then(bury(1))
    .expect(directory.get(1).stage == "gone" and holders(1) == Set() and safety)
  run endsLaterTest = owingTest.then(tick(1)).then(due(1, 1)).fail()
  run lapsesLaterTest = owingTest.then(lapse(1)).fail()

  /// What was paid until then keeps it, and it owes anew after that, for as
  /// long again.
  run redeemedTest = owingTest.then(tick(1)).then(tick(1)).then(deposit(1, 1, 12))
    .expect(shards.get(1).tenants.get(1).standing == "good" and safety)
  run paidTooLittleTest = owingTest.then(tick(1)).then(tick(1)).then(deposit(1, 1, 9))
    .expect(shards.get(1).tenants.get(1).standing == "owing" and safety)
  run owingAgainTest = redeemedTest.then(tick(1)).then(due(1, 1))
    .expect(shards.get(1).tenants.get(1).standing == "owing" and safety)
  run endsNoSoonerTest = owingAgainTest.then(tick(1)).then(due(1, 1)).fail()

  /// Nothing is taken for one that ended.
  run endedForGoodTest = endedTest.then(deposit(1, 1, 30)).fail()

  /// It ends on the shard it moves to by what the other wrote down.
  run owingElsewhereTest =
    owingTest
      .then(tick(1))
      .then(tick(1))
      .then(move(1, 2))
      .then(runs(1))
      .then(runs(2))
      .then(land(2, 1, 1))
      .then(settle(1))
      .then(due(2, 1))
      .then(lapse(1))
      .expect(directory.get(1).stage == "erasing" and safety)

  /// Ann's space moves to shard 2 after a write, and shard 1 keeps
  /// what it gave until the directory knows.
  run movedTest =
    sharedTest
      .then(send(write("ann", 1, 1, 1)))
      .then(take(1, 0, 1))
      .then(move(1, 2))
      .then(runs(2))
      .then(runs(1))
      .expect(holders(1) == Set() and underWay(1) == Set(1) and safety)
      .then(land(2, 1, 1))
      .then(settle(1))
      .expect(shards.get(2).tenants.get(1).data == Map(1 -> 0))
      .expect(directory.get(1).shard == 2 and shards.get(1).tenants.keys() == Set(2) and safety)
      .expect(shards.get(1).given == Map(1 -> 1))
      .then(runs(1))
      .then(clear(1))
      .expect(shards.get(1).given == Map() and holders(1) == Set(2) and safety)

  /// Ann's space held one key when a second began, and two since; shard 2 is to
  /// bring it back.
  run recalledTest =
    sharedTest
      .then(send(write("ann", 1, 1, 1)))
      .then(send(write("ann", 1, 1, 2)))
      .then(send(write("bob", 1, 2, 1)))
      .then(take(1, 0, 1))
      .then(mark)
      .then(take(1, 1, 1))
      .then(tick(1))
      .then(take(1, 2, 2))
      .then(recall(1, 2, 0))
      .then(runs(2))
      .expect(shards.get(1).tenants.get(1).data == Map(1 -> 0, 2 -> 1) and safety)

  /// It is what it was then, and Bob's is what it is.
  run broughtBackTest =
    recalledTest
      .then(bring(2, 1))
      .then(replace(1))
      .then(runs(1))
      .then(land(2, 1, 1))
      .then(settle(1))
      .expect(shards.get(2).tenants.get(1).data == Map(1 -> 0) and not(noneBroughtBack))
      .expect(shards.get(2).tenants.get(1).used == 2 and shards.get(2).tenants.get(1).paid == 30)
      .expect(shards.get(1).tenants.get(2).data == Map(1 -> 2) and safety)

  /// It goes on where it was until all came, also if it is to stay so.
  run replacedLaterTest = recalledTest.then(replace(1)).fail()
  run keptTest =
    recalledTest
      .then(bring(2, 1))
      .then(keep(1))
      .then(runs(2))
      .then(clear(1))
      .expect(shards.get(2) == { ...Empty, ran: 2 } and holders(1) == Set(1) and safety)
      .then(move(1, 2))
      .then(runs(1))
      .then(runs(2))
      .then(land(2, 1, 2))
      .expect(shards.get(2).tenants.get(1).data == Map(1 -> 0, 2 -> 1) and safety)
  run notKeptTwiceTest = recalledTest.then(keep(1)).then(keep(1)).fail()
  run keptTooLateTest = recalledTest.then(bring(2, 1)).then(replace(1)).then(keep(1)).fail()
  run recalledAloneTest =
    init.then(open("x", "ann", 1)).then(runs(1)).then(mark).then(reserve(1, 1))
      .then(recall(1, 2, 0)).fail()

  /// No other space gets the shard for itself to which it is to come.
  run recalledToAnotherTest =
    sharedTest.then(open("z", "bob", 2)).then(runs(2)).then(mark).then(recall(2, 2, 0))
      .then(reserve(3, 2)).fail()
  /// It waits until the one that gave it has erased it.
  run recalledTooSoonTest =
    sharedTest
      .then(move(1, 2))
      .then(runs(1))
      .then(runs(2))
      .then(land(2, 1, 1))
      .then(settle(1))
      .then(mark)
      .then(recall(1, 1, 0))
      .fail()

  /// It is brought back from the shard it came to right before, which the
  /// directory did not know then, with what was written to it there.
  run recalledFromWhereItLandedTest =
    sharedTest
      .then(send(write("ann", 2, 1, 1)))
      .then(move(1, 2))
      .then(runs(1))
      .then(runs(2))
      .then(mark)
      .then(land(2, 1, 1))
      .then(take(2, 0, 1))
      .then(mark)
      .then(settle(1))
      .then(runs(1))
      .then(clear(1))
      .then(recall(1, 1, 1))
      .then(runs(1))
      .then(bring(1, 1))
      .expect(shards.get(1).brought == Map(1 -> Map(1 -> 0)) and safety)

  /// So it is from the one that had given it and kept it, before it landed.
  run recalledFromItsGiverTest =
    sharedTest
      .then(send(write("ann", 1, 1, 1)))
      .then(take(1, 0, 1))
      .then(move(1, 2))
      .then(runs(1))
      .then(runs(2))
      .then(mark)
      .then(land(2, 1, 1))
      .then(settle(1))
      .then(runs(1))
      .then(clear(1))
      .then(recall(1, 1, 0))
      .then(runs(1))
      .then(bring(1, 1))
      .expect(shards.get(1).brought == Map(1 -> Map(1 -> 0)) and safety)

  /// Nobody writes to it where it was given, nor to what is on its way.
  run frozenTest =
    sharedTest
      .then(send(write("ann", 1, 1, 1)))
      .then(send(write("ann", 2, 1, 1)))
      .then(move(1, 2))
      .then(runs(1))
      .then(runs(2))
      .then(take(1, 0, 1))
      .then(take(2, 1, 1))
      .expect(taken == List() and safety)

  /// It comes back; the write it took before does not apply again.
  run returnedTest =
    movedTest
      .then(move(1, 1))
      .then(runs(1))
      .then(runs(2))
      .then(land(1, 1, 2))
      .expect(not(noneReturned))
      .then(tick(1))
      .then(take(1, 0, 1))
      .expect(taken.length() == 1 and holders(1) == Set(1) and safety)

  /// What an earlier move gave does not stand in for what a later one did.
  run oldCopyTest =
    returnedTest
      .then(settle(1))
      .then(runs(2))
      .then(clear(1))
      .then(move(1, 2))
      .then(runs(2))
      .then(land(2, 1, 1))
      .fail()

  /// Nor does a proof that the taker held it before.
  run oldProofTest = movedTest.then(move(1, 1)).then(settle(1)).fail()

  /// Nothing else is asked of a space on its way.
  run oneMoveAtATimeTest = sharedTest.then(move(1, 2)).then(move(1, 2)).fail()
  run notReservedOnTheWayTest = sharedTest.then(move(1, 2)).then(reserve(1, 2)).fail()
  run noEraseOnTheWayTest = sharedTest.then(move(1, 2)).then(erase(1)).fail()

  /// It is there only once it landed.
  run settleWaitsTest =
    sharedTest.then(move(1, 2)).then(runs(1)).then(runs(2)).then(settle(1)).fail()

  /// Ann's space at shard 2, which shard 1 still keeps as it gave it.
  run keptBehindTest =
    sharedTest
      .then(move(1, 2))
      .then(runs(1))
      .then(runs(2))
      .then(land(2, 1, 1))
      .then(settle(1))
      .expect(shards.get(1).given == Map(1 -> 1) and safety)

  /// It does not move on, but may be erased, which is not done while shard 1
  /// keeps it.
  run movesOnLaterTest = keptBehindTest.then(move(1, 1)).fail()
  run reservedLaterTest = keptBehindTest.then(erase(2)).then(runs(1)).then(runs(1)).then(bury(2))
    .then(clear(1)).then(reserve(1, 1)).expect(directory.get(1).stage == "moving" and safety)
  run reservedTooSoonTest = keptBehindTest.then(erase(2)).then(runs(1)).then(runs(1)).then(bury(2))
    .then(reserve(1, 1)).fail()
  run clearWaitsTest = keptBehindTest.then(clear(1)).fail()
  run buryWaitsTest = keptBehindTest.then(erase(1)).then(runs(2)).then(bury(1)).fail()
  run erasedBothTest =
    keptBehindTest
      .then(erase(1))
      .then(runs(2))
      .then(runs(1))
      .then(clear(1))
      .then(bury(1))
      .expect(directory.get(1).stage == "gone" and safety)

  /// Ann's space gets shard 2 to itself, and Bob's stays.
  run reservedTest =
    sharedTest
      .then(send(write("ann", 1, 1, 1)))
      .then(take(1, 0, 1))
      .then(reserve(1, 2))
      .then(runs(1))
      .then(runs(2))
      .then(land(2, 1, 1))
      .then(settle(1))
      .expect(directory.get(1).shard == 2 and shards.get(2).tenants.get(1).data == Map(1 -> 0))
      .expect(holders(2) == Set(1) and safety)

  /// What the shard it left took is not taken again by the one it has.
  run reservedOnceTest = reservedTest.then(take(2, 0, 1))
    .expect(taken.length() == 1 and safety)

  /// One that is alone on its shard already has it reserved as it is.
  run reservedInPlaceTest =
    init
      .then(open("x", "ann", 1))
      .then(reserve(1, 1))
      .then(runs(1))
      .expect(directory.get(1).stage == "open" and moves == 0 and safety)

  /// Nobody else is placed on the shard, from when it is reserved, nor is it
  /// anyone's where others are or are to be.
  run nobodyMovesInTest = reservedTest.then(move(2, 2)).fail()
  run nobodyOpensThereTest = reservedTest.then(open("z", "bob", 2)).fail()
  run nobodyTakesItTest = reservedTest.then(reserve(2, 2)).fail()
  run notSharedYetTest = reservedTest.then(share(2)).fail()
  run othersAreThereTest = sharedTest.then(reserve(1, 1)).fail()
  run othersAreToBeThereTest = sharedTest.then(move(1, 2)).then(reserve(2, 2)).fail()

  /// Once it left, others are placed there again.
  run sharedAgainTest =
    init
      .then(open("x", "ann", 1))
      .then(runs(1))
      .then(reserve(1, 1))
      .then(erase(1))
      .then(runs(1))
      .then(bury(1))
      .then(share(1))
      .then(open("y", "bob", 1))
      .then(runs(1))
      .expect(shards.get(1).tenants.keys() == Set(2) and safety)

  /// An erased space is gone, and its name is free, with a new number.
  run erasedTest =
    sharedTest
      .then(send(write("ann", 1, 1, 1)))
      .then(erase(1))
      .then(runs(1))
      .then(bury(1))
      .expect(directory.get(1).stage == "gone" and holders(1) == Set() and safety)
      .then(open("x", "ann", 1))
      .then(runs(1))
      .expect(directory.get(1).stage == "gone" and directory.get(3).stage == "open")
      .then(take(1, 0, 3))
      .expect(taken == List() and safety)

  /// It is not called gone before its shard erased it.
  run erasedLaterTest = sharedTest.then(erase(1)).then(bury(1)).fail()

  /// A name in use is not given twice.
  run nameTakenTest = sharedTest.then(open("x", "bob", 2)).fail()
}
