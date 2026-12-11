// -*- mode: Bluespec; -*-

/// Imports into a BFT shard (`crates/replication/bft/src/replica/imports.rs`, and
/// `Ledger::import` in `crates/replication/bft/src/replica/ledger.rs`): a sender
/// opens an import of a span with the digests of its parcels, stages
/// them one at a time, and seals them in one write; or abandons it, or
/// lets its deadline pass. Only a sender a feed of the shard's terms lets
/// into the whole span opens one (`Feeds`,
/// `crates/replication/bft/src/replica/feeds.rs`). Before an import, a fed sender
/// may ask the shard split at a key of an empty span it feeds
/// (`ImportStep::Divide`), which changes nothing else. An import that
/// lands in several shards at once readies in each instead of sealing
/// (`ImportStep::Ready`): what the seal would write is prepared as the
/// shard's part of a transaction across shards, which holds its span
/// locked, and the sender later settles it as the transaction came out
/// at its primary, one of those shards (`ImportStep::Settle`),
/// committing the write or dropping it. Where the shard holds the
/// primary, it aborts the transaction itself once its deadline passes
/// undecided (`Imports::advance`); elsewhere, whoever runs into its lock
/// may decide it as the primary did, on the proof of how
/// (`grounds::check`), which closes the import too.
///
/// The model is at the level of one ledger, not of the committee or the
/// bytes:
///
/// - The decided blocks are the consensus's (`specs/rounds`): every correct
///   replica applies the same steps in the same order, so one ledger
///   stands for all. Any sender may submit any step, at any time, in any
///   order, a faulty leader may order them as it likes, and the ledger
///   settles each as it comes (`Settled::Imported`, `Settled::Unimported`
///   or, for a seal that wrote, `Settled::Applied`).
/// - Signatures are unforgeable, so a step names its sender.
/// - Keys are the numbers `1..MaxKey`, a span is a range of them, and a
///   parcel is a set of keys whose digest is the parcel itself. A value
///   is the name of whoever wrote it.
/// - The ledger's clock is the latest time of the blocks it applied: it
///   never runs back, however a faulty leader dates its block.
/// - A prepared transaction across shards locks keys (`specs/txn`): a
///   write that touches one aborts, and the shard does not split while
///   one is prepared.
/// - A split hands the keys from its point on to a new shard; which one
///   and how is `specs/registry`'s.
/// - A feed is the span a sender may import into, which an amendment or
///   the registry the terms follow sets in place of the one before; the
///   namespace the keys come from is left out, one feed per sender. A
///   feed is checked when an import opens, not after: one taken away
///   leaves an open import to seal or drop.
module imports {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// Who signs steps.
  const Senders: Set[str]
  /// The highest key.
  const MaxKey: int
  /// The latest time a block is dated.
  const MaxTime: int
  /// The highest import id.
  const MaxId: int

  pure val Keys: Set[int] = 1.to(MaxKey)
  pure val Times: Set[int] = 0.to(MaxTime)
  pure val Ids: Set[int] = 1.to(MaxId)
  /// The most keys the imports of a shard stage at once
  /// (`STAGED_BYTES`).
  pure val Most: int = 3
  pure val Landings: Set[str] = Set("fresh", "replace", "patch")
  /// The manifests a sender lists: in key order, out of it, and none.
  pure val Manifests: Set[List[Set[int]]] = Set(
    List(Set(1)),
    List(Set(1), Set(2)),
    List(Set(2), Set(1)),
    List(Set(2, 3)),
    List(Set(1), Set(2, 3)),
    List(),
  )

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// A seal that wrote, as it found the span and what it wrote: the keys
  /// its parcels list, those that hold the sender's values after it, and
  /// those it removed.
  type Seal = {
    landing: str,
    manifest: List[Set[int]],
    before: Set[int],
    written: Set[int],
    landed: Set[int],
    removed: Set[int],
  }

  /// An open import (`Pending`): its sender, span, how it lands, the
  /// parcels it lists, the places of those it staged, and its deadline.
  /// Once it joined a transaction (`Pending::joined`), also whether the
  /// shard holds the transaction's primary and the transaction's
  /// deadline (`Joining`), what its write touches, the span as it found
  /// it, the keys it touches as they are after the write, and the seal
  /// the write makes, once committed.
  type Pending = {
    owner: str,
    lo: int,
    hi: int,
    landing: str,
    manifest: List[Set[int]],
    staged: Set[int],
    deadline: int,
    joined: bool,
    primary: bool,
    decidedBy: int,
    touched: Set[int],
    frozen: int -> str,
    after: int -> str,
    sealing: Seal,
  }

  /// What a seal or a ready of an import makes of the shard: why it does
  /// not, or `""`; the keys it writes or removes; the shard after; and
  /// the seal it makes.
  type Landed = {
    why: str,
    touched: Set[int],
    after: int -> str,
    sealing: Seal,
  }

  /// A step the ledger took, by whom, of whose import.
  type Act = { sender: str, owner: str }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The shard's keys and who wrote each.
  var kv: int -> str
  /// The keys a prepared transaction locks.
  var locked: Set[int]
  /// The shard's span is `1..shardHi`.
  var shardHi: int
  /// The ledger's clock.
  var clock: int
  var imports: int -> Pending
  /// What became of the last step.
  var outcome: str
  /// Ghost: every seal that wrote.
  var seals: List[Seal]
  /// Ghost: every import step the ledger took.
  var acts: Set[Act]
  /// Ghost: whether the shard ever split while an import was open.
  var splitOpen: bool
  /// The span each sender a feed lets in may import into.
  var feeds: str -> { lo: int, hi: int }
  /// Ghost: whether an import ever opened outside its sender's feed.
  var unfedOpen: bool
  /// The key a sender last asked the shard split at, `0` for none
  /// (`Imports::asked`).
  var asked: int
  /// Ghost: whether the ledger ever took an ask outside its sender's
  /// feed, into a span that held keys, or at a key the shard cannot
  /// split at.
  var badAsk: bool

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  pure def within(k: int, lo: int, hi: int): bool = lo <= k and k <= hi

  /// The keys of `p`'s parcels.
  pure def listed(p: Pending): Set[int] =
    p.manifest.indices().fold(Set(), (acc, i) => acc.union(p.manifest[i]))

  /// The keys `imports` stage.
  pure def weight(imports: int -> Pending): int =
    imports.keys().fold(0, (total, id) => {
      val p = imports.get(id)
      p.staged.fold(total, (sum, i) => sum + p.manifest[i].size())
    })

  /// Whether `m`'s parcels ascend, each one's keys past the last's.
  pure def ascending(m: List[Set[int]]): bool =
    m.indices().forall(i => m.indices().forall(j =>
      i < j implies m[i].forall(a => m[j].forall(b => a < b))))

  /// The import `id`, if `s` opened it (`Imports::owned`).
  def owns(s: str, id: int): bool =
    imports.keys().contains(id) and imports.get(id).owner == s

  /// Whether a feed lets `s` import into all of `lo..hi`
  /// (`Feeds::source`).
  def fed(s: str, lo: int, hi: int): bool =
    feeds.keys().contains(s) and feeds.get(s).lo <= lo and hi <= feeds.get(s).hi

  /// Whether the shard holds parcel `q` as `s` would stage it: each of
  /// its keys, with `s`'s value. Parcels are cut by their keys, so the
  /// shard cuts the same parcel where it holds the same entries.
  def holds(q: Set[int], s: str): bool =
    q.forall(k => kv.keys().contains(k) and kv.get(k) == s)

  /// The keys of the shard in `lo..hi`.
  def present(lo: int, hi: int): Set[int] =
    kv.keys().filter(k => within(k, lo, hi))

  /// The imports that joined a transaction.
  def joined: Set[int] = imports.keys().filter(id => imports.get(id).joined)

  /// Whether a write of `k` waits for a transaction: one that locks it,
  /// or one an import joined whose span holds it, which it read
  /// (`Locks::conflict`).
  def held(k: int): bool =
    locked.contains(k) or joined.exists(id => within(k, imports.get(id).lo, imports.get(id).hi))

  /// What `s`'s seal of import `p` makes of the shard (`Imports::landing`):
  /// every parcel it staged, and as it lands, the removal of its span's
  /// other keys. A patch takes a parcel it did not stage from the span,
  /// where the shard holds it.
  def landing(s: str, p: Pending): Landed = {
    val held = if (p.landing == "patch")
        p.manifest.indices().filter(i => not(p.staged.contains(i)) and holds(p.manifest[i], s))
      else Set()
    val written = listed(p)
    val staged = p.staged.fold(Set(), (acc, i) => acc.union(p.manifest[i]))
    val before = present(p.lo, p.hi)
    val removed = if (p.landing == "fresh") Set() else before.exclude(written)
    val after = kv.keys().exclude(removed).union(staged)
      .mapBy(k => if (staged.contains(k)) s else kv.get(k))
    val why =
      if (p.staged.size() + held.size() < p.manifest.length()) "missing"
      else if (not(ascending(p.manifest))) "unordered"
      else if (p.landing == "fresh" and before != Set()) "occupied"
      else ""
    {
      why: why,
      touched: staged.union(removed),
      after: after,
      sealing: {
        landing: p.landing, manifest: p.manifest, before: before,
        written: written,
        landed: written.filter(k => after.keys().contains(k) and after.get(k) == s),
        removed: removed,
      },
    }
  }

  /// No seal: what an import holds before it joins a transaction.
  pure val NoSeal: Seal = {
    landing: "", manifest: List(), before: Set(), written: Set(), landed: Set(),
    removed: Set(),
  }

  /// Everything but `outcome` and `acts` as it was.
  action rest: bool = all {
    kv' = kv,
    locked' = locked,
    shardHi' = shardHi,
    clock' = clock,
    imports' = imports,
    seals' = seals,
    splitOpen' = splitOpen,
    feeds' = feeds,
    unfedOpen' = unfedOpen,
    asked' = asked,
    badAsk' = badAsk,
  }

  /// A step refused for `why`: nothing changes.
  action refuse(why: str): bool = all {
    rest,
    outcome' = why,
    acts' = acts,
  }

  // ------------------------------------------------------------------
  // Import steps (`Imports::take`)
  // ------------------------------------------------------------------

  /// `s` opens import `id` of `lo..hi`, landing as `landing`, listing
  /// `manifest`, until `deadline`.
  action open(s: str, id: int, lo: int, hi: int, landing: str,
              manifest: List[Set[int]], deadline: int): bool =
    if (imports.keys().contains(id)) refuse("taken")
    else if (not(fed(s, lo, hi))) refuse("unfed")
    else if (not(1 <= lo and lo <= hi and hi <= shardHi)
             or manifest.length() == 0 or deadline <= clock) refuse("unfit")
    else all {
      kv' = kv,
      locked' = locked,
      shardHi' = shardHi,
      clock' = clock,
      imports' = imports.put(id, {
        owner: s, lo: lo, hi: hi, landing: landing, manifest: manifest,
        staged: Set(), deadline: deadline, joined: false, primary: false, decidedBy: 0,
        touched: Set(),
        frozen: Map(), after: Map(), sealing: NoSeal,
      }),
      seals' = seals,
      splitOpen' = splitOpen,
      feeds' = feeds,
      unfedOpen' = (unfedOpen or not(fed(s, lo, hi))),
      asked' = asked,
      badAsk' = badAsk,
      outcome' = "imported",
      acts' = acts.union(Set({ sender: s, owner: s })),
    }

  /// `s` stages the parcel at `place` of import `id`.
  action stage(s: str, id: int, place: int): bool =
    if (not(owns(s, id))) refuse("unknown")
    else if (imports.get(id).joined) refuse("joined")
    else
      val p = imports.get(id)
      if (place < 0 or place >= p.manifest.length() or p.staged.contains(place))
        refuse("unlisted")
      else if (not(p.manifest[place].forall(k => within(k, p.lo, p.hi)))) refuse("stray")
      else if (weight(imports) + p.manifest[place].size() > Most) refuse("full")
      else all {
        kv' = kv,
        locked' = locked,
        shardHi' = shardHi,
        clock' = clock,
        imports' = imports.set(id, { ...p, staged: p.staged.union(Set(place)) }),
        seals' = seals,
        splitOpen' = splitOpen,
        feeds' = feeds,
        unfedOpen' = unfedOpen,
        asked' = asked,
        badAsk' = badAsk,
        outcome' = "imported",
        acts' = acts.union(Set({ sender: s, owner: p.owner })),
      }

  /// `s` seals import `id`: one write of what `landing` makes of it.
  action seal(s: str, id: int): bool =
    if (not(owns(s, id))) refuse("unknown")
    else if (imports.get(id).joined) refuse("joined")
    else
      val p = imports.get(id)
      val l = landing(s, p)
      if (l.why != "") refuse(l.why)
      // A prepared transaction's lock stops the write: the import stays
      // open, to seal again once the transaction is decided.
      else if (l.touched.exists(k => held(k))) all {
        rest,
        outcome' = "aborted",
        acts' = acts.union(Set({ sender: s, owner: p.owner })),
      }
      else all {
        kv' = l.after,
        locked' = locked,
        shardHi' = shardHi,
        clock' = clock,
        imports' = imports.keys().exclude(Set(id)).mapBy(i => imports.get(i)),
        seals' = seals.append(l.sealing),
        splitOpen' = splitOpen,
        feeds' = feeds,
        unfedOpen' = unfedOpen,
        asked' = asked,
        badAsk' = badAsk,
        outcome' = "sealed",
        acts' = acts.union(Set({ sender: s, owner: p.owner })),
      }

  /// `s` readies import `id`: what a seal would write is prepared as the
  /// shard's part of a transaction, decided here when `primary`, by
  /// `by`, which reads all of its span. It waits for a transaction that
  /// holds a key it touches or a key of its span (`Locks::conflict`).
  action ready(s: str, id: int, primary: bool, by: int): bool =
    if (not(owns(s, id))) refuse("unknown")
    else if (imports.get(id).joined) refuse("joined")
    else
      val p = imports.get(id)
      val l = landing(s, p)
      val span = Keys.filter(k => within(k, p.lo, p.hi))
      val waits = l.touched.exists(k => held(k))
        or span.exists(k => locked.contains(k))
        or joined.exists(j => imports.get(j).touched.exists(k => span.contains(k)))
      if (l.why != "") refuse(l.why)
      else if (waits) all {
        rest,
        outcome' = "aborted",
        acts' = acts.union(Set({ sender: s, owner: p.owner })),
      }
      else all {
        kv' = kv,
        locked' = locked,
        shardHi' = shardHi,
        clock' = clock,
        imports' = imports.set(id, {
          ...p,
          staged: Set(),
          joined: true,
          primary: primary,
          decidedBy: by,
          touched: l.touched,
          frozen: present(p.lo, p.hi).mapBy(k => kv.get(k)),
          after: l.after,
          sealing: l.sealing,
        }),
        seals' = seals,
        splitOpen' = splitOpen,
        feeds' = feeds,
        unfedOpen' = unfedOpen,
        asked' = asked,
        badAsk' = badAsk,
        outcome' = "prepared",
        acts' = acts.union(Set({ sender: s, owner: p.owner })),
      }

  /// `s` settles import `id`, which joined a transaction, as the
  /// transaction came out where it is decided: a commit writes what it
  /// prepared, an abort drops it. Either closes the import.
  action settle(s: str, id: int, commit: bool): bool =
    if (not(owns(s, id))) refuse("unknown")
    else if (not(imports.get(id).joined)) refuse("unjoined")
    else
      val p = imports.get(id)
      val kept = kv.keys().exclude(p.touched)
      val written = p.after.keys().intersect(p.touched)
      all {
        kv' = if (commit)
            kept.union(written).mapBy(k => if (written.contains(k)) p.after.get(k) else kv.get(k))
          else kv,
        locked' = locked,
        shardHi' = shardHi,
        clock' = clock,
        imports' = imports.keys().exclude(Set(id)).mapBy(i => imports.get(i)),
        seals' = if (commit) seals.append(p.sealing) else seals,
        splitOpen' = splitOpen,
        feeds' = feeds,
        unfedOpen' = unfedOpen,
        asked' = asked,
        badAsk' = badAsk,
        outcome' = if (commit) "settled" else "rolledBack",
        acts' = acts.union(Set({ sender: s, owner: p.owner })),
      }

  /// Whoever ran into the lock of import `id`, which joined a
  /// transaction decided elsewhere, decides it as its primary did, on
  /// the proof of how: a commit writes what it prepared, an abort drops
  /// it. The import closes as the next block begins.
  action follow(id: int, commit: bool): bool =
    if (not(imports.keys().contains(id))) refuse("unknown")
    else if (not(imports.get(id).joined)) refuse("unjoined")
    else if (imports.get(id).primary) refuse("primary")
    else
      val p = imports.get(id)
      val kept = kv.keys().exclude(p.touched)
      val written = p.after.keys().intersect(p.touched)
      all {
        kv' = if (commit)
            kept.union(written).mapBy(k => if (written.contains(k)) p.after.get(k) else kv.get(k))
          else kv,
        locked' = locked,
        shardHi' = shardHi,
        clock' = clock,
        imports' = imports.keys().exclude(Set(id)).mapBy(i => imports.get(i)),
        seals' = if (commit) seals.append(p.sealing) else seals,
        splitOpen' = splitOpen,
        feeds' = feeds,
        unfedOpen' = unfedOpen,
        asked' = asked,
        badAsk' = badAsk,
        outcome' = if (commit) "followed" else "rolledBack",
        acts' = acts,
      }

  /// `s` abandons import `id`.
  action abandon(s: str, id: int): bool =
    if (not(owns(s, id))) refuse("unknown")
    else if (imports.get(id).joined) refuse("joined")
    else all {
      kv' = kv,
      locked' = locked,
      shardHi' = shardHi,
      clock' = clock,
      imports' = imports.keys().exclude(Set(id)).mapBy(i => imports.get(i)),
      seals' = seals,
      splitOpen' = splitOpen,
      feeds' = feeds,
      unfedOpen' = unfedOpen,
      asked' = asked,
      badAsk' = badAsk,
      outcome' = "imported",
      acts' = acts.union(Set({ sender: s, owner: s })),
    }

  // ------------------------------------------------------------------
  // Asks to split (`ImportStep::Divide`)
  // ------------------------------------------------------------------

  /// `s` asks the committee to split the shard at `at`, ahead of an
  /// import of `lo..hi`: a key of the span or the one after it. Members
  /// endorse the split as they next split the shard; nothing else
  /// changes.
  action divide(s: str, lo: int, hi: int, at: int): bool =
    if (not(fed(s, lo, hi))) refuse("unfed")
    else if (not(lo <= at and at <= hi + 1 and 1 < at and at <= shardHi)) refuse("unfit")
    else if (present(lo, hi) != Set()) refuse("occupied")
    else all {
      kv' = kv,
      locked' = locked,
      shardHi' = shardHi,
      clock' = clock,
      imports' = imports,
      seals' = seals,
      splitOpen' = splitOpen,
      feeds' = feeds,
      unfedOpen' = unfedOpen,
      asked' = at,
      badAsk' = (badAsk
        or not(feeds.keys().contains(s) and feeds.get(s).lo <= at and at <= feeds.get(s).hi + 1)
        or kv.keys().exists(k => within(k, lo, hi))
        or at <= 1 or at > shardHi),
      outcome' = "asked",
      acts' = acts,
    }

  // ------------------------------------------------------------------
  // The rest of the ledger
  // ------------------------------------------------------------------

  /// A block dated `t`: the clock moves to it, if later, and every import
  /// whose deadline it passed is dropped (`Imports::advance`), but one
  /// that joined a transaction: that waits to be decided, unless the
  /// shard holds the transaction's primary and the transaction's
  /// deadline passed, when the shard aborts it, which drops what it
  /// prepared.
  action tick(t: int): bool = {
    val now = if (t > clock) t else clock
    all {
      kv' = kv,
      locked' = locked,
      shardHi' = shardHi,
      clock' = now,
      imports' = imports.keys()
        .filter(id => if (imports.get(id).joined) not(imports.get(id).primary and imports.get(id).decidedBy < now) else imports.get(id).deadline >= now)
        .mapBy(id => imports.get(id)),
      seals' = seals,
      splitOpen' = splitOpen,
      feeds' = feeds,
      unfedOpen' = unfedOpen,
      asked' = asked,
      badAsk' = badAsk,
      outcome' = "ticked",
      acts' = acts,
    }
  }

  /// An ordinary write of `k`.
  action write(k: int): bool =
    if (k > shardHi) refuse("misrouted")
    else if (held(k)) refuse("aborted")
    else all {
      kv' = kv.put(k, "w"),
      locked' = locked,
      shardHi' = shardHi,
      clock' = clock,
      imports' = imports,
      seals' = seals,
      splitOpen' = splitOpen,
      feeds' = feeds,
      unfedOpen' = unfedOpen,
      asked' = asked,
      badAsk' = badAsk,
      outcome' = "written",
      acts' = acts,
    }

  /// A transaction across shards prepares, locking `k`, or is decided,
  /// unlocking it.
  action lock(k: int): bool = all {
    k <= shardHi,
    kv' = kv,
    locked' = if (locked.contains(k)) locked.exclude(Set(k)) else locked.union(Set(k)),
    shardHi' = shardHi,
    clock' = clock,
    imports' = imports,
    seals' = seals,
    splitOpen' = splitOpen,
    feeds' = feeds,
    unfedOpen' = unfedOpen,
    asked' = asked,
    badAsk' = badAsk,
    outcome' = "locked",
    acts' = acts,
  }

  /// The registry records a split of the shard at `at`: it waits for a
  /// prepared transaction or an open import (`Unlisted::Locked`,
  /// `Unlisted::Importing`), and otherwise hands the keys from `at` on.
  action split(at: int): bool = all {
    1 < at and at <= shardHi,
    if (locked != Set()) refuse("locked")
    else if (imports.keys() != Set()) refuse("importing")
    else all {
      kv' = kv.keys().filter(k => k < at).mapBy(k => kv.get(k)),
      locked' = locked,
      shardHi' = at - 1,
      clock' = clock,
      imports' = imports,
      seals' = seals,
      splitOpen' = (splitOpen or imports.keys() != Set()),
      feeds' = feeds,
      unfedOpen' = unfedOpen,
      asked' = asked,
      badAsk' = badAsk,
      outcome' = "split",
      acts' = acts,
    },
  }

  /// An amendment, or the registry the terms follow, lets `s` import
  /// into `lo..hi` in place of where it fed before.
  action feed(s: str, lo: int, hi: int): bool = all {
    kv' = kv,
    locked' = locked,
    shardHi' = shardHi,
    clock' = clock,
    imports' = imports,
    seals' = seals,
    splitOpen' = splitOpen,
    feeds' = feeds.put(s, { lo: lo, hi: hi }),
    unfedOpen' = unfedOpen,
    asked' = asked,
    badAsk' = badAsk,
    outcome' = "fed",
    acts' = acts,
  }

  /// An amendment, or the registry the terms follow, takes away the feed
  /// of `s` (`Grant::Withdrawn`).
  action unfeed(s: str): bool = all {
    kv' = kv,
    locked' = locked,
    shardHi' = shardHi,
    clock' = clock,
    imports' = imports,
    seals' = seals,
    splitOpen' = splitOpen,
    feeds' = feeds.keys().exclude(Set(s)).mapBy(t => feeds.get(t)),
    unfedOpen' = unfedOpen,
    asked' = asked,
    badAsk' = badAsk,
    outcome' = "unfed",
    acts' = acts,
  }

  action init: bool = all {
    kv' = Map(),
    locked' = Set(),
    shardHi' = MaxKey,
    clock' = 0,
    imports' = Map(),
    seals' = List(),
    splitOpen' = false,
    feeds' = Map(),
    unfedOpen' = false,
    asked' = 0,
    badAsk' = false,
    outcome' = "none",
    acts' = Set(),
  }

  action step: bool = any {
    nondet s = oneOf(Senders)
    nondet id = oneOf(Ids)
    any {
      nondet lo = oneOf(Keys)
      nondet hi = oneOf(Keys)
      nondet landing = oneOf(Landings)
      nondet manifest = oneOf(Manifests)
      nondet deadline = oneOf(Times)
      open(s, id, lo, hi, landing, manifest, deadline),
      nondet place = oneOf(0.to(2))
      stage(s, id, place),
      nondet lo = oneOf(Keys)
      nondet hi = oneOf(Keys)
      feed(s, lo, hi),
      unfeed(s),
      seal(s, id),
      nondet primary = oneOf(Set(true, false))
      nondet by = oneOf(Times)
      ready(s, id, primary, by),
      nondet commit = oneOf(Set(true, false))
      settle(s, id, commit),
      nondet commit = oneOf(Set(true, false))
      follow(id, commit),
      abandon(s, id),
      nondet lo = oneOf(Keys)
      nondet hi = oneOf(Keys)
      nondet at = oneOf(Keys)
      divide(s, lo, hi, at),
    },
    nondet t = oneOf(Times)
    tick(t),
    nondet k = oneOf(Keys)
    any { write(k), lock(k), split(k) },
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Every seal left every key its parcels list with the sender's value,
  /// and removed only the span's other keys, and only when it replaces
  /// or patches: an import lands whole, in one write, or not at all.
  val whole: bool = seals.indices().forall(i => {
    val w = seals[i]
    w.written == w.manifest.indices().fold(Set(), (acc, j) => acc.union(w.manifest[j]))
      and w.landed == w.written
      and (w.landing == "fresh" implies (w.before == Set() and w.removed == Set()))
      and (w.landing != "fresh" implies w.removed == w.before.exclude(w.written))
  })

  /// Only an import's sender steps it.
  val owned: bool = acts.forall(a => a.sender == a.owner)

  /// The staged keys are bounded, inside their import's span, and every
  /// open import's span is inside the shard's.
  val bounded: bool = weight(imports) <= Most
    and imports.keys().forall(id =>
      val p = imports.get(id)
      p.hi <= shardHi and p.staged.forall(i => p.manifest[i].forall(k => within(k, p.lo, p.hi))))

  /// No open import's deadline passed, but one that joined a
  /// transaction; and none that joined one the shard decides is ready
  /// past that transaction's deadline: the primary never holds its part
  /// locked for good.
  val inTime: bool = imports.keys().forall(id =>
    val p = imports.get(id)
    if (p.joined) not(p.primary) or p.decidedBy >= clock else p.deadline >= clock)

  /// The span of an import that joined a transaction stays as it found
  /// it until its sender settles it: the write it prepared still lands
  /// as a seal would have.
  val still: bool = joined.forall(id =>
    val p = imports.get(id)
    present(p.lo, p.hi).mapBy(k => kv.get(k)) == p.frozen)

  /// The shard never split while an import was open.
  val unsplit: bool = not(splitOpen)

  /// Every import opened inside its sender's feed.
  val fedOnly: bool = not(unfedOpen)

  /// Every ask the ledger took was its sender's to make: inside its
  /// feed, into an empty span, at a key the shard splits at.
  val askedFairly: bool = not(badAsk)

  val safety: bool = whole and owned and bounded and inTime and unsplit and fedOnly
    and askedFairly and still
}

/// Two senders, three keys.
module s2k3 {
  import imports(
    Senders = Set("n1", "n2"),
    MaxKey = 3,
    MaxTime = 3,
    MaxId = 2,
  ).*

  /// An import lands whole, at one write, from its sender alone.
  run anImportLandsWholeTest =
    init
      .then(feed("n1", 1, 3))
      .then(open("n1", 1, 1, 2, "fresh", List(Set(1), Set(2)), 2))
      .then(stage("n1", 1, 1))
      .then(all { assert(outcome == "imported"), stage("n2", 1, 0) })
      .then(all { assert(outcome == "unknown"), seal("n1", 1) })
      .then(all { assert(outcome == "missing"), stage("n1", 1, 1) })
      .then(all { assert(outcome == "unlisted"), stage("n1", 1, 0) })
      .then(all { assert(kv == Map()), abandon("n2", 1) })
      .then(all { assert(outcome == "unknown"), seal("n1", 1) })
      .then(all {
        assert(outcome == "sealed"),
        assert(kv == Map(1 -> "n1", 2 -> "n1")),
        assert(imports == Map()),
        assert(safety),
        seal("n1", 1),
      })
      .then(all { assert(outcome == "unknown"), tick(1) })

  /// A fresh import needs an empty span; a replacing one removes what it
  /// does not hold.
  run aReplacingImportRemovesTheRestTest =
    init
      .then(feed("n1", 1, 3))
      .then(write(3))
      .then(write(1))
      .then(open("n1", 1, 1, 3, "fresh", List(Set(2, 3)), 2))
      .then(stage("n1", 1, 0))
      .then(seal("n1", 1))
      .then(all { assert(outcome == "occupied"), abandon("n1", 1) })
      .then(open("n1", 1, 1, 3, "replace", List(Set(2, 3)), 2))
      .then(stage("n1", 1, 0))
      .then(seal("n1", 1))
      .then(all {
        assert(outcome == "sealed"),
        assert(kv == Map(2 -> "n1", 3 -> "n1")),
        assert(safety),
        tick(0),
      })

  /// Parcels stay in their span, out of order they do not seal, and the
  /// staged keys are bounded.
  run strayUnorderedAndFullTest =
    init
      .then(feed("n1", 1, 3))
      .then(open("n1", 1, 1, 1, "fresh", List(Set(2, 3)), 2))
      .then(stage("n1", 1, 0))
      .then(all { assert(outcome == "stray"), abandon("n1", 1) })
      .then(open("n1", 1, 1, 3, "fresh", List(Set(2), Set(1)), 2))
      .then(stage("n1", 1, 0))
      .then(stage("n1", 1, 1))
      .then(seal("n1", 1))
      .then(all { assert(outcome == "unordered"), feed("n2", 1, 3) })
      .then(open("n2", 2, 1, 3, "fresh", List(Set(2, 3)), 2))
      .then(stage("n2", 2, 0))
      .then(all { assert(outcome == "full"), assert(safety), tick(0) })

  /// An import past its deadline is dropped; one cannot open with a
  /// deadline passed.
  run aDeadlineDropsTheImportTest =
    init
      .then(feed("n1", 1, 3))
      .then(open("n1", 1, 1, 2, "fresh", List(Set(1)), 1))
      .then(tick(1))
      .then(all { assert(imports.keys() == Set(1)), tick(2) })
      .then(all { assert(imports == Map()), seal("n1", 1) })
      .then(all { assert(outcome == "unknown"), open("n1", 1, 1, 2, "fresh", List(Set(1)), 2) })
      .then(all { assert(outcome == "unfit"), assert(safety), tick(0) })

  /// A lock stops a seal, which stays open; a split waits for an open
  /// import.
  run aSealAndASplitWaitTest =
    init
      .then(feed("n1", 1, 3))
      .then(lock(1))
      .then(open("n1", 1, 1, 2, "fresh", List(Set(1)), 3))
      .then(stage("n1", 1, 0))
      .then(seal("n1", 1))
      .then(all { assert(outcome == "aborted"), assert(imports.keys() == Set(1)), lock(1) })
      .then(split(2))
      .then(all { assert(outcome == "importing"), assert(shardHi == 3), seal("n1", 1) })
      .then(all { assert(outcome == "sealed"), split(2) })
      .then(all { assert(outcome == "split"), assert(shardHi == 1), assert(safety), tick(0) })

  /// Only a sender a feed lets into the whole span opens an import; a
  /// feed moved or taken away later leaves an open import to seal, and
  /// lets no other open.
  run onlyAFedSenderOpensTest =
    init
      .then(open("n1", 1, 1, 2, "fresh", List(Set(1)), 2))
      .then(all { assert(outcome == "unfed"), feed("n1", 2, 3) })
      .then(open("n1", 1, 1, 2, "fresh", List(Set(1)), 2))
      .then(all { assert(outcome == "unfed"), feed("n1", 1, 1) })
      .then(open("n1", 1, 1, 2, "fresh", List(Set(1)), 2))
      .then(all { assert(outcome == "unfed"), feed("n1", 1, 2) })
      .then(open("n2", 1, 1, 2, "fresh", List(Set(1)), 2))
      .then(all { assert(outcome == "unfed"), open("n1", 1, 1, 2, "fresh", List(Set(1)), 2) })
      .then(all { assert(outcome == "imported"), stage("n1", 1, 0) })
      .then(feed("n1", 3, 3))
      .then(unfeed("n1"))
      .then(open("n1", 2, 3, 3, "fresh", List(Set(3)), 2))
      .then(all { assert(outcome == "unfed"), seal("n1", 1) })
      .then(all { assert(outcome == "sealed"), assert(kv == Map(1 -> "n1")), assert(safety), tick(0) })

  /// A fed sender asks the shard split ahead of an import, only in an
  /// empty span it feeds, at a key the shard splits at.
  run aSplitIsAskedOnlyInAnEmptyFedSpanTest =
    init
      .then(divide("n1", 2, 3, 2))
      .then(all { assert(outcome == "unfed"), feed("n2", 1, 1) })
      .then(divide("n2", 1, 1, 1))
      .then(all { assert(outcome == "unfit"), feed("n1", 2, 3) })
      .then(divide("n1", 2, 3, 1))
      .then(all { assert(outcome == "unfit"), write(3) })
      .then(divide("n1", 2, 3, 2))
      .then(all { assert(outcome == "occupied"), assert(asked == 0), divide("n1", 2, 2, 3) })
      .then(all {
        assert(outcome == "asked"),
        assert(asked == 3),
        assert(kv == Map(3 -> "w")),
        assert(safety),
        divide("n1", 2, 2, 2),
      })
      .then(all { assert(asked == 2), assert(safety), tick(0) })

  /// A ready import decided elsewhere holds its span until it is
  /// settled, past its deadline: a commit lands it as a seal would, an
  /// abort drops it.
  run aReadyImportWaitsToBeSettledTest =
    init
      .then(feed("n1", 1, 3))
      .then(write(3))
      .then(open("n1", 1, 1, 3, "replace", List(Set(1)), 1))
      .then(settle("n1", 1, true))
      .then(all { assert(outcome == "unjoined"), stage("n1", 1, 0) })
      .then(ready("n1", 1, false, 1))
      .then(all {
        assert(outcome == "prepared"),
        assert(kv == Map(3 -> "w")),
        assert(safety),
        write(3),
      })
      .then(all { assert(outcome == "aborted"), seal("n1", 1) })
      .then(all { assert(outcome == "joined"), abandon("n1", 1) })
      .then(all { assert(outcome == "joined"), tick(2) })
      .then(all { assert(imports.keys() == Set(1)), settle("n2", 1, true) })
      .then(all { assert(outcome == "unknown"), settle("n1", 1, true) })
      .then(all {
        assert(outcome == "settled"),
        assert(kv == Map(1 -> "n1")),
        assert(imports == Map()),
        assert(safety),
        open("n1", 2, 1, 3, "replace", List(Set(2)), 3),
      })
      .then(stage("n1", 2, 0))
      .then(ready("n1", 2, false, 3))
      .then(settle("n1", 2, false))
      .then(all {
        assert(outcome == "rolledBack"),
        assert(kv == Map(1 -> "n1")),
        assert(imports == Map()),
        assert(safety),
        tick(0),
      })

  /// Where the shard holds the primary, it aborts a ready import its
  /// sender did not settle once the transaction's deadline passes: the
  /// span is free again, and nothing landed.
  run thePrimaryAbortsPastTheDeadlineTest =
    init
      .then(feed("n1", 1, 3))
      .then(open("n1", 1, 1, 3, "replace", List(Set(1)), 3))
      .then(stage("n1", 1, 0))
      .then(ready("n1", 1, true, 1))
      .then(all { assert(outcome == "prepared"), follow(1, true) })
      .then(all { assert(outcome == "primary"), tick(1) })
      .then(all { assert(imports.keys() == Set(1)), assert(safety), tick(2) })
      .then(all {
        assert(imports == Map()),
        assert(kv == Map()),
        assert(safety),
        settle("n1", 1, true),
      })
      .then(all { assert(outcome == "unknown"), write(2) })
      .then(all { assert(outcome == "written"), assert(safety), tick(0) })

  /// A ready import decided elsewhere is closed as its primary decided,
  /// by whoever ran into its lock.
  run aReadyImportFollowsItsPrimaryTest =
    init
      .then(feed("n1", 1, 3))
      .then(open("n1", 1, 1, 3, "replace", List(Set(1)), 3))
      .then(stage("n1", 1, 0))
      .then(ready("n1", 1, false, 1))
      .then(tick(3))
      .then(all { assert(imports.keys() == Set(1)), follow(1, true) })
      .then(all {
        assert(outcome == "followed"),
        assert(kv == Map(1 -> "n1")),
        assert(imports == Map()),
        assert(safety),
        follow(1, false),
      })
      .then(all { assert(outcome == "unknown"), tick(0) })

  /// Two ready imports do not touch each other's spans.
  run readyImportsKeepApartTest =
    init
      .then(feed("n1", 1, 3))
      .then(open("n1", 1, 1, 2, "fresh", List(Set(1)), 3))
      .then(stage("n1", 1, 0))
      .then(ready("n1", 1, false, 3))
      .then(open("n1", 2, 2, 3, "fresh", List(Set(2)), 3))
      .then(stage("n1", 2, 0))
      .then(ready("n1", 2, false, 3))
      .then(all { assert(outcome == "aborted"), lock(3) })
      .then(open("n1", 2, 3, 3, "fresh", List(Set(3)), 3))
      .then(all { assert(outcome == "taken"), abandon("n1", 2) })
      .then(open("n1", 2, 3, 3, "fresh", List(Set(3)), 3))
      .then(stage("n1", 2, 0))
      .then(ready("n1", 2, false, 3))
      .then(all { assert(outcome == "aborted"), lock(3) })
      .then(ready("n1", 2, false, 3))
      .then(all { assert(outcome == "prepared"), assert(safety), tick(0) })

  /// A ready import waits for a transaction that holds a key of its
  /// span, even one it does not write.
  run aReadyWaitsForWhatItsSpanHoldsTest =
    init
      .then(feed("n1", 1, 3))
      .then(open("n1", 1, 2, 2, "fresh", List(Set(2)), 3))
      .then(stage("n1", 1, 0))
      .then(ready("n1", 1, false, 3))
      .then(open("n1", 2, 1, 3, "fresh", List(Set(1)), 3))
      .then(stage("n1", 2, 0))
      .then(ready("n1", 2, false, 3))
      .then(all { assert(outcome == "aborted"), settle("n1", 1, false) })
      .then(lock(3))
      .then(ready("n1", 2, false, 3))
      .then(all { assert(outcome == "aborted"), lock(3) })
      .then(ready("n1", 2, false, 3))
      .then(all { assert(outcome == "prepared"), assert(safety), tick(0) })

  /// A patch stages only the parcels the shard does not hold, and lands
  /// as a replacement does.
  run aPatchStagesOnlyWhatChangedTest =
    init
      .then(feed("n1", 1, 3))
      .then(open("n1", 1, 1, 3, "replace", List(Set(1), Set(2)), 3))
      .then(stage("n1", 1, 0))
      .then(stage("n1", 1, 1))
      .then(seal("n1", 1))
      .then(all { assert(kv == Map(1 -> "n1", 2 -> "n1")), open("n1", 2, 1, 3, "patch", List(Set(1), Set(2, 3)), 3) })
      .then(seal("n1", 2))
      .then(all { assert(outcome == "missing"), stage("n1", 2, 1) })
      .then(seal("n1", 2))
      .then(all {
        assert(outcome == "sealed"),
        assert(kv == Map(1 -> "n1", 2 -> "n1", 3 -> "n1")),
        assert(safety),
        open("n1", 1, 1, 3, "patch", List(Set(1)), 3),
      })
      .then(seal("n1", 1))
      .then(all {
        assert(outcome == "sealed"),
        assert(kv == Map(1 -> "n1")),
        assert(safety),
        tick(0),
      })
}
