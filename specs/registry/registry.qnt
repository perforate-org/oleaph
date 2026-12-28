// -*- mode: Bluespec; -*-

/// The registry the global meta shard s0 keeps, as a BFT shard (P5c): the
/// committee of every BFT shard and which crash fault tolerant spaces
/// each one takes the coordinator's word for, changed only by typed
/// mutations that every replica checks alike, each one version further.
/// Other shards follow the registry by its versions, as s0's state
/// certificates prove them. s0's committee changes too, and each follower
/// goes from the one it believes to the next on the word of the first.
///
/// The model is at the level of the protocol, not of the bytes:
///
/// - s0's consensus is `specs/dag`'s: its replicas apply the same
///   mutations in the same order, so the registry is one sequence here.
///   Its state certificates are `specs/attest`'s: a follower sees the
///   registry as it stood at some version s0 reached, never one it did
///   not.
/// - Signatures are unforgeable. A principal is a node, which sits in
///   committees, or an operator, which runs nodes and owns crash fault
///   tolerant spaces. A faulty operator and its nodes sign anything;
///   a correct one signs only what it consented to (`consent`), and may
///   consent to anything.
/// - Who must sign is the side that bears the risk (D1 of the plan): a
///   shard's committee changes once a quorum of its committee of today
///   closed its epoch with the change (`specs/tenure/tenure.qnt`); a
///   new shard is chartered with a quorum of s0's committee and with every
///   member of its own first one, each of which so says which key it votes
///   with there; a shard takes a space's word with a quorum of its
///   committee and the space's operator; a shard takes the keys a
///   space's operator imports into it, from a key on, with a quorum
///   of its committee alone (`Feed`), since the shard alone bears the
///   risk, in place of where that operator fed it from that space
///   before.
/// - A committee seats one node of each operator (`fit`), each of which
///   meets what s0's committee requires of members (`Require`): the
///   least a member runs on, and how many members may share a data
///   center. A quorum of s0's committee sets the requirements, each set
///   with a greater serial than the one before it; a set binds the
///   committees seated after it. The same members go on under other keys
///   whatever a set says since: their shard has made that change, and the
///   registry would never follow it past one it refused. Regions follow
///   the rule data centers do, so the model leaves them out.
/// - A charter names its shard's id, which the registry hands out once,
///   and the name of the space the shard keeps, which the registry
///   hands out once among every space's, crash fault tolerant ones
///   too.
/// - An operator says where its region meta listens (`Locate`), alone,
///   since it alone bears the risk of a wrong word; each word has a
///   greater serial than the one before it, so that none is played again.
///   An operator says where each of its nodes listens (`Listen`) by the
///   same rule, so that a committee that seats a node in a member's place
///   can name it. Where they listen is left out: the serial is what the
///   checks read.
/// - A node says itself, by the key its operator enrolled it under, which
///   key it votes with where a committee seats it next (`Pledge`): a
///   member votes with a key for one epoch of one shard
///   (`specs/tenure/tenure.qnt`). It pledges a key once, and a committee
///   that seats the node takes the pledge up, so that a key seats it once.
///   The keys members sit under after that are their shard's matter, and
///   left out, but for those of members that lost theirs: a change seats
///   them `anew`, under what they pledged. In the code a committee may seat the node under a pledge the
///   node has followed by another since, as the registry records the change
///   after the shard made it.
/// - A shard's committee splits the span of the space its shard
///   keeps (`Split`), with a quorum of its own (gathered through the
///   shard's blocks, `Order::Divide`), at a key strictly inside
///   the span, naming the span's epoch so that no consent splits it
///   twice. The keys from the split on go to a new shard under one id
///   past every id the registry records, decided by the same committee
///   from epoch 0, taking the word of the same spaces and the
///   imports of the same operators. Keys are
///   small numbers here; the spans of a space tile it (`tiled`).
///   The registry keeps each split by the shard and the epoch of the
///   span it split (`registry/split`), and a shard that follows it makes
///   every split of its span it has not made yet, earliest first, even
///   when it skips versions: its span is then the registry's
///   (`inStep`). Each split hands its keys on to the new shard's
///   replica, which starts from them (`Parted`).
///
/// The code is `oleaph_meta::global` (`crates/meta/src/global.rs`):
/// `Registry` is the state machine (`admits` and `apply`), `Mutation`
/// the mutations, and the registry in the meta shard's key-value state
/// the `history` here. `Owner` is what the registry's records of
/// operators and nodes say: an operator is admitted with the consent of a
/// quorum of s0's committee and its own, and vouches for its nodes, so a
/// committee seats only recorded nodes, one of each operator (`fit`).
/// `Spaces` is what the registry's records of crash fault tolerant
/// spaces say: an admitted operator claims each of its own
/// (`Mutation::Claim`), here before anything else. A space's name is
/// `Named`, kept under `registry/name/`, and `Registry::hold` hands it
/// out. A `Mix` is `Mutation::Leave`, a `Feed` is `Mutation::Feed`,
/// kept under `registry/feed/`, a `Locate` is
/// `Mutation::Locate`, kept under `registry/region/`, and a `Listen` is
/// `Mutation::Listen`, kept under `registry/listen/`, and a `Split` is
/// `Mutation::Split`, whose spans are kept under `registry/span/` and
/// checked by `Shard::split`. `Datacenter` and
/// `Cores` are what operators declare of their nodes (`Declaration`), and
/// a `Require` is `Mutation::Require`, kept under `registry/requirements`
/// and checked by `Requirements::met`.
module registry {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The nodes, each run by its operator.
  const Owner: str -> str
  /// The operators that sign anything, with their nodes.
  const Faulty: Set[str]
  /// s0's first committee, as its charter names it.
  const First: Set[str]
  /// The crash fault tolerant spaces, each with its operator.
  const Spaces: str -> str
  /// Where each node stands, and the cores it runs on, as its operator
  /// declares.
  const Datacenter: str -> str
  const Cores: str -> int
  /// The most shards chartered besides s0, and the highest epoch; splits
  /// may hand out two ids past them.
  const MaxShards: int
  const MaxEpoch: int

  pure val Nodes: Set[str] = Owner.keys()
  pure val Operators: Set[str] = Nodes.map(n => Owner.get(n))
  pure val Principals: Set[str] = Nodes.union(Operators)
  pure def faulty(p: str): bool =
    Faulty.contains(p) or (Nodes.contains(p) and Faulty.contains(Owner.get(p)))
  /// The committees a mutation may name: every nonempty set of nodes.
  pure val Seats: Set[Set[str]] = Nodes.powerset().exclude(Set(Set()))

  /// `f` and the quorum of a committee of `n`, as `committee::faults` and
  /// `committee::quorum`.
  pure def faults(n: int): int = (n - 1) / 3
  pure def quorum(n: int): int = n - faults(n)

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  /// How many members of a committee may share a data center: any, as
  /// many as it tolerates faults of (one where it tolerates none), or at
  /// most so many.
  type Share = Any | Faults | Most(int)

  /// What members must meet, as s0's committee's `serial`th set.
  type Requirements = { serial: int, least: int, share: Share }

  /// The keys a split may fall at, and the bound past every key: a
  /// space's keys are 0 to `End` - 1, as `Shard::split` sees them.
  pure val Keys: Set[int] = 1.to(2)
  pure val End: int = 3

  /// A change to the registry: `Charter` charters shard `shard`, decided
  /// by `members` from epoch 0, keeping the space `name`; `Change`
  /// hands a shard on to `members`
  /// in `epoch`; `Mix` has a shard take the coordinator's word for a
  /// space; `Feed` lets a space's operator import its keys into
  /// a shard from `start` on, and `Unfeed` takes that away
  /// (`Grant::Withdrawn`); `Locate` is an operator's `serial`th word on where its
  /// region meta listens; `Listen` is the `serial`th word of a node's
  /// operator on where the node listens; `Require` sets what members
  /// must meet; `Split` hands the keys of shard `shard`'s span from `at`
  /// on to a new shard, as the `gen`th change of its span; `Anchor`
  /// records the ledger of shard `shard` at `height`, which a quorum of
  /// its committee says it applied (`AnchorCertificate`).
  type Mutation =
    | Charter({ shard: int, members: Set[str], name: str })
    | Change({ shard: int, epoch: int, members: Set[str], anew: Set[str] })
    | Mix({ shard: int, space: str })
    | Feed({ shard: int, space: str, operator: str, start: int })
    | Unfeed({ shard: int, space: str, operator: str })
    | Locate({ operator: str, serial: int })
    | Listen({ node: str, serial: int })
    | Require(Requirements)
    | Split({ shard: int, gen: int, at: int })
    | Anchor({ shard: int, height: int })
    | Pledge({ node: str, key: int })

  /// What a version of the registry says.
  type Registry = {
    // Each shard's committee, s0's (0) among them.
    committees: int -> Set[str],
    epochs: int -> int,
    // Each shard with the spaces it mixes with.
    mixed: int -> Set[str],
    // Each shard with the operators it takes imports from: from which
    // space, into the keys from which on.
    feeds: int -> Set[{ space: str, operator: str, start: int }],
    // The names of every space, of either kind.
    names: Set[str],
    // Each operator's last word on its region meta, 0 before the first.
    regions: str -> int,
    // Each node's operator's last word on where it listens, 0 before the
    // first.
    listens: str -> int,
    // What members must meet.
    requirements: Requirements,
    // Each shard that keeps a space: the space's name, the first
    // key of its span, and how often its span changed (`registry/span`).
    spaces: int -> str,
    starts: int -> int,
    gens: int -> int,
    // Each split, by the shard and the epoch of the span it split: its
    // key and the new shard (`registry/split`).
    splits: (int, int) -> (int, int),
    // The key each node votes with where it is seated next, 0 for none
    // (`registry/pledge`), and every key it ever pledged
    // (`registry/pledged`).
    pledge: str -> int,
    pledged: str -> Set[int],
    // Each shard with a ledger anchored: the height of the last
    // (`registry/anchor`).
    anchors: int -> int,
  }

  /// The span a shard's replica holds: its first key, its bound, and its
  /// epoch (`ShardState`).
  type Held = { start: int, end: int, gen: int }

  /// A recorded mutation: what it did, and the committee whose quorum
  /// it rested on.
  type Record = { mutation: Mutation, shard: int, by: Set[str] }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// Every mutation recorded, by the version it made, from 1.
  var log: int -> Record
  /// The registry at each version, from 0.
  var history: int -> Registry
  /// Ghost: what each correct principal consented to.
  var consented: Set[(str, Mutation)]
  /// The version each other shard follows, and what it believes of the
  /// registry there.
  var followed: int -> int
  var believed: int -> Registry
  /// The epoch of the committee of s0's whose certificates each other shard
  /// takes.
  var trusted: int -> int
  /// The span each shard's replica holds, once it has one.
  var held: int -> Held

  pure val Shards: Set[int] = 1.to(MaxShards)
  /// The shards that follow: those a charter names, and those splits
  /// hand out.
  pure val Followers: Set[int] = 1.to(MaxShards + 2)
  /// The epochs a span may be split in: a bound for the model checker.
  pure val Gens: List[int] = range(0, 2)
  /// The most mutations a run records: a bound for the model checker.
  pure val Bound: int = 8
  pure val Versions: Set[int] = 0.to(Bound)

  def version: int = log.keys().size()
  def now: Registry = history.get(version)

  // ------------------------------------------------------------------
  // The rules
  // ------------------------------------------------------------------

  /// One node of each operator.
  pure def fit(members: Set[str]): bool =
    members != Set() and members.map(n => Owner.get(n)).size() == members.size()

  /// Whether `count` members of a committee of `n` may share a data
  /// center, as `share::allows`.
  pure def allows(share: Share, count: int, n: int): bool = match share {
    | Any => true
    | Faults => count <= faults(n) or count == 1
    | Most(most) => count <= most
  }

  /// Whether `members` meet `req`: each runs on the least, and no data
  /// center holds more of them than may share one.
  pure def meets(req: Requirements, members: Set[str]): bool = and {
    members.forall(n => Cores.get(n) >= req.least),
    members.forall(n =>
      allows(req.share, members.filter(m => Datacenter.get(m) == Datacenter.get(n)).size(), members.size())),
  }

  /// Whether `signers` hold a quorum of `committee`.
  pure def quorumOf(committee: Set[str], signers: Set[str]): bool =
    committee.intersect(signers).size() >= quorum(committee.size())

  /// The bound of shard `s`'s span in `r`: the next start in its
  /// space, or `End`.
  pure def endOf(r: Registry, s: int): int =
    r.spaces.keys()
      .filter(t => r.spaces.get(t) == r.spaces.get(s) and r.starts.get(t) > r.starts.get(s))
      .fold(End, (bound, t) => if (r.starts.get(t) < bound) r.starts.get(t) else bound)

  /// The height of the last checkpoint of shard `s` that `r` anchors, 0
  /// before the first.
  pure def anchorOf(r: Registry, s: int): int =
    if (r.anchors.keys().contains(s)) r.anchors.get(s) else 0

  /// The id a split hands out on `r`: one past every id it records.
  pure def fresh(r: Registry): int =
    r.committees.keys().fold(0, (most, t) => if (t > most) t else most) + 1

  /// The nodes among `members` that shard `s`'s committee in `r` does not
  /// seat.
  pure def arrivals(r: Registry, s: int, members: Set[str]): Set[str] =
    members.exclude(r.committees.get(s))

  /// Whom change `c` seats under the key they pledged.
  pure def pledging(r: Registry, shard: int, members: Set[str], anew: Set[str]): Set[str] =
    arrivals(r, shard, members).union(anew)

  /// Whether `m` may be recorded on `r`, the registry now, signed by
  /// `signers`: the checks of the registry's state machine.
  pure def admits(r: Registry, m: Mutation, signers: Set[str]): bool = match m {
    | Charter(c) =>
      Shards.contains(c.shard) and not(r.committees.keys().contains(c.shard))
        and not(r.names.contains(c.name))
        and fit(c.members) and meets(r.requirements, c.members)
        and quorumOf(r.committees.get(0), signers) and c.members.subseteq(signers)
    | Change(c) =>
      r.committees.keys().contains(c.shard) and c.epoch == r.epochs.get(c.shard) + 1
        and c.epoch <= MaxEpoch and fit(c.members) and c.anew.subseteq(c.members)
        and (c.members == r.committees.get(c.shard) or meets(r.requirements, c.members))
        and pledging(r, c.shard, c.members, c.anew).forall(n => r.pledge.get(n) > 0)
        and quorumOf(r.committees.get(c.shard), signers)
    | Mix(x) =>
      r.committees.keys().contains(x.shard) and x.shard != 0
        and not(r.mixed.get(x.shard).contains(x.space))
        and quorumOf(r.committees.get(x.shard), signers)
        and signers.contains(Spaces.get(x.space))
    | Feed(f) =>
      r.committees.keys().contains(f.shard) and f.shard != 0
        and Spaces.get(f.space) == f.operator
        and quorumOf(r.committees.get(f.shard), signers)
    // Anyone's feed, the space's operator's or not: taking leave away
    // asks nothing of the space.
    | Unfeed(f) =>
      r.committees.keys().contains(f.shard) and f.shard != 0
        and quorumOf(r.committees.get(f.shard), signers)
    | Locate(l) =>
      l.serial > r.regions.get(l.operator)
        and signers.contains(l.operator)
    | Listen(l) =>
      l.serial > r.listens.get(l.node)
        and signers.contains(Owner.get(l.node))
    | Require(q) =>
      q.serial > r.requirements.serial
        and quorumOf(r.committees.get(0), signers)
    | Split(d) =>
      r.spaces.keys().contains(d.shard) and d.gen == r.gens.get(d.shard)
        and r.starts.get(d.shard) < d.at and d.at < endOf(r, d.shard)
        and fresh(r) <= MaxShards + 2
        and quorumOf(r.committees.get(d.shard), signers)
    // Of any shard, s0 too: a quorum of its committee, as s0 knows it,
    // says it applied it, the headers of a DAG certificate, and it is past
    // the one anchored before. The committee may have been succeeded, and
    // then `f + 1` are not enough (`specs/tenure`).
    | Anchor(a) =>
      r.committees.keys().contains(a.shard) and a.height > anchorOf(r, a.shard)
        and quorumOf(r.committees.get(a.shard), signers)
    | Pledge(p) =>
      not(r.pledged.get(p.node).contains(p.key))
        and signers.contains(p.node)
  }

  /// `r` with `m` made.
  pure def apply(r: Registry, m: Mutation): Registry = match m {
    | Charter(c) =>
      {
        ...r,
        committees: r.committees.put(c.shard, c.members),
        epochs: r.epochs.put(c.shard, 0),
        mixed: r.mixed.put(c.shard, Set()),
        feeds: r.feeds.put(c.shard, Set()),
        names: r.names.union(Set(c.name)),
        spaces: r.spaces.put(c.shard, c.name),
        starts: r.starts.put(c.shard, 0),
        gens: r.gens.put(c.shard, 0),
      }
    | Change(c) =>
      val came = pledging(r, c.shard, c.members, c.anew)
      {
        ...r,
        committees: r.committees.put(c.shard, c.members),
        epochs: r.epochs.put(c.shard, c.epoch),
        pledge: r.pledge.keys().mapBy(n => if (came.contains(n)) 0 else r.pledge.get(n)),
      }
    | Mix(x) =>
      { ...r, mixed: r.mixed.setBy(x.shard, ns => ns.union(Set(x.space))) }
    | Feed(f) =>
      val fed = { space: f.space, operator: f.operator, start: f.start }
      {
        ...r,
        feeds: r.feeds.setBy(f.shard, fs =>
          fs.filter(e => not(e.space == f.space and e.operator == f.operator)).union(Set(fed))),
      }
    | Unfeed(f) =>
      {
        ...r,
        feeds: r.feeds.setBy(f.shard, fs =>
          fs.filter(e => not(e.space == f.space and e.operator == f.operator))),
      }
    | Locate(l) => { ...r, regions: r.regions.set(l.operator, l.serial) }
    | Listen(l) => { ...r, listens: r.listens.set(l.node, l.serial) }
    | Require(q) => { ...r, requirements: q }
    | Split(d) =>
      val right = fresh(r)
      {
        ...r,
        committees: r.committees.put(right, r.committees.get(d.shard)),
        epochs: r.epochs.put(right, 0),
        mixed: r.mixed.put(right, r.mixed.get(d.shard)),
        feeds: r.feeds.put(right, r.feeds.get(d.shard)),
        spaces: r.spaces.put(right, r.spaces.get(d.shard)),
        starts: r.starts.put(right, d.at),
        gens: r.gens.set(d.shard, d.gen + 1).put(right, d.gen + 1),
        splits: r.splits.put((d.shard, d.gen), (d.at, right)),
      }
    | Anchor(a) => { ...r, anchors: r.anchors.put(a.shard, a.height) }
    | Pledge(p) =>
      {
        ...r,
        pledge: r.pledge.set(p.node, p.key),
        pledged: r.pledged.setBy(p.node, ks => ks.union(Set(p.key))),
      }
  }

  /// The shard a mutation is about, and the committee it rests on.
  pure def about(r: Registry, m: Mutation): (int, Set[str]) = match m {
    | Charter(c) => (c.shard, r.committees.get(0))
    | Change(c) => (c.shard, r.committees.get(c.shard))
    | Mix(x) => (x.shard, r.committees.get(x.shard))
    | Feed(f) => (f.shard, r.committees.get(f.shard))
    | Unfeed(f) => (f.shard, r.committees.get(f.shard))
    // s0 records it on the operator's word alone.
    | Locate(_) => (0, Set())
    | Listen(_) => (0, Set())
    | Require(_) => (0, r.committees.get(0))
    | Split(d) => (d.shard, r.committees.get(d.shard))
    | Anchor(a) => (a.shard, r.committees.get(a.shard))
    // s0 records it on the node's word alone.
    | Pledge(_) => (0, Set())
  }

  /// The serials an operator's word or a set of requirements may have,
  /// the least cores a set may ask, and its shares: bounds for the model
  /// checker.
  pure val Serials: Set[int] = 1.to(2)
  /// The heights a checkpoint to anchor may have.
  pure val Heights: Set[int] = 1.to(2)
  /// The keys a node may pledge; it pledged 1 before the runs start.
  pure val Pledges: Set[int] = 1.to(2)
  pure val Leasts: Set[int] = Set(0, 8)
  pure val Shares: Set[Share] = Set(Any, Faults, Most(1))

  /// The registry before any mutation.
  pure val Genesis: Registry = {
    committees: Map(0 -> First),
    epochs: Map(0 -> 0),
    mixed: Map(0 -> Set()),
    feeds: Map(0 -> Set()),
    names: Spaces.keys(),
    regions: Operators.mapBy(_ => 0),
    listens: Nodes.mapBy(_ => 0),
    requirements: { serial: 0, least: 0, share: Any },
    spaces: Map(),
    starts: Map(),
    gens: Map(),
    splits: Map(),
    anchors: Map(),
    pledge: Nodes.mapBy(_ => 1),
    pledged: Nodes.mapBy(_ => Set(1)),
  }

  /// The names a charter may give its space: a new one, and one a
  /// crash fault tolerant space has.
  pure val Names: Set[str] = Set("ledger").union(Spaces.keys())

  /// Members that may lose the key they vote with.
  pure val Losers: Set[str] = Set("b1")

  /// The mutations a principal may consent to, or a submitter send.
  pure val Mutations: Set[Mutation] =
    tuples(Shards, Seats, Names).map(t => Charter({ shard: t._1, members: t._2, name: t._3 }))
      .union(tuples(0.to(MaxShards), 1.to(MaxEpoch), Seats, Set(Set(), Losers)).map(t =>
        Change({ shard: t._1, epoch: t._2, members: t._3, anew: t._4 })))
      .union(tuples(Shards, Spaces.keys()).map(t => Mix({ shard: t._1, space: t._2 })))
      .union(tuples(Shards, Spaces.keys(), Operators, Keys).map(t =>
        Feed({ shard: t._1, space: t._2, operator: t._3, start: t._4 })))
      .union(tuples(Shards, Spaces.keys(), Operators).map(t =>
        Unfeed({ shard: t._1, space: t._2, operator: t._3 })))
      .union(tuples(Operators, Serials).map(t => Locate({ operator: t._1, serial: t._2 })))
      .union(tuples(Nodes, Serials).map(t => Listen({ node: t._1, serial: t._2 })))
      .union(tuples(Serials, Leasts, Shares).map(t => Require({ serial: t._1, least: t._2, share: t._3 })))
      .union(tuples(Shards, 0.to(1), Keys).map(t => Split({ shard: t._1, gen: t._2, at: t._3 })))
      .union(tuples(0.to(MaxShards), Heights).map(t => Anchor({ shard: t._1, height: t._2 })))
      .union(tuples(Nodes, Pledges).map(t => Pledge({ node: t._1, key: t._2 })))

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action init = all {
    log' = Map(),
    history' = Map(0 -> Genesis),
    consented' = Set(),
    followed' = Followers.mapBy(_ => 0),
    believed' = Followers.mapBy(_ => Genesis),
    trusted' = Followers.mapBy(_ => 0),
    held' = Map(),
  }

  /// The correct principals `ps` consent to `m`.
  action consent(ps: Set[str], m: Mutation): bool = all {
    ps.forall(p => not(faulty(p))),
    consented' = consented.union(ps.map(p => (p, m))),
    log' = log, history' = history, followed' = followed, believed' = believed,
    trusted' = trusted, held' = held,
  }

  /// Someone submits `m` signed by `signers`, and s0 records it if its
  /// state machine admits it. A correct principal's signature is there
  /// only if it consented.
  action record(m: Mutation, signers: Set[str]): bool = all {
    version < Bound,
    signers.forall(p => faulty(p) or consented.contains((p, m))),
    admits(now, m, signers),
    val (shard, by) = about(now, m)
    all {
      log' = log.put(version + 1, { mutation: m, shard: shard, by: by }),
      history' = history.put(version + 1, apply(now, m)),
    },
    consented' = consented, followed' = followed, believed' = believed,
    trusted' = trusted, held' = held,
  }

  /// Shard `s` follows version `v`, which an s0 certificate proves: in
  /// the code, its ledger takes a `Listed` order of s0's proofs, which
  /// `Listings` reads, on terms that follow s0 (`Setting::Follow`), and
  /// only of a version later than the one its terms hold. Its members
  /// fetch the proofs from s0's members now and then (`chores::follow`,
  /// `Call::Listed`), so the action may come at any step.
  ///
  /// A shard has a replica once chartered, holding the whole space
  /// it keeps, or once the shard it split from made the split
  /// (`Parted`); until then, nothing follows for it. As it follows, it
  /// makes each split the registry records of its span from the epoch it
  /// holds on (`Ledger::list`), and the new shard's replica starts from
  /// what each hands on, on the terms the split left: following the same
  /// version (`Parted::new`), so that it follows only later ones.
  ///
  /// The certificate is of the committee the shard believes of s0. What
  /// the registry says there of s0's own committee does not change whom it
  /// believes (`Terms::follow`): that may be the one before.
  action follow(s: int, v: int): bool = all {
    v <= version,
    v > followed.get(s),
    certifies(trusted.get(s), v),
    val r = history.get(v)
    val whole = { start: 0, end: End, gen: 0 }
    val after = parted(r, s, if (held.keys().contains(s)) held else held.put(s, whole))
    val moved = after.keys().exclude(held.keys()).union(Set(s))
    all {
      hasReplica(r, s),
      held' = after,
      followed' = followed.keys().mapBy(t => if (moved.contains(t)) v else followed.get(t)),
      believed' = believed.keys().mapBy(t => if (moved.contains(t)) r else believed.get(t)),
      trusted' = trusted.keys().mapBy(t => if (moved.contains(t)) trusted.get(s) else trusted.get(t)),
    },
    log' = log, history' = history, consented' = consented,
  }

  /// Whether a replica of shard `s` keeps it by now, or a charter that `r`
  /// records has one start.
  def hasReplica(r: Registry, s: int): bool =
    held.keys().contains(s) or (r.spaces.keys().contains(s) and r.starts.get(s) == 0)

  /// Whether s0's committee of epoch `e` certifies version `v`: it decided
  /// s0 when the registry stood there. A committee that takes over finds
  /// the registry as the one before left it, and records only then that it
  /// took over.
  def certifies(e: int, v: int): bool =
    val recorded = history.get(v).epochs.get(0)
    e == recorded or and {
      e == recorded + 1,
      v < version,
      history.get(v + 1).epochs.get(0) == e,
    }

  /// Shard `s` believes the committee that the one of s0's it believes
  /// handed s0 on to: in the code, its ledger takes an `Order::Succeed` of
  /// the closings of a quorum of that one (`Terms::succeed`), which its
  /// members bring from s0's (`chores::follow`). Only the next committee is
  /// ever named by them (`specs/tenure/tenure.qnt`), so this one is what
  /// the registry records.
  action succeed(s: int): bool = all {
    trusted.get(s) < now.epochs.get(0),
    hasReplica(now, s),
    trusted' = trusted.set(s, trusted.get(s) + 1),
    held' = if (held.keys().contains(s)) held else held.put(s, { start: 0, end: End, gen: 0 }),
    log' = log, history' = history, consented' = consented,
    followed' = followed, believed' = believed,
  }

  /// What the replicas hold once shard `s`'s makes each split `r` records
  /// of its span, earliest first, from the epoch it holds: its span ends
  /// at the split, and the new shard's replica holds the rest.
  pure def parted(r: Registry, s: int, spans: int -> Held): int -> Held =
    Gens.foldl(spans, (acc, g) =>
      val mine = acc.get(s)
      if (mine.gen == g and r.splits.keys().contains((s, g)))
        val split = r.splits.get((s, g))
        acc.set(s, { ...mine, end: split._1, gen: g + 1 })
          .put(split._2, { start: split._1, end: mine.end, gen: g + 1 })
      else acc)

  pure val Correct: Set[str] = Principals.filter(p => not(faulty(p)))

  action step = among(Mutations)

  /// Steps that charter shards and split them, and nothing else: those of
  /// a run that hands two new shards on at once, which `step` seldom finds.
  action parting = among(Mutations.filter(m => match m {
    | Charter(_) => true
    | Split(_) => true
    | _ => false
  }))

  /// A step that consents to one of `mutations`, records one, follows, or
  /// has a follower believe s0's next committee.
  action among(mutations: Set[Mutation]): bool = any {
    nondet ps = Correct.powerset().oneOf()
    nondet m = mutations.oneOf()
    consent(ps, m),
    // Mostly what someone consented to: anything else needs a quorum of
    // faulty signers, which the state machine refuses.
    nondet m = (if (consented == Set()) mutations else consented.map(c => c._2)).oneOf()
    // Everyone who may sign it: who consented varies, and a subset of
    // every size would cost the simulation most of its speed.
    val signers = Principals.filter(p => faulty(p) or consented.contains((p, m)))
    record(m, signers),
    nondet s = Followers.oneOf()
    nondet v = Versions.oneOf()
    follow(s, v),
    nondet s = Followers.oneOf()
    succeed(s),
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Each mutation is one version: version `v` is the registry after the
  /// first `v` records.
  val versioned: bool = Versions.forall(v => and {
    history.keys().contains(v) iff v <= version,
    log.keys().contains(v) iff (1 <= v and v <= version),
    log.keys().contains(v) implies history.get(v) == apply(history.get(v - 1), log.get(v).mutation),
  })

  pure def changes(m: Mutation): bool = match m {
    | Change(_) => true
    | Charter(_) => false
    | Mix(_) => false
    | Feed(_) => false
    | Unfeed(_) => false
    | Locate(_) => false
    | Listen(_) => false
    | Require(_) => false
    | Split(_) => false
    | Anchor(_) => false
    | Pledge(_) => false
  }

  /// The name a charter gives its space, or none.
  pure def nameOf(m: Mutation): Set[str] = match m {
    | Charter(c) => Set(c.name)
    | Change(_) => Set()
    | Mix(_) => Set()
    | Feed(_) => Set()
    | Unfeed(_) => Set()
    | Locate(_) => Set()
    | Listen(_) => Set()
    | Require(_) => Set()
    | Split(_) => Set()
    | Anchor(_) => Set()
    | Pledge(_) => Set()
  }

  /// No id or name is handed out twice: each charter names a shard no
  /// record named before, and a name no crash fault tolerant space
  /// and no charter before has.
  val freshIds: bool = log.keys().forall(i => match log.get(i).mutation {
    | Charter(c) =>
      log.get(i).shard != 0
        and not(Spaces.keys().contains(c.name))
        and log.keys().forall(j => j < i implies and {
          log.get(j).shard != log.get(i).shard,
          not(nameOf(log.get(j).mutation).contains(c.name)),
        })
    | Split(_) =>
      history.get(i).committees.keys().size() == history.get(i - 1).committees.keys().size() + 1
    | Change(_) => true
    | Mix(_) => true
    | Feed(_) => true
    | Unfeed(_) => true
    | Locate(_) => true
    | Listen(_) => true
    | Require(_) => true
    | Anchor(_) => true
    | Pledge(_) => true
  })

  /// An anchor never goes back: each checkpoint recorded is past the one
  /// the registry anchored of its shard before, and no other mutation
  /// moves an anchor.
  val anchored: bool = log.keys().forall(i =>
    val before = history.get(i - 1)
    val after = history.get(i)
    before.committees.keys().forall(s => anchorOf(after, s) >= anchorOf(before, s))
      and match log.get(i).mutation {
        | Anchor(a) => anchorOf(after, a.shard) == a.height and a.height > anchorOf(before, a.shard)
        | Charter(_) => after.anchors == before.anchors
        | Change(_) => after.anchors == before.anchors
        | Mix(_) => after.anchors == before.anchors
        | Feed(_) => after.anchors == before.anchors
        | Unfeed(_) => after.anchors == before.anchors
        | Locate(_) => after.anchors == before.anchors
        | Listen(_) => after.anchors == before.anchors
        | Require(_) => after.anchors == before.anchors
        | Split(_) => after.anchors == before.anchors
        | Pledge(_) => after.anchors == before.anchors
      })

  /// The serial of `operator`'s word that `m` is, or none.
  pure def serialOf(m: Mutation, operator: str): Set[int] = match m {
    | Locate(l) => if (l.operator == operator) Set(l.serial) else Set()
    | Charter(_) => Set()
    | Change(_) => Set()
    | Mix(_) => Set()
    | Feed(_) => Set()
    | Unfeed(_) => Set()
    | Listen(_) => Set()
    | Require(_) => Set()
    | Split(_) => Set()
    | Anchor(_) => Set()
    | Pledge(_) => Set()
  }

  /// The serial of `node`'s operator's word on where it listens that `m`
  /// is, or none.
  pure def listenOf(m: Mutation, node: str): Set[int] = match m {
    | Listen(l) => if (l.node == node) Set(l.serial) else Set()
    | Charter(_) => Set()
    | Change(_) => Set()
    | Mix(_) => Set()
    | Feed(_) => Set()
    | Unfeed(_) => Set()
    | Locate(_) => Set()
    | Require(_) => Set()
    | Split(_) => Set()
    | Anchor(_) => Set()
    | Pledge(_) => Set()
  }

  /// The serial of the requirements `m` sets, or none.
  pure def setOf(m: Mutation): Set[int] = match m {
    | Require(q) => Set(q.serial)
    | Charter(_) => Set()
    | Change(_) => Set()
    | Mix(_) => Set()
    | Feed(_) => Set()
    | Unfeed(_) => Set()
    | Locate(_) => Set()
    | Listen(_) => Set()
    | Split(_) => Set()
    | Anchor(_) => Set()
    | Pledge(_) => Set()
  }

  //= docs/bft.md#record-something
  //# A record with a serial replaces the last one only if its serial is higher.
  /// No word of an operator's, and no set of requirements, is played
  /// again: each has a greater serial than every one of its kind
  /// recorded before it.
  val advancing: bool = log.keys().forall(i => match log.get(i).mutation {
    | Locate(l) =>
      log.keys().forall(j => j < i implies serialOf(log.get(j).mutation, l.operator).forall(n => n < l.serial))
    | Listen(l) =>
      log.keys().forall(j => j < i implies listenOf(log.get(j).mutation, l.node).forall(n => n < l.serial))
    | Require(q) =>
      log.keys().forall(j => j < i implies setOf(log.get(j).mutation).forall(n => n < q.serial))
    | Charter(_) => true
    | Change(_) => true
    | Mix(_) => true
    | Feed(_) => true
    | Unfeed(_) => true
    | Split(_) => true
    | Anchor(_) => true
    | Pledge(_) => true
  })

  /// The committee a record seats, or none.
  pure def seatsOf(m: Mutation): Set[Set[str]] = match m {
    | Charter(c) => Set(c.members)
    | Change(c) => Set(c.members)
    | Mix(_) => Set()
    | Feed(_) => Set()
    | Unfeed(_) => Set()
    | Locate(_) => Set()
    | Listen(_) => Set()
    | Require(_) => Set()
    | Split(_) => Set()
    | Anchor(_) => Set()
    | Pledge(_) => Set()
  }

  //= docs/bft.md#requirements
  //# A committee that does not meet it is not recorded, except when the same
  //# members only change their keys.
  /// Every committee seated meets what the registry required when its
  /// members were seated.
  val required: bool = log.keys().forall(i =>
    val before = history.get(i - 1)
    seatsOf(log.get(i).mutation).forall(members => or {
      before.committees.keys().contains(log.get(i).shard)
        and before.committees.get(log.get(i).shard) == members,
      meets(before.requirements, members),
    }))

  //= docs/bft.md#start-a-committee
  //# The last word of a `member` line is the operator, who can have only one
  //# seat.
  //= docs/bft.md#record-something
  //# Only recorded nodes can sit on a committee, one for each operator.
  /// Every committee seats one node of each operator, and each shard's
  /// epochs run on one at a time from 0.
  val chained: bool = now.committees.keys().forall(s =>
    fit(now.committees.get(s))
      and now.epochs.get(s)
        == log.keys().filter(v => log.get(v).shard == s and changes(log.get(v).mutation)).size())

  /// The key change `i` seats `node` under, if it was no member before or
  /// lost its own.
  def takenUp(i: int, node: str): Set[int] =
    val before = history.get(i - 1)
    match log.get(i).mutation {
      | Change(c) => if (pledging(before, c.shard, c.members, c.anew).contains(node)) Set(before.pledge.get(node)) else Set()
      | Charter(_) => Set()
      | Mix(_) => Set()
      | Feed(_) => Set()
      | Unfeed(_) => Set()
      | Locate(_) => Set()
      | Listen(_) => Set()
      | Require(_) => Set()
      | Split(_) => Set()
      | Anchor(_) => Set()
      | Pledge(_) => Set()
    }

  //= docs/bft.md#replacing-members-automatically
  //# A member that lost its vote key gets its seat back through the key it
  //# posted to the registry.
  /// A committee seats a node that was no member, or lost its key, under
  /// one it pledged,
  /// and no two do under the same one.
  val seatedOnce: bool = log.keys().forall(i => Nodes.forall(n =>
    takenUp(i, n).forall(k => and {
      k != 0,
      log.keys().forall(j => j < i implies not(takenUp(j, n).contains(k))),
    })))

  //= docs/bft.md#replacing-members-automatically
  //# endorse the change, and carry it out once a quorum agrees
  /// What a record rests on: a committee with no more than `f` faulty
  /// members had a correct member consent; a mix had its space's
  /// operator consent, and a region its operator, unless that operator
  /// is faulty.
  val consentedTo: bool = log.keys().forall(i =>
    val r = log.get(i)
    val honest = r.by.filter(n => faulty(n)).size() <= faults(r.by.size())
    val byCommittee = honest implies r.by.exists(n => not(faulty(n)) and consented.contains((n, r.mutation)))
    match r.mutation {
      | Mix(x) =>
        val owner = Spaces.get(x.space)
        byCommittee and (faulty(owner) or consented.contains((owner, r.mutation)))
      | Feed(_) => byCommittee
      | Unfeed(_) => byCommittee
      | Charter(c) =>
        byCommittee and c.members.forall(n => faulty(n) or consented.contains((n, r.mutation)))
      | Change(_) => byCommittee
      | Require(_) => byCommittee
      | Split(_) => byCommittee
      | Anchor(_) => byCommittee
      | Locate(l) => faulty(l.operator) or consented.contains((l.operator, r.mutation))
      | Listen(l) => faulty(Owner.get(l.node)) or consented.contains((Owner.get(l.node), r.mutation))
      | Pledge(p) => faulty(p.node) or consented.contains((p.node, r.mutation))
    })

  /// The spans of each space start apart, one of them at its first
  /// key, and each before `End`: they tile the space.
  val tiled: bool = now.spaces.keys().forall(s => and {
    0 <= now.starts.get(s),
    now.starts.get(s) < End,
    now.spaces.keys().exists(t => now.spaces.get(t) == now.spaces.get(s) and now.starts.get(t) == 0),
    now.spaces.keys().forall(t =>
      (t != s and now.spaces.get(t) == now.spaces.get(s)) implies now.starts.get(t) != now.starts.get(s)),
  })

  /// A shard believes the registry as it stood at a version s0 reached.
  val followers: bool = Followers.forall(s =>
    followed.get(s) <= version and believed.get(s) == history.get(followed.get(s)))

  /// A shard believes a committee that s0 had, which certified the version
  /// it follows.
  val trusting: bool = Followers.forall(s => and {
    trusted.get(s) <= now.epochs.get(0),
    followed.get(s) > 0 implies
      history.get(followed.get(s)).epochs.get(0) <= trusted.get(s),
  })

  /// A replica that followed holds the span the registry records of its
  /// shard at the version it follows, whatever versions it skipped.
  val inStep: bool = held.keys().forall(s =>
    val r = believed.get(s)
    (followed.get(s) > 0 and r.spaces.keys().contains(s)) implies
      held.get(s) == { start: r.starts.get(s), end: endOf(r, s), gen: r.gens.get(s) })

  /// A shard takes imports only from a space's own operator.
  val fedByOperator: bool = now.feeds.keys().forall(s =>
    now.feeds.get(s).forall(e => Spaces.get(e.space) == e.operator))

  /// Each operator feeds a shard from a space into one span at most.
  val oneFeed: bool = now.feeds.keys().forall(s =>
    now.feeds.get(s).forall(e => now.feeds.get(s).forall(o =>
      (o.space == e.space and o.operator == e.operator) implies o == e)))

  val safety: bool =
    versioned and freshIds and advancing and chained and required and consentedTo and followers and trusting and tiled
      and inStep and fedByOperator and oneFeed and anchored and seatedOnce
}

/// Four operators, one of them faulty, a node each in s0's first
/// committee, and a second node of one correct operator.
module n4f1 {
  import registry(
    Owner = Map("a1" -> "a", "a2" -> "a", "b1" -> "b", "c1" -> "c", "d1" -> "d"),
    Faulty = Set("d"),
    First = Set("a1", "b1", "c1", "d1"),
    Spaces = Map("logs" -> "b", "sink" -> "d"),
    // a1 and d1 share a data center; b1 runs on fewer cores.
    Datacenter = Map("a1" -> "tokyo-1", "a2" -> "osaka-2", "b1" -> "tokyo-2", "c1" -> "osaka-1", "d1" -> "tokyo-1"),
    Cores = Map("a1" -> 8, "a2" -> 8, "b1" -> 4, "c1" -> 8, "d1" -> 8),
    MaxShards = 1,
    MaxEpoch = 2,
  ).*

  val ledger = Set("a1", "b1", "c1")
  val charter = Charter({ shard: 1, members: ledger, name: "ledger" })

  /// s0 charters a shard once its committee and the shard's first one
  /// consent, and a follower then sees it.
  run charterTest =
    init
      .then(consent(Set("a1"), charter))
      .then(consent(Set("b1"), charter))
      .then(consent(Set("c1"), charter))
      .then(record(charter, Set("a1", "b1", "c1")))
      .then(all { assert(now.committees.get(1) == ledger), follow(1, 1) })
      .then(all { assert(believed.get(1).committees.get(1) == ledger), assert(safety), consent(Set("a1"), charter) })

  /// The faulty operator's node alone does not charter a shard.
  run forgedCharterTest =
    init
      .then(record(Charter({ shard: 1, members: Set("d1"), name: "ledger" }), Set("d1", "d")))
      .fail()

  /// An id is handed out once, and s0's never.
  run takenIdTest =
    val again = Charter({ shard: 1, members: Set("a2", "b1", "c1"), name: "audit" })
    charterTest
      .then(consent(Set("a1", "a2", "b1", "c1"), again))
      .then(record(again, Set("a1", "a2", "b1", "c1")))
      .fail()

  /// A name is handed out once: a crash fault tolerant space has
  /// this one.
  run takenNameTest =
    val logs = Charter({ shard: 1, members: ledger, name: "logs" })
    init
      .then(consent(Set("a1", "b1", "c1"), logs))
      .then(record(logs, Set("a1", "b1", "c1")))
      .fail()

  run metaIdTest =
    val meta = Charter({ shard: 0, members: ledger, name: "ledger" })
    init
      .then(consent(Set("a1", "b1", "c1"), meta))
      .then(record(meta, Set("a1", "b1", "c1")))
      .fail()

  /// A shard changes its committee with a quorum of today's, one epoch on.
  run changeTest =
    val handed = Change({ shard: 1, epoch: 1, members: Set("a2", "b1", "c1", "d1"), anew: Set() })
    charterTest
      .then(consent(Set("a1"), handed))
      .then(consent(Set("b1"), handed))
      .then(consent(Set("c1"), handed))
      .then(record(handed, Set("a1", "b1", "c1")))
      .then(all { assert(now.epochs.get(1) == 1), assert(safety), follow(1, 2) })

  /// Short of a quorum of today's committee, it does not.
  run shortChangeTest =
    val handed = Change({ shard: 1, epoch: 1, members: Set("d1"), anew: Set() })
    charterTest
      .then(consent(Set("a1"), handed))
      .then(consent(Set("b1"), handed))
      .then(record(handed, Set("a1", "b1", "d1", "d")))
      .fail()

  /// Two seats of one operator are no committee.
  run oneSeatEachTest =
    val twice = Change({ shard: 0, epoch: 1, members: Set("a1", "a2", "b1", "c1"), anew: Set() })
    init
      .then(consent(Set("a1"), twice))
      .then(consent(Set("b1"), twice))
      .then(consent(Set("c1"), twice))
      .then(record(twice, Set("a1", "b1", "c1", "d1")))
      .fail()

  /// A mix needs the space's operator.
  run mixNeedsOwnerTest =
    val mix = Mix({ shard: 1, space: "logs" })
    charterTest
      .then(consent(Set("a1", "b1", "c1"), mix))
      .then(record(mix, Set("a1", "b1", "c1")))
      .fail()

  /// With its operator, it is recorded.
  run mixTest =
    val mix = Mix({ shard: 1, space: "logs" })
    charterTest
      .then(consent(Set("a1"), mix))
      .then(consent(Set("b1"), mix))
      .then(consent(Set("c1"), mix))
      .then(consent(Set("b"), mix))
      .then(record(mix, Set("a1", "b1", "c1", "b")))
      .then(all { assert(now.mixed.get(1) == Set("logs")), assert(safety), follow(1, 2) })

  /// A quorum of a shard's committee alone lets a space's operator
  /// import into it, and a later feed takes the place of the one before;
  /// a split hands the feeds on with the keys, and a withdrawal takes
  /// one shard's away alone.
  run feedTest =
    val committee = Set("a1", "b1", "c1")
    val first = Feed({ shard: 1, space: "logs", operator: "b", start: 1 })
    val later = Feed({ shard: 1, space: "logs", operator: "b", start: 2 })
    val unfeed = Unfeed({ shard: 1, space: "logs", operator: "b" })
    val split = Split({ shard: 1, gen: 0, at: 1 })
    charterTest
      .then(consent(committee, first))
      .then(record(first, committee))
      .then(all {
        assert(now.feeds.get(1) == Set({ space: "logs", operator: "b", start: 1 })),
        consent(committee, later),
      })
      .then(record(later, committee))
      .then(all {
        assert(now.feeds.get(1) == Set({ space: "logs", operator: "b", start: 2 })),
        consent(committee, split),
      })
      .then(record(split, committee))
      .then(all { assert(now.feeds.get(2) == now.feeds.get(1)), assert(safety), follow(1, 4) })
      .then(all { assert(believed.get(2).feeds.get(2) == now.feeds.get(1)), assert(safety), consent(committee, unfeed) })
      .then(record(unfeed, committee))
      .then(all {
        assert(now.feeds.get(1) == Set()),
        assert(now.feeds.get(2) == Set({ space: "logs", operator: "b", start: 2 })),
        assert(safety),
        consent(committee, later),
      })

  /// No feed lets an operator import another's space.
  run foreignFeedTest =
    val foreign = Feed({ shard: 1, space: "logs", operator: "a", start: 1 })
    charterTest
      .then(consent(Set("a1", "b1", "c1", "a"), foreign))
      .then(record(foreign, Set("a1", "b1", "c1", "a")))
      .fail()

  /// A withdrawal needs a quorum of the shard's committee: two members
  /// do not make one.
  run anUnfeedNeedsItsCommitteeTest =
    val stranger = Unfeed({ shard: 1, space: "logs", operator: "a" })
    charterTest
      .then(consent(Set("a1", "b1", "c1"), stranger))
      .then(record(stranger, Set("a1", "b1")))
      .fail()

  /// Three do, and no operator, even of a feed of an operator who does
  /// not run the space.
  run anUnfeedOfAStrangerTest =
    val stranger = Unfeed({ shard: 1, space: "logs", operator: "a" })
    charterTest
      .then(consent(Set("a1", "b1", "c1"), stranger))
      .then(record(stranger, Set("a1", "b1", "c1")))
      .then(all { assert(now.feeds.get(1) == Set()), assert(safety), consent(Set("a1"), stranger) })

  /// s0 keeps only the registry, and takes no imports.
  run metaFeedTest =
    val meta = Feed({ shard: 0, space: "logs", operator: "b", start: 1 })
    init
      .then(consent(Set("a1", "b1", "c1"), meta))
      .then(record(meta, Set("a1", "b1", "c1")))
      .fail()

  /// Short of a quorum of the shard's committee, no feed is recorded,
  /// even with the space's operator.
  run shortFeedTest =
    val feed = Feed({ shard: 1, space: "logs", operator: "b", start: 1 })
    charterTest
      .then(consent(Set("a1", "b"), feed))
      .then(record(feed, Set("a1", "b", "d1", "d")))
      .fail()

  /// An operator says where its region meta listens on its own word, and
  /// then says it anew.
  run locateTest =
    val first = Locate({ operator: "b", serial: 1 })
    val second = Locate({ operator: "b", serial: 2 })
    init
      .then(consent(Set("b"), first))
      .then(record(first, Set("b")))
      .then(consent(Set("b"), second))
      .then(record(second, Set("b")))
      .then(all { assert(now.regions.get("b") == 2), assert(safety), consent(Set("b"), second) })

  /// No word of the operator's is played again.
  run replayedLocateTest =
    val first = Locate({ operator: "b", serial: 1 })
    init
      .then(consent(Set("b"), first))
      .then(record(first, Set("b")))
      .then(record(first, Set("b")))
      .fail()

  /// Nor does anyone else say it for the operator.
  run locateNeedsOwnerTest =
    val first = Locate({ operator: "b", serial: 1 })
    init
      .then(consent(Set("a1", "b1", "c1"), first))
      .then(record(first, Set("a1", "b1", "c1", "d1", "d")))
      .fail()

  /// An operator says where its node listens on its own word, and then
  /// says it anew.
  run listenTest =
    val first = Listen({ node: "a2", serial: 1 })
    val second = Listen({ node: "a2", serial: 2 })
    init
      .then(consent(Set("a"), first))
      .then(record(first, Set("a")))
      .then(consent(Set("a"), second))
      .then(record(second, Set("a")))
      .then(all { assert(now.listens.get("a2") == 2), assert(safety), consent(Set("a"), second) })

  /// No word on where a node listens is played again.
  run replayedListenTest =
    val first = Listen({ node: "a2", serial: 1 })
    init
      .then(consent(Set("a"), first))
      .then(record(first, Set("a")))
      .then(record(first, Set("a")))
      .fail()

  /// Nor does anyone but the node's operator say it, not even another
  /// operator or s0's committee.
  run listenNeedsOwnerTest =
    val first = Listen({ node: "a2", serial: 1 })
    init
      .then(consent(Set("a1", "b1", "c1", "b", "c"), first))
      .then(record(first, Set("a1", "b1", "c1", "d1", "b", "c", "d")))
      .fail()

  /// A quorum of a shard's committee splits its span, and the registry
  /// hands the keys from the split on to a new shard, which the same
  /// committee decides from epoch 0.
  run splitTest =
    val split = Split({ shard: 1, gen: 0, at: 1 })
    charterTest
      .then(consent(Set("a1", "b1", "c1"), split))
      .then(record(split, Set("a1", "b1", "c1")))
      .then(all {
        assert(now.committees.get(2) == ledger),
        assert(now.epochs.get(2) == 0),
        assert(now.spaces.get(2) == "ledger"),
        assert(now.starts.get(2) == 1),
        assert(now.gens.get(1) == 1 and now.gens.get(2) == 1),
        assert(safety),
        follow(1, 2),
      })

  /// A shard that skips the versions of two splits makes both as it
  /// follows, earliest first, and each new shard's replica starts from
  /// the keys its split handed on, following the same version.
  run followSplitsTest =
    val locate = Locate({ operator: "b", serial: 1 })
    partedTest
      .then(all {
        assert(held.get(1) == { start: 0, end: 1, gen: 2 }),
        assert(held.get(2) == { start: 2, end: End, gen: 1 }),
        assert(held.get(3) == { start: 1, end: 2, gen: 2 }),
        assert(followed.get(2) == 3 and followed.get(3) == 3),
        assert(believed.get(3) == history.get(3)),
        assert(safety),
        consent(Set("b"), locate),
      })
      .then(record(locate, Set("b")))
      .then(follow(3, 4))
      .then(all { assert(safety), follow(2, 4) })
      .then(all { assert(safety), consent(Set("b"), locate) })

  /// Two splits recorded, and shard 1 following both at once.
  run partedTest =
    val first = Split({ shard: 1, gen: 0, at: 2 })
    val second = Split({ shard: 1, gen: 1, at: 1 })
    val committee = Set("a1", "b1", "c1")
    charterTest
      .then(consent(committee, first))
      .then(record(first, committee))
      .then(consent(committee, second))
      .then(record(second, committee))
      .then(follow(1, 3))

  /// A new shard mixed after its split, before the shard it split from
  /// follows the split, takes the word of what the registry lists for it
  /// at the version that hands it on, not of what it lists for the shard
  /// it split from (`Listing::splitting`).
  run bornMixTest =
    val split = Split({ shard: 1, gen: 0, at: 1 })
    val mix = Mix({ shard: 2, space: "logs" })
    val committee = Set("a1", "b1", "c1")
    charterTest
      .then(consent(committee, split))
      .then(record(split, committee))
      .then(consent(committee.union(Set("b")), mix))
      .then(record(mix, committee.union(Set("b"))))
      .then(follow(1, 3))
      .then(all {
        assert(believed.get(1).mixed.get(1) == Set()),
        assert(believed.get(2).mixed.get(2) == Set("logs")),
        assert(safety),
        consent(Set("b"), mix),
      })

  /// A new shard's replica follows no version its split came with.
  run bornStaleTest = partedTest.then(follow(3, 3)).fail()

  /// Nor does a shard follow before it has a replica.
  run unbornTest = charterTest.then(follow(2, 1)).fail()

  /// The shard's committee anchors its checkpoints, each past the last:
  /// the one at height 2, and then no more at 1 or 2.
  run anchorTest =
    val committee = Set("a1", "b1", "c1")
    val first = Anchor({ shard: 1, height: 1 })
    val second = Anchor({ shard: 1, height: 2 })
    charterTest
      .then(consent(committee, first))
      .then(consent(committee, second))
      .then(record(first, committee))
      .expect(anchorOf(now, 1) == 1 and anchorOf(now, 0) == 0 and safety)
      .then(record(second, committee))
      .expect(anchorOf(now, 1) == 2 and safety)

  /// An anchor does not go back to a checkpoint before the last, nor is
  /// the last anchored again.
  run staleAnchorTest =
    val first = Anchor({ shard: 1, height: 1 })
    anchorTest.then(record(first, Set("a1", "b1", "c1"))).fail()

  run sameAnchorTest =
    val second = Anchor({ shard: 1, height: 2 })
    anchorTest.then(record(second, Set("a1", "b1", "c1"))).fail()

  /// The faulty operator's node alone anchors nothing, nor is a shard
  /// never chartered anchored.
  run forgedAnchorTest =
    val forged = Anchor({ shard: 1, height: 1 })
    charterTest.then(record(forged, Set("d1", "d"))).fail()

  run unknownAnchorTest =
    val stray = Anchor({ shard: 2, height: 1 })
    charterTest.then(record(stray, Set("a1", "b1", "c1"))).fail()

  /// The faulty operator's node alone does not split it.
  run forgedSplitTest =
    val split = Split({ shard: 1, gen: 0, at: 1 })
    charterTest
      .then(record(split, Set("d1", "d")))
      .fail()

  /// A consent given before a split does not split the span again.
  run staleSplitTest =
    val first = Split({ shard: 1, gen: 0, at: 2 })
    val stale = Split({ shard: 1, gen: 0, at: 1 })
    charterTest
      .then(consent(Set("a1", "b1", "c1"), first))
      .then(consent(Set("a1", "b1", "c1"), stale))
      .then(record(first, Set("a1", "b1", "c1")))
      .then(record(stale, Set("a1", "b1", "c1")))
      .fail()

  /// Nor does a split fall past the span's end ...
  run pastSplitTest =
    val past = Split({ shard: 1, gen: 0, at: 3 })
    charterTest
      .then(consent(Set("a1", "b1", "c1"), past))
      .then(record(past, Set("a1", "b1", "c1")))
      .fail()

  /// ... or at its start, which would leave the shard nothing.
  run emptySplitTest =
    val empty = Split({ shard: 1, gen: 0, at: 0 })
    charterTest
      .then(consent(Set("a1", "b1", "c1"), empty))
      .then(record(empty, Set("a1", "b1", "c1")))
      .fail()

  /// A committee that seats a node takes its pledge up: another seats it
  /// once it pledged another key.
  run pledgeTest =
    val seated = Change({ shard: 1, epoch: 1, members: Set("a2", "b1", "c1"), anew: Set() })
    val left = Change({ shard: 1, epoch: 2, members: ledger, anew: Set() })
    val back = Change({ shard: 0, epoch: 1, members: Set("a2", "b1", "c1", "d1"), anew: Set() })
    val another = Pledge({ node: "a2", key: 2 })
    charterTest
      .then(consent(ledger, seated))
      .then(record(seated, ledger))
      .then(all { assert(now.pledge.get("a2") == 0), assert(safety), consent(Set("a2"), another) })
      .then(record(another, Set("a2")))
      .then(all { assert(now.pledge.get("a2") == 2), consent(Set("a1", "b1", "c1"), back) })
      .then(record(back, Set("a1", "b1", "c1")))
      .then(all { assert(now.pledge.get("a2") == 0), assert(safety), consent(ledger, left) })

  /// Until it does, none seats it.
  run spentPledgeTest =
    val seated = Change({ shard: 1, epoch: 1, members: Set("a2", "b1", "c1"), anew: Set() })
    val back = Change({ shard: 0, epoch: 1, members: Set("a2", "b1", "c1", "d1"), anew: Set() })
    charterTest
      .then(consent(ledger, seated))
      .then(record(seated, ledger))
      .then(consent(Set("a1", "b1", "c1"), back))
      .then(record(back, Set("a1", "b1", "c1")))
      .fail()

  /// A member that lost its key goes on under the one it pledged, which
  /// seats it once.
  run anewTest =
    val anew = Change({ shard: 1, epoch: 1, members: ledger, anew: Set("b1") })
    val again = Change({ shard: 1, epoch: 2, members: ledger, anew: Set("b1") })
    charterTest
      .then(consent(ledger, anew))
      .then(record(anew, ledger))
      .then(all { assert(now.pledge.get("b1") == 0), assert(now.pledge.get("a1") == 1), assert(safety), consent(ledger, again) })
      .then(record(again, ledger))
      .fail()

  /// A node pledges a key once, ...
  run replayedPledgeTest =
    val again = Pledge({ node: "a2", key: 1 })
    init
      .then(consent(Set("a2"), again))
      .then(record(again, Set("a2")))
      .fail()

  /// ... and on its own word alone.
  run forgedPledgeTest =
    val forged = Pledge({ node: "a2", key: 2 })
    init
      .then(record(forged, Set("d1", "d")))
      .fail()

  /// A member that did not say it votes with the key a charter names it
  /// under keeps the shard from being chartered.
  run unsaidCharterTest =
    val four = Charter({ shard: 1, members: Set("a1", "b1", "c1", "d1"), name: "ledger" })
    init
      .then(consent(Set("a1", "b1"), four))
      .then(consent(Set("c1"), charter))
      .then(record(four, Set("a1", "b1", "d1")))
      .fail()

  /// No epoch is skipped.
  run skippedEpochTest =
    val skipped = Change({ shard: 1, epoch: 2, members: ledger, anew: Set() })
    charterTest
      .then(consent(Set("a1", "b1", "c1"), skipped))
      .then(record(skipped, Set("a1", "b1", "c1")))
      .fail()

  /// A quorum of s0's committee sets what members must meet. A committee
  /// seated before goes on under other keys, ...
  run requireTest =
    val strict = Require({ serial: 1, least: 8, share: Any })
    val handed = Change({ shard: 1, epoch: 1, members: ledger, anew: Set() })
    charterTest
      .then(consent(Set("a1", "b1", "c1"), strict))
      .then(record(strict, Set("a1", "b1", "c1")))
      .then(consent(Set("a1", "b1", "c1"), handed))
      .then(record(handed, Set("a1", "b1", "c1")))
      .then(all { assert(now.epochs.get(1) == 1), assert(safety), consent(Set("a1"), handed) })

  /// ... and one seated after falls short of it.
  run requiredChangeTest =
    val strict = Require({ serial: 1, least: 8, share: Any })
    val handed = Change({ shard: 1, epoch: 1, members: Set("a2", "b1", "c1"), anew: Set() })
    charterTest
      .then(consent(Set("a1", "b1", "c1"), strict))
      .then(record(strict, Set("a1", "b1", "c1")))
      .then(all { assert(now.requirements == { serial: 1, least: 8, share: Any }), assert(safety), consent(Set("a1", "b1", "c1"), handed) })
      .then(record(handed, Set("a1", "b1", "c1")))
      .fail()

  /// Nor is a shard chartered with a committee short of it.
  run requiredCharterTest =
    val strict = Require({ serial: 1, least: 8, share: Any })
    init
      .then(consent(Set("a1", "b1", "c1"), strict))
      .then(record(strict, Set("a1", "b1", "c1")))
      .then(consent(Set("a1", "b1", "c1"), charter))
      .then(record(charter, Set("a1", "b1", "c1")))
      .fail()

  /// Short of a quorum of s0's committee, nothing is set.
  run shortRequireTest =
    val strict = Require({ serial: 1, least: 8, share: Any })
    init
      .then(consent(Set("a1"), strict))
      .then(record(strict, Set("a1", "d1", "d")))
      .fail()

  /// No set is played again.
  run replayedRequireTest =
    val loose = Require({ serial: 1, least: 0, share: Faults })
    init
      .then(consent(Set("a1", "b1", "c1"), loose))
      .then(record(loose, Set("a1", "b1", "c1")))
      .then(record(loose, Set("a1", "b1", "c1")))
      .fail()

  /// Two members in one data center are more than a committee of 4
  /// tolerates faults of; s0's first committee, seated before, keeps its
  /// seats until it changes.
  run sharedDatacenterTest =
    val apart = Require({ serial: 1, least: 0, share: Faults })
    val spread = Change({ shard: 0, epoch: 1, members: Set("a2", "b1", "c1", "d1"), anew: Set() })
    val together = Change({ shard: 0, epoch: 2, members: First, anew: Set() })
    init
      .then(consent(Set("a1", "b1", "c1"), apart))
      .then(record(apart, Set("a1", "b1", "c1")))
      .then(consent(Set("a1", "b1", "c1"), spread))
      .then(record(spread, Set("a1", "b1", "c1")))
      .then(all { assert(safety), consent(Set("a2", "b1", "c1"), together) })
      .then(record(together, Set("a2", "b1", "c1", "d1", "d")))
      .fail()

  /// s0's committee hands s0 on. A follower takes nothing more until it
  /// believes the next one, which may certify the version it found.
  val handing = Change({ shard: 0, epoch: 1, members: Set("a2", "b1", "c1", "d1"), anew: Set() })
  run handedTest =
    charterTest
      .then(consent(Set("a1", "b1", "c1"), handing))
      .then(record(handing, Set("a1", "b1", "c1")))
      .then(succeed(1))
      .then(all { assert(trusted.get(1) == 1), assert(safety), follow(1, 2) })
      .then(all {
        assert(believed.get(1).committees.get(0) == Set("a2", "b1", "c1", "d1")),
        assert(safety),
        consent(Set("a1"), charter),
      })

  /// The committee before certifies no version of the next one's.
  run unhandedTest =
    charterTest
      .then(consent(Set("a1", "b1", "c1"), handing))
      .then(record(handing, Set("a1", "b1", "c1")))
      .then(follow(1, 2))
      .fail()

  /// The next one certifies the version it found, which says that the one
  /// before decides: the follower goes on believing the next one.
  run foundTest =
    val mix = Mix({ shard: 1, space: "logs" })
    charterTest
      .then(consent(ledger.union(Set("b")), mix))
      .then(record(mix, ledger.union(Set("b"))))
      .then(consent(Set("a1", "b1", "c1"), handing))
      .then(record(handing, Set("a1", "b1", "c1")))
      .then(succeed(1))
      .then(follow(1, 2))
      .then(all { assert(trusted.get(1) == 1), assert(safety), follow(1, 3) })
      .then(all { assert(followed.get(1) == 3), assert(safety), consent(Set("a1"), charter) })

  /// None believes a committee s0 was not handed to.
  run succeedAheadTest =
    charterTest.then(succeed(1)).fail()

  /// No shard follows a version s0 did not reach.
  run followAheadTest =
    init.then(follow(1, 1)).fail()
}
