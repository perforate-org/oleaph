// -*- mode: Bluespec; -*-

/// What apps ask of a daemon, each asked once, in order, and never lost.
///
/// An app asks a daemon with a mail. The mail is stored on the app's shard,
/// in its outbox, in the same write as what the call that sent it wrote.
/// The shard's leader brings it to the daemon's mailbox, which is in the
/// daemon's Plot. The daemon's program does what it asks, one mail at a
/// time, and what came of it is kept in place of the mail: a reply, or that
/// the daemon gave it up, or that nobody did it in time. That goes back to
/// the app's shard, which hands it to the app and takes the mail out of its
/// outbox in one write. Only then does the mailbox forget it.
///
/// A Byzantine fault tolerant shard has no leader that the mailbox would
/// believe, and its members may be nobody the daemon's space lets in. There
/// the daemon's runner comes for the mails: it has a member show, with a proof,
/// what the outbox held at some moment, brings all of that to the mailbox in
/// one write, and sends back what came of each. A member may show an old
/// moment. So the runner never takes an outbox for the last word that a mail
/// is gone: only what the shard makes of what is sent back tells that. And if
/// no runner comes for long after a mail's time is over, the shard gives the
/// mail up, and the app is told that nobody knows what came of it.
///
/// Every step may be repeated, by a leader that was replaced or one that
/// heard no answer. No clock decides whether a mail was brought before. It
/// is told by its number:
///
/// - A shard numbers the mails it sends to the daemon 1, 2, 3 and so on, in
///   a line of its own.
/// - It brings its mails in the order it sent them, the next one after it
///   heard that the last arrived. (The code brings many at a time, which
///   arrive in order in one write.)
/// - A split gives each half the mails of its own keys, with the numbers
///   they have. The new half sends further ones in a new line. A join puts
///   the mails of both together.
/// - So the numbers of a line may arrive out of order, from the two halves.
///   The mailbox keeps for each line the number up to which all arrived,
///   and those beyond that arrived too. All of a line arrive in the end, so
///   that little is kept.
///
/// The space of either may sync its disks only every so often. When the power
/// of a majority of its nodes goes, a shard stands again as their disks had
/// it, and has forgotten what it did since. So each goes by what it heard of
/// the other only if the disks hold it: the leader brings a mail once they
/// hold that it was sent, hears that it arrived, and what came of it, once
/// those of the mailbox hold that, and has the mailbox forget it once they
/// hold that the app was told (`Outbox::firm` and `OleaphMailbox` in
/// `crates/access/lenticel/src/mail`). A Byzantine fault tolerant shard always
/// syncs what it orders.
///
/// The model:
///
/// - One daemon, and two shards that may hold the keys of the app. At first
///   one holds them all.
/// - What came of a mail is not told apart: whether the program replied,
///   failed or was too late, it is over, once.
/// - A copy of anything sent once may come at any time, any number of
///   times, or never.
module mailbox {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The keys that the calls which send mails have.
  const Keys: Set[int]
  /// The keys that go to the other shard in a split.
  const Upper: Set[int]
  /// How many mails are sent.
  const MaxMails: int
  /// How many times the shard splits.
  const MaxSplits: int

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// A mail: `id` tells the mails of the model apart, in the order they
  /// were sent, and no shard decides by it.
  type Mail = { id: int, key: int, line: int, number: int }

  /// What the mailbox holds.
  type Box = { arrived: int -> Arrived, waiting: List[Mail], arrivals: List[Mail] }

  /// The shards, as the variables of these names are.
  type Sides = {
    holder: int -> int,
    lines: int -> int,
    lineCount: int,
    last: int -> int,
    outbox: int -> Set[Mail],
    heard: int -> Set[Mail],
    mails: int,
    lapsed: Set[int],
    handed: int -> int,
  }

  /// The mailbox, and what was done with its mails.
  type Desk = {
    arrived: int -> Arrived,
    waiting: List[Mail],
    over: Set[Mail],
    arrivals: List[Mail],
    done: int -> int,
  }

  /// What of a line arrived: all up to `floor`, and those `beyond`.
  type Arrived = { floor: int, beyond: Set[int] }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The shard that holds each key.
  var holder: int -> int
  /// The line of each shard.
  var lines: int -> int
  /// How many lines there are.
  var lineCount: int
  /// The last number each shard gave in its line.
  var last: int -> int
  /// The mails of each shard's outbox.
  var outbox: int -> Set[Mail]
  /// The mails each shard heard had arrived.
  var heard: int -> Set[Mail]
  /// How many mails were sent.
  var mails: int
  /// The mails on their way, each of which may come any number of times.
  var brought: Set[Mail]
  /// What members can show that outboxes held at some moment.
  var shown: Set[Set[Mail]]
  /// The mails that their shard gave up.
  var lapsed: Set[int]
  /// What the mailbox knows of each line.
  var arrived: int -> Arrived
  /// The mails that wait for the program, in the order they arrived.
  var waiting: List[Mail]
  /// The mails that are over, until their shard took what came of them.
  var over: Set[Mail]
  /// What came of mails, on its way back.
  var returned: Set[Mail]
  /// Every mail that arrived, in order.
  var arrivals: List[Mail]
  /// How many times each mail was done, and handed back to the app.
  var done: int -> int
  var handed: int -> int
  /// The shards, and the mailbox, as the disks hold them.
  var keptSides: Sides
  var keptDesk: Desk

  // ------------------------------------------------------------------
  // Rules
  // ------------------------------------------------------------------

  /// What is known of a line before its first mail.
  pure val Nothing: Arrived = { floor: 0, beyond: Set() }

  /// Whether the mail of `number` arrived.
  pure def isKnown(known: Arrived, number: int): bool =
    number <= known.floor or known.beyond.contains(number)

  /// What is known once `number` arrived too.
  pure def including(known: Arrived, number: int): Arrived = {
    val beyond = known.beyond.union(Set(number))
    // The last with none missing between the floor and it.
    val floor = 1.to(MaxMails).filter(n => and {
      n > known.floor,
      1.to(MaxMails).forall(m => (known.floor < m and m <= n) implies beyond.contains(m)),
    }).fold(known.floor, (most, n) => if (n > most) n else most)
    { floor: floor, beyond: beyond.filter(n => n > floor) }
  }

  /// The mailbox once `mail` is brought to it.
  pure def taking(box: Box, mail: Mail): Box = {
    val known = box.arrived.get(mail.line)
    if (isKnown(known, mail.number)) box else {
      arrived: box.arrived.set(mail.line, including(known, mail.number)),
      waiting: box.waiting.append(mail),
      arrivals: box.arrivals.append(mail),
    }
  }

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action noneSynced: bool = all { keptSides' = keptSides, keptDesk' = keptDesk }

  action sidesAre(it: Sides): bool = all {
    holder' = it.holder,
    lines' = it.lines,
    lineCount' = it.lineCount,
    last' = it.last,
    outbox' = it.outbox,
    heard' = it.heard,
    mails' = it.mails,
    lapsed' = it.lapsed,
    handed' = it.handed,
  }

  action deskIs(it: Desk): bool = all {
    arrived' = it.arrived,
    waiting' = it.waiting,
    over' = it.over,
    arrivals' = it.arrivals,
    done' = it.done,
  }

  /// The shards become `it`, and their disks hold that.
  action sidesBecome(it: Sides): bool =
    all { sidesAre(it), keptSides' = it, keptDesk' = keptDesk }

  val sides: Sides = {
    holder: holder,
    lines: lines,
    lineCount: lineCount,
    last: last,
    outbox: outbox,
    heard: heard,
    mails: mails,
    lapsed: lapsed,
    handed: handed,
  }

  val desk: Desk =
    { arrived: arrived, waiting: waiting, over: over, arrivals: arrivals, done: done }

  action noneOnItsWay: bool = all { brought' = brought, shown' = shown, returned' = returned }

  /// The disks of the shards are synced.
  action syncSides: bool = all {
    keptSides' = sides,
    keptDesk' = keptDesk,
    sidesAre(sides),
    deskIs(desk),
    noneOnItsWay,
  }

  /// The disks of the mailbox's shard are synced.
  action syncDesk: bool = all {
    keptSides' = keptSides,
    keptDesk' = desk,
    sidesAre(sides),
    deskIs(desk),
    noneOnItsWay,
  }

  /// The power of the shards goes.
  action loseSides: bool = all { noneSynced, sidesAre(keptSides), deskIs(desk), noneOnItsWay }

  /// The power of the mailbox's shard goes.
  action loseDesk: bool = all { noneSynced, sidesAre(sides), deskIs(keptDesk), noneOnItsWay }

  action keysStay: bool = all { holder' = holder, lines' = lines, lineCount' = lineCount }

  action noneShown: bool = all { shown' = shown, lapsed' = lapsed }

  action boxStays: bool = all {
    arrived' = arrived,
    waiting' = waiting,
    over' = over,
    arrivals' = arrivals,
    done' = done,
  }

  /// A call at `key` sends a mail.
  action post(key: int): bool = {
    val shard = holder.get(key)
    val line = lines.get(shard)
    val number = last.get(shard) + 1
    all {
      mails < MaxMails,
      outbox' = outbox.setBy(shard, held =>
        held.union(Set({ id: mails, key: key, line: line, number: number }))
      ),
      last' = last.set(shard, number),
      mails' = mails + 1,
      heard' = heard,
      brought' = brought,
      returned' = returned,
      handed' = handed,
      noneShown,
      keysStay,
      boxStays,
      noneSynced,
    }
  }

  /// The leader of `shard` brings `mail`, the first that it did not hear
  /// arrived, once the disks hold that it was sent.
  action bring(shard: int, mail: Mail): bool = all {
    val unheard = outbox.get(shard).exclude(heard.get(shard))
    all {
      unheard.contains(mail),
      unheard.forall(other => mail.id <= other.id),
      keptSides.outbox.get(shard).contains(mail),
    },
    brought' = brought.union(Set(mail)),
    outbox' = outbox,
    last' = last,
    mails' = mails,
    heard' = heard,
    returned' = returned,
    handed' = handed,
    noneShown,
    keysStay,
    boxStays,
    noneSynced,
  }

  /// A copy of `mail` comes to the mailbox.
  action arrive(mail: Mail): bool = {
    val box = taking({ arrived: arrived, waiting: waiting, arrivals: arrivals }, mail)
    all {
      changes(box),
      noneShown,
    }
  }

  /// The mailbox becomes `box`, and nothing else changes but what is shown.
  action changes(box: Box): bool = all {
    arrived' = box.arrived,
    waiting' = box.waiting,
    arrivals' = box.arrivals,
    over' = over,
    done' = done,
    brought' = brought,
    outbox' = outbox,
    last' = last,
    mails' = mails,
    heard' = heard,
    returned' = returned,
    handed' = handed,
    keysStay,
    noneSynced,
  }

  /// A member shows what the outbox of `shard` holds, up to the mail `latest`.
  action show(shard: int, latest: int): bool = {
    val front = outbox.get(shard).filter(mail => mail.id <= latest)
    all {
      front != Set(),
      front.subseteq(keptSides.outbox.get(shard)),
      shown' = shown.union(Set(front)),
      lapsed' = lapsed,
      changes({ arrived: arrived, waiting: waiting, arrivals: arrivals }),
    }
  }

  /// A runner brings `those`, which some outbox held at some moment, in the
  /// order they were sent.
  action fetch(those: Set[Mail]): bool = all {
    val box = 0.to(MaxMails - 1).fold({ arrived: arrived, waiting: waiting, arrivals: arrivals },
      (box, id) => those.filter(mail => mail.id == id).fold(box, (box, mail) => taking(box, mail)))
    changes(box),
    noneShown,
  }

  /// The shard that holds the key of `mail` gives it up, long after its time:
  /// the app is told that nobody knows what came of it.
  action lapse(mail: Mail): bool = {
    val shard = holder.get(mail.key)
    all {
      outbox.get(shard).contains(mail),
      sidesBecome({
        ...sides,
        outbox: outbox.setBy(shard, held => held.exclude(Set(mail))),
        heard: heard.setBy(shard, held => held.exclude(Set(mail))),
        handed: handed.setBy(mail.id, n => n + 1),
        lapsed: lapsed.union(Set(mail.id)),
      }),
      deskIs(desk),
      noneOnItsWay,
    }
  }

  /// The shard that holds the key of `mail` hears that it arrived, once the
  /// disks hold that.
  action hear(mail: Mail): bool = {
    val shard = holder.get(mail.key)
    all {
      isKnown(keptDesk.arrived.get(mail.line), mail.number),
      brought.contains(mail),
      outbox.get(shard).contains(mail),
      heard' = heard.setBy(shard, those => those.union(Set(mail))),
      brought' = brought,
      outbox' = outbox,
      last' = last,
      mails' = mails,
      returned' = returned,
      handed' = handed,
      noneShown,
      keysStay,
      boxStays,
      noneSynced,
    }
  }

  /// The daemon is done with the first mail that waits: its turn commits,
  /// or is given up, or the mail's time is over.
  action finish: bool = all {
    waiting.length() > 0,
    val mail = waiting.head()
    all {
      over' = over.union(Set(mail)),
      done' = done.setBy(mail.id, n => n + 1),
    },
    waiting' = waiting.tail(),
    arrived' = arrived,
    arrivals' = arrivals,
    brought' = brought,
    outbox' = outbox,
    last' = last,
    mails' = mails,
    heard' = heard,
    returned' = returned,
    handed' = handed,
    noneShown,
    keysStay,
    noneSynced,
  }

  /// What came of `mail` is sent back, once the disks hold it.
  action give(mail: Mail): bool = all {
    over.contains(mail),
    keptDesk.over.contains(mail),
    returned' = returned.union(Set(mail)),
    brought' = brought,
    outbox' = outbox,
    last' = last,
    mails' = mails,
    heard' = heard,
    handed' = handed,
    noneShown,
    keysStay,
    boxStays,
    noneSynced,
  }

  /// A copy of what came of `mail` applies on the shard that holds its key:
  /// the first is handed to the app, a later one finds no mail.
  action take(mail: Mail): bool = {
    val shard = holder.get(mail.key)
    all {
      returned.contains(mail),
      if (outbox.get(shard).contains(mail)) all {
        outbox' = outbox.setBy(shard, held => held.exclude(Set(mail))),
        heard' = heard.setBy(shard, held => held.exclude(Set(mail))),
        handed' = handed.setBy(mail.id, n => n + 1),
      } else all {
        outbox' = outbox,
        heard' = heard,
        handed' = handed,
      },
      returned' = returned,
      brought' = brought,
      last' = last,
      mails' = mails,
      noneShown,
      keysStay,
      boxStays,
      noneSynced,
    }
  }

  /// The mailbox forgets what came of `mail`, once the shard that holds its
  /// key answered that it has the mail no more, and its disks hold that.
  action forget(mail: Mail): bool = all {
    over.contains(mail),
    returned.contains(mail),
    not(keptSides.outbox.get(holder.get(mail.key)).contains(mail)),
    over' = over.exclude(Set(mail)),
    arrived' = arrived,
    waiting' = waiting,
    arrivals' = arrivals,
    done' = done,
    returned' = returned,
    brought' = brought,
    outbox' = outbox,
    last' = last,
    mails' = mails,
    heard' = heard,
    handed' = handed,
    noneShown,
    keysStay,
    noneSynced,
  }

  /// The upper keys go to the other shard, which gets a line of its own.
  action split: bool = {
    val goes = outbox.get(0).filter(mail => Upper.contains(mail.key))
    all {
      Upper.forall(key => holder.get(key) == 0),
      lineCount <= MaxSplits,
      sidesBecome({
        ...sides,
        holder: Keys.mapBy(key => if (Upper.contains(key)) 1 else 0),
        lines: lines.set(1, lineCount),
        lineCount: lineCount + 1,
        last: last.set(1, 0),
        outbox: Map(0 -> outbox.get(0).exclude(goes), 1 -> goes),
        heard: Map(0 -> heard.get(0).exclude(goes), 1 -> heard.get(0).intersect(goes)),
      }),
      deskIs(desk),
      noneOnItsWay,
    }
  }

  /// And come back.
  action join: bool = all {
    Upper.forall(key => holder.get(key) == 1),
    sidesBecome({
      ...sides,
      holder: Keys.mapBy(_ => 0),
      outbox: Map(0 -> outbox.get(0).union(outbox.get(1)), 1 -> Set()),
      heard: Map(0 -> heard.get(0).union(heard.get(1)), 1 -> Set()),
    }),
    deskIs(desk),
    noneOnItsWay,
  }

  action init: bool = all {
    holder' = Keys.mapBy(_ => 0),
    lines' = Map(0 -> 0, 1 -> 0),
    lineCount' = 1,
    last' = Map(0 -> 0, 1 -> 0),
    outbox' = Map(0 -> Set(), 1 -> Set()),
    heard' = Map(0 -> Set(), 1 -> Set()),
    mails' = 0,
    brought' = Set(),
    shown' = Set(),
    lapsed' = Set(),
    arrived' = 0.to(MaxSplits).mapBy(_ => Nothing),
    waiting' = [],
    over' = Set(),
    returned' = Set(),
    arrivals' = [],
    done' = 0.to(MaxMails - 1).mapBy(_ => 0),
    handed' = 0.to(MaxMails - 1).mapBy(_ => 0),
    keptSides' = {
      holder: Keys.mapBy(_ => 0),
      lines: Map(0 -> 0, 1 -> 0),
      lineCount: 1,
      last: Map(0 -> 0, 1 -> 0),
      outbox: Map(0 -> Set(), 1 -> Set()),
      heard: Map(0 -> Set(), 1 -> Set()),
      mails: 0,
      lapsed: Set(),
      handed: 0.to(MaxMails - 1).mapBy(_ => 0),
    },
    keptDesk' = {
      arrived: 0.to(MaxSplits).mapBy(_ => Nothing),
      waiting: [],
      over: Set(),
      arrivals: [],
      done: 0.to(MaxMails - 1).mapBy(_ => 0),
    },
  }

  action step: bool = any {
    syncSides,
    syncDesk,
    loseSides,
    loseDesk,
    nondet key = Keys.oneOf()
    post(key),
    nondet shard = Set(0, 1).oneOf()
    nondet mail = outbox.get(shard).oneOf()
    bring(shard, mail),
    nondet mail = brought.oneOf()
    arrive(mail),
    nondet mail = brought.oneOf()
    hear(mail),
    finish,
    nondet mail = over.oneOf()
    give(mail),
    nondet mail = returned.oneOf()
    take(mail),
    nondet mail = over.oneOf()
    forget(mail),
    split,
    join,
    nondet shard = Set(0, 1).oneOf()
    nondet latest = 0.to(MaxMails - 1).oneOf()
    show(shard, latest),
    nondet those = shown.oneOf()
    fetch(those),
    nondet shard = Set(0, 1).oneOf()
    nondet mail = outbox.get(shard).oneOf()
    lapse(mail),
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  //= docs/apps.md#ask-a-daemon
  //# The program handles each request once, and the handler runs once, whatever machine dies meanwhile.
  /// No mail is done twice, nor handed back twice, nor before it was done
  /// unless its shard gave it up.
  val once: bool = done.keys().forall(id => and {
    done.get(id) <= 1,
    handed.get(id) <= 1,
    handed.get(id) <= done.get(id) or lapsed.contains(id),
  })

  //= docs/daemons.md#taking-requests-from-apps
  //# those of one shard in the order the app sent them
  /// The mails of one key arrive in the order they were sent, and so are
  /// done in it: but for one that its shard gave up, which may come late from
  /// an old outbox.
  val inOrder: bool = {
    val kept = arrivals.select(mail => not(lapsed.contains(mail.id)))
    kept.indices().forall(i => kept.indices().forall(j =>
      (i < j and kept[i].key == kept[j].key) implies kept[i].id < kept[j].id
    ))
  }

  /// A mail that the app was not told of yet is not lost: its shard has it,
  /// and if the mailbox takes it for one that arrived, it waits or is over.
  val noneLost: bool = 0.to(MaxMails - 1).forall(id =>
    (id < mails and handed.get(id) == 0) implies
      outbox.keys().exists(shard => outbox.get(shard).exists(mail => and {
        mail.id == id,
        holder.get(mail.key) == shard,
        isKnown(arrived.get(mail.line), mail.number) implies
          (over.contains(mail) or waiting.indices().exists(i => waiting[i] == mail)),
      }))
  )

  val safety: bool = once and inOrder and noneLost

  // Witnesses: a simulation finds a state where each is false.
  val handedBack: bool = not(handed.keys().exists(id => handed.get(id) == 1))
  val outOfOrder: bool = not(arrived.keys().exists(line => arrived.get(line).beyond != Set()))
  /// The app knows what came of a mail that a runner came for.
  val fetched: bool = not(mails > 0 and brought == Set() and handed.get(0) == 1 and not(lapsed.contains(0)))
  val newLine: bool = not(arrivals.indices().exists(i => arrivals[i].line > 0))
}

/// Two keys, the second of which moves, four mails and two splits.
module b4 {
  import mailbox(Keys = Set(1, 2), Upper = Set(2), MaxMails = 4, MaxSplits = 2).*

  pure def mail(id: int, key: int, line: int, number: int): Mail =
    { id: id, key: key, line: line, number: number }

  /// A mail that comes again, before or after it is done, is done once.
  run aMailBroughtAgainIsDoneOnceTest = {
    val it = mail(0, 1, 0, 1)
    init
      .then(post(1))
      .then(syncSides)
      .then(bring(0, it))
      .then(arrive(it))
      .then(arrive(it))
      .then(finish)
      .then(arrive(it))
      .then(all { assert(waiting == []), syncDesk })
      .then(give(it))
      .then(take(it))
      .then(take(it))
      .then(syncSides)
      .then(forget(it))
      .then(arrive(it))
      .then(all { assert(waiting == []), assert(over == Set()), assert(handed.get(0) == 1), assert(safety), post(1) })
  }

  /// A mail follows the last one only once that is known to have arrived.
  run mailsArriveInOrderTest = {
    val one = mail(0, 1, 0, 1)
    val two = mail(1, 1, 0, 2)
    init
      .then(post(1))
      .then(post(1))
      .then(all { assert(not(outbox.get(0).exclude(heard.get(0)).forall(m => two.id <= m.id))), syncSides })
      .then(bring(0, one))
      .then(arrive(one))
      .then(syncDesk)
      .then(hear(one))
      .then(syncSides)
      .then(bring(0, two))
      .then(arrive(two))
      .then(all { assert(waiting == [one, two]), assert(arrived.get(0) == { floor: 2, beyond: Set() }), assert(safety), post(1) })
  }

  /// And cannot be brought before.
  run aMailIsNotBroughtAheadTest =
    init
      .then(post(1))
      .then(post(1))
      .then(syncSides)
      .then(bring(0, mail(1, 1, 0, 2)))
      .fail()

  /// After a split, the halves bring the mails of one line in any order,
  /// and none is taken for another.
  run theHalvesOfALineAllArriveTest = {
    val low = mail(0, 1, 0, 1)
    val high = mail(1, 2, 0, 2)
    init
      .then(post(1))
      .then(post(2))
      .then(split)
      .then(syncSides)
      .then(bring(1, high))
      .then(arrive(high))
      .then(all { assert(arrived.get(0) == { floor: 0, beyond: Set(2) }), assert(safety), bring(0, low) })
      .then(arrive(low))
      .then(all { assert(arrived.get(0) == { floor: 2, beyond: Set() }), assert(safety), arrive(high) })
      .then(all { assert(waiting == [high, low]), assert(safety), finish })
  }

  /// The two halves number their further mails apart.
  run theHalvesNumberApartTest = {
    val low = mail(0, 1, 0, 1)
    val high = mail(1, 2, 1, 1)
    init
      .then(split)
      .then(post(1))
      .then(post(2))
      .then(syncSides)
      .then(bring(0, low))
      .then(bring(1, high))
      .then(arrive(low))
      .then(arrive(high))
      .then(all { assert(waiting == [low, high]), assert(safety), finish })
  }

  /// A runner that is shown an old outbox brings nothing a second time, and
  /// all mails of a new one in order.
  run anOldOutboxChangesNothingTest = {
    val one = mail(0, 1, 0, 1)
    val two = mail(1, 1, 0, 2)
    init
      .then(post(1))
      .then(syncSides)
      .then(show(0, 3))
      .then(post(1))
      .then(syncSides)
      .then(show(0, 3))
      .then(fetch(Set(one, two)))
      .then(all { assert(waiting == [one, two]), finish })
      .then(syncDesk)
      .then(give(one))
      .then(take(one))
      .then(syncSides)
      .then(forget(one))
      .then(fetch(Set(one)))
      .then(all { assert(waiting == [two]), assert(over == Set()), assert(safety), finish })
  }

  /// What came of a mail that its shard gave up is forgotten once the shard
  /// said so.
  run aMailGivenUpIsForgottenTest = {
    val it = mail(0, 1, 0, 1)
    init
      .then(post(1))
      .then(syncSides)
      .then(show(0, 3))
      .then(fetch(Set(it)))
      .then(lapse(it))
      .then(finish)
      .then(syncDesk)
      .then(give(it))
      .then(take(it))
      .then(all { assert(handed.get(0) == 1), forget(it) })
      .then(fetch(Set(it)))
      .then(all { assert(waiting == []), assert(over == Set()), assert(safety), post(1) })
  }

  /// What came of a mail finds the shard its key went to.
  run whatCameOfAMailFollowsItsKeyTest = {
    val it = mail(0, 2, 0, 1)
    init
      .then(post(2))
      .then(syncSides)
      .then(bring(0, it))
      .then(arrive(it))
      .then(finish)
      .then(syncDesk)
      .then(give(it))
      .then(split)
      .then(take(it))
      .then(all { assert(handed.get(0) == 1), assert(safety), join })
      .then(take(it))
      .then(all { assert(handed.get(0) == 1), assert(safety), forget(it) })
  }

  /// The mailbox keeps what came of a mail until the app has it.
  run whatCameOfAMailIsKeptTest = {
    val it = mail(0, 1, 0, 1)
    init
      .then(post(1))
      .then(syncSides)
      .then(bring(0, it))
      .then(arrive(it))
      .then(finish)
      .then(syncDesk)
      .then(give(it))
      .then(syncSides)
      .then(forget(it))
      .fail()
  }

  /// The power of the shard goes right after the app was told: it awaits an
  /// answer again, and the mailbox has it still.
  run aPowerLossLosesNoAnswerTest = {
    val it = mail(0, 1, 0, 1)
    init
      .then(post(1))
      .then(syncSides)
      .then(bring(0, it))
      .then(arrive(it))
      .then(finish)
      .then(syncDesk)
      .then(give(it))
      .then(take(it))
      .then(all { assert(handed.get(0) == 1), loseSides })
      .then(all { assert(outbox.get(0) == Set(it)), assert(safety), loseDesk })
      .then(all { assert(over == Set(it)), assert(safety), take(it) })
      .then(all { assert(handed.get(0) == 1), assert(safety), post(1) })
  }

  /// Nobody goes by what no disk holds: a mail that was sent,
  run aMailIsBroughtOnceTheDisksHoldItTest =
    init.then(post(1)).then(bring(0, mail(0, 1, 0, 1))).fail()

  /// that arrived,
  run anArrivalIsHeardOnceTheDisksHoldItTest = {
    val it = mail(0, 1, 0, 1)
    init.then(post(1)).then(syncSides).then(bring(0, it)).then(arrive(it)).then(hear(it)).fail()
  }

  /// that is over,
  run anEndIsToldOnceTheDisksHoldItTest = {
    val it = mail(0, 1, 0, 1)
    init
      .then(post(1))
      .then(syncSides)
      .then(bring(0, it))
      .then(arrive(it))
      .then(finish)
      .then(give(it))
      .fail()
  }

  /// or that the app was told of.
  run anEndIsForgottenOnceTheDisksHoldThatItWasToldTest = {
    val it = mail(0, 1, 0, 1)
    init
      .then(post(1))
      .then(syncSides)
      .then(bring(0, it))
      .then(arrive(it))
      .then(finish)
      .then(syncDesk)
      .then(give(it))
      .then(take(it))
      .then(forget(it))
      .fail()
  }
}
