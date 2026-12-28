// -*- mode: Bluespec; -*-

/// The committee's word for a BFT shard's state
/// (`crates/replication/bft/src/vertex/attest.rs`, and `Witnesses` in
/// `crates/replication/bft/src/dag/core/witnesses.rs`): the header of
/// each block a member makes says which ledger it has applied, and
/// `f + 1` headers that say the same are a `Certificate`. An attestation
/// here is what one header says: its author, the height and the attested
/// root of the state there, and the time the block was made at.
///
/// The model is at the level of the protocol, not of the bytes:
///
/// - The decided heights are the consensus's (`specs/dag`): every correct
///   replica applies the same ones, so the state at height `h` has one
///   attested root, here `h` itself. A correct replica's ledger moves up
///   one height at a time, each at its own pace.
/// - Signatures are unforgeable, so an attestation names its signer, and
///   only the faulty members sign what the protocol does not say: any
///   root, at any height, dated any time.
/// - The network is a pool of every attestation ever signed. Any replica
///   may take in any of them, at any time, in any order, or never.
/// - Each correct replica's clock runs on its own, never back. Its
///   blocks say the ledger it applied last, and the one it pinned, which
///   the heights' times pick (`Attesting::Now`, the first height of each
///   `Attesting::WINDOW`), at the time it made them. Which heights its
///   blocks say on reaching them is left open: a ledger may move up a
///   height with no block to say so, and a block made later (`expire`)
///   says the height it is at, at any time.
/// - A replica keeps, for each height from its own on, an attestation
///   of each member (`Witnesses::note`); how many it keeps is a matter
///   of memory, not safety, and is left out.
module attest {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The committee.
  const Replicas: Set[str]
  /// The members that sign anything their keys can.
  const Faulty: Set[str]
  /// The highest height a ledger reaches.
  const MaxHeight: int

  pure val Correct: Set[str] = Replicas.exclude(Faulty)
  /// `f`: the most with `3f + 1 <= n`, as `committee::faults`.
  pure val F: int = (Replicas.size() - 1) / 3
  /// `f + 1`, what a certificate needs (`Certificate::verify`).
  pure val Need: int = F + 1
  pure val Heights: Set[int] = 0.to(MaxHeight)
  /// The roots a faulty member signs: the true ones and one more.
  pure val Roots: Set[int] = 0.to(MaxHeight + 1)
  /// The latest a correct replica's clock reads.
  pure val MaxTime: int = 3
  pure val Times: Set[int] = 0.to(MaxTime + 1)

  /// The attested root of the shard's state at height `h`.
  pure def truth(h: int): int = h

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Attestation = { signer: str, height: int, root: int, time: int }

  type Certificate = {
    height: int,
    root: int,
    // Each signer with the time of its attestation in the certificate.
    signed: str -> int,
    // The oldest of those times (`Certificate::time`).
    time: int,
  }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// The height of each correct replica's ledger.
  var height: str -> int
  /// Each correct replica's clock.
  var clock: str -> int
  /// Every attestation ever signed.
  var pool: Set[Attestation]
  /// The attestations each correct replica keeps.
  var kept: str -> Set[Attestation]
  /// Ghost: every certificate each correct replica took in.
  var certified: str -> Set[Certificate]

  // ------------------------------------------------------------------
  // The rules
  // ------------------------------------------------------------------

  /// What `r` keeps after taking in `a` at its own height `own`: the
  /// newest of each member for each height from `own` on.
  pure def keep(held: Set[Attestation], a: Attestation, own: int): Set[Attestation] =
    val current = held.filter(k => k.height >= own)
    val same = current.filter(k => k.signer == a.signer and k.height == a.height)
    if (a.height < own) current
    else if (same.exists(k => k.time >= a.time)) current
    else current.exclude(same).union(Set(a))

  /// Whether `a` is newer than every attestation of its member and height
  /// in `held`: only then does it complete or freshen a certificate.
  pure def newer(held: Set[Attestation], a: Attestation): bool =
    held.forall(k => k.signer == a.signer and k.height == a.height implies k.time < a.time)

  /// The certificate of `r`'s own state that `held` makes, if `Need`
  /// members attest its root at its height.
  pure def certificate(held: Set[Attestation], own: int): Set[Certificate] =
    val alike = held.filter(k => k.height == own and k.root == truth(own))
    val signers = alike.map(k => k.signer)
    if (signers.size() >= Need)
      Set({
        height: own,
        root: truth(own),
        signed: signers.mapBy(s => alike.filter(k => k.signer == s).fold(0, (t, k) => k.time)),
        time: alike.fold(MaxTime + 1, (t, k) => if (k.time < t) k.time else t),
      })
    else Set()

  /// `r` counts `a`: it keeps it, and takes in the certificate of its own
  /// state it completes or freshens.
  action count(r: str, a: Attestation): bool = {
    val own = height.get(r)
    val held = kept.get(r)
    val fresh = a.height == own and newer(held, a)
    val now = keep(held, a, own)
    all {
      kept' = kept.set(r, now),
      certified' = if (fresh) certified.setBy(r, cs => cs.union(certificate(now, own)))
        else certified,
    }
  }

  /// `r` signs its state at its height by its clock, sends it to the
  /// others and counts it itself.
  action attestAt(r: str, h: int): bool = {
    val a = { signer: r, height: h, root: truth(h), time: clock.get(r) }
    val held = kept.get(r)
    val fresh = newer(held, a)
    val now = keep(held, a, h)
    all {
      pool' = pool.union(Set(a)),
      kept' = kept.set(r, now),
      certified' = if (fresh) certified.setBy(r, cs => cs.union(certificate(now, h)))
        else certified,
    }
  }

  // ------------------------------------------------------------------
  // Steps
  // ------------------------------------------------------------------

  /// A correct replica's ledger applies the next height, and it attests.
  action advance(r: str): bool = all {
    Correct.contains(r),
    height.get(r) < MaxHeight,
    val h = height.get(r) + 1
    all {
      height' = height.set(r, h),
      clock' = clock,
      attestAt(r, h),
    },
  }

  /// A correct replica's ledger applies the next height with no block
  /// of its own to say so yet: the next block it makes says it.
  action advanceQuietly(r: str): bool = all {
    Correct.contains(r),
    height.get(r) < MaxHeight,
    height' = height.setBy(r, h => h + 1),
    clock' = clock,
    pool' = pool,
    kept' = kept,
    certified' = certified,
  }

  /// A correct replica makes another block: it says the height it is at
  /// again, by its clock.
  action expire(r: str): bool = all {
    Correct.contains(r),
    height' = height,
    clock' = clock,
    attestAt(r, height.get(r)),
  }

  /// A correct replica's clock moves on.
  action tick(r: str): bool = all {
    Correct.contains(r),
    clock.get(r) < MaxTime,
    height' = height,
    clock' = clock.setBy(r, t => t + 1),
    pool' = pool,
    kept' = kept,
    certified' = certified,
  }

  /// A correct replica takes in an attestation someone signed.
  action receive(r: str, a: Attestation): bool = all {
    Correct.contains(r),
    pool.contains(a),
    height' = height,
    clock' = clock,
    pool' = pool,
    count(r, a),
  }

  /// A faulty member signs what it likes.
  action faultySign(f: str, h: int, root: int, t: int): bool = all {
    Faulty.contains(f),
    height' = height,
    clock' = clock,
    pool' = pool.union(Set({ signer: f, height: h, root: root, time: t })),
    kept' = kept,
    certified' = certified,
  }

  action init: bool = all {
    height' = Correct.mapBy(_ => 0),
    clock' = Correct.mapBy(_ => 0),
    pool' = Set(),
    kept' = Correct.mapBy(_ => Set()),
    certified' = Correct.mapBy(_ => Set()),
  }

  action step: bool = any {
    nondet r = oneOf(Correct)
    any { advance(r), advanceQuietly(r), expire(r), tick(r) },
    nondet r = oneOf(Correct)
    nondet a = oneOf(pool)
    receive(r, a),
    nondet f = oneOf(Faulty)
    nondet h = oneOf(Heights)
    nondet root = oneOf(Roots)
    nondet t = oneOf(Times)
    faultySign(f, h, root, t),
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// Every certificate a correct replica takes in names the shard's
  /// state at its height.
  val trueRoots: bool = Correct.forall(r =>
    certified.get(r).forall(c => c.root == truth(c.height)))

  /// Every certificate holds an attestation of a correct member at least
  /// as fresh as the certificate says: at that time by its clock, a
  /// correct member's state was at that height.
  val freshAsItSays: bool = Correct.forall(r =>
    certified.get(r).forall(c =>
      c.signed.keys().exists(s =>
        Correct.contains(s) and pool.contains({
          signer: s, height: c.height, root: c.root, time: c.signed.get(s),
        }) and c.signed.get(s) >= c.time)))

  /// Every certificate has `f + 1` signers.
  val enoughSigners: bool = Correct.forall(r =>
    certified.get(r).forall(c => c.signed.keys().size() >= Need))

  /// What a client believes (`Certified::open` in
  /// `crates/replication/bft/src/replica/certified.rs`, as `crates/access/client/src/proved.rs`
  /// uses it): any certificate that `Need` members signed alike, which
  /// any member, a faulty one too, may gather from the pool and hand a
  /// client. Each signer may sign at many times; a certificate carries
  /// one of each.
  def vouched(h: int, root: int): Set[str] =
    pool.filter(a => a.height == h and a.root == root).map(a => a.signer)

  //= docs/bft.md#read-and-write
  //# hands it to `f + 1` members, so that no single one can change it or make
  //# up the answer
  //= docs/bft.md#the-registry
  //# It checks each record it reads by one member's proof, or by `f + 1`
  //# members that agree.
  //= docs/architecture.md#consensus
  //# a client can check an answer against `f + 1` signatures
  /// Every certificate a client can check names the shard's state at its
  /// height, and one of its signers is correct: the time it says is no
  /// later than when a correct member's state was at that height.
  val clientsBelieveOnlyTheTruth: bool = Heights.forall(h => Roots.forall(root =>
    vouched(h, root).size() >= Need implies
      (root == truth(h) and vouched(h, root).exists(s => Correct.contains(s)))))

  val safety: bool = trueRoots and freshAsItSays and enoughSigners and clientsBelieveOnlyTheTruth
}

/// Four members, one of them faulty.
module n4f1 {
  import attest(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n4"),
    MaxHeight = 2,
  ).*

  /// The faulty n4's attestation of a false root, with n1's own, makes no
  /// certificate of the false root.
  run oneLiarCertifiesNothingTest =
    init
      .then(advance("n1"))
      .then(faultySign("n4", 1, 2, 0))
      .then(receive("n1", { signer: "n4", height: 1, root: 2, time: 0 }))
      .then(all { assert(certified.get("n1") == Set()), advance("n2") })
      .then(all { assert(safety), receive("n1", { signer: "n2", height: 1, root: 1, time: 0 }) })
      .then(all {
        assert(certified.get("n1").exists(c => c.height == 1 and c.root == 1)),
        assert(safety),
        tick("n1"),
      })

  /// A timeout attests again: the certificate freshens.
  run aTimeoutFreshensTheCertificateTest =
    init
      .then(advance("n1"))
      .then(advance("n2"))
      .then(receive("n1", { signer: "n2", height: 1, root: 1, time: 0 }))
      .then(tick("n1"))
      .then(tick("n2"))
      .then(expire("n2"))
      .then(receive("n1", { signer: "n2", height: 1, root: 1, time: 1 }))
      .then(all {
        // n1's own is still from time 0: the certificate is as old.
        assert(certified.get("n1").forall(c => c.time == 0)),
        expire("n1"),
      })
      .then(all {
        assert(certified.get("n1").exists(c => c.time == 1)),
        assert(safety),
        tick("n3"),
      })

  /// A height reached quietly is certified once the views time out.
  run aQuietHeightIsAttestedOnATimeoutTest =
    init
      .then(advanceQuietly("n1"))
      .then(advanceQuietly("n2"))
      .then(all { assert(pool == Set()), expire("n2") })
      .then(receive("n1", { signer: "n2", height: 1, root: 1, time: 0 }))
      .then(all { assert(certified.get("n1") == Set()), expire("n1") })
      .then(all {
        assert(certified.get("n1").exists(c => c.height == 1 and c.root == 1)),
        assert(safety),
        tick("n1"),
      })

  /// The faulty n4 attests the true root: it counts like anyone's.
  run aFaultyMemberCanCountTest =
    init
      .then(advance("n1"))
      .then(faultySign("n4", 1, 1, 3))
      .then(receive("n1", { signer: "n4", height: 1, root: 1, time: 3 }))
      .then(all {
        assert(certified.get("n1").exists(c => c.time == 0 and c.signed.get("n4") == 3)),
        assert(safety),
        tick("n1"),
      })
}
