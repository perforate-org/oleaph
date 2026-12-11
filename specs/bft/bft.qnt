// -*- mode: Bluespec; -*-

/// The BFT consensus of `oleaph-bft` (`crates/replication/bft/src/core.rs`): `HotStuff`
/// with a two-chain commit, as `HotStuff-2` and Jolteon run it, a leader for
/// each view, and timeouts that a quorum certifies.
///
/// The model is at the level of the protocol, not of the bytes:
///
/// - Signatures are unforgeable, so a message names its signer, and only
///   the faulty replicas sign what the protocol does not say. A member
///   signs its votes and proposals with a one-time leaf of a
///   Leighton-Micali key once a decided block introduces the key
///   (`vote::Ballot`, `core::leaves`): the leaf is fixed by the view and
///   whether it proposes or votes, and a leaf that signs twice lets anyone
///   sign more under it. So the assumption rests on `voteOnce` and
///   `proposesOnce` below, crashes included, and on a key serving one
///   epoch only (`Core::begin` drops the keys), since views start over.
/// - The network is a pool of every message ever sent. Any replica may read
///   any of them, at any time, in any order, or never: delays, reordering,
///   duplication and loss.
/// - Every block body is available to everyone (`Fetch` always succeeds
///   eventually); what a replica does with a block it lacks is a liveness
///   question, and the model is about safety.
/// - A certificate is any quorum of matching votes (or timeouts) in the
///   pool. A replica may learn of any certificate at any time: a faulty
///   replica can always forward one, in a `Timeout`'s high certificate or a
///   `Skip`, so this adds no behaviour the code does not have.
/// - Faults are counted by operator: one replica per operator, so the
///   faulty set is a set of replicas.
/// - The model runs one epoch. A block in `Changes` holds a committee
///   change the committee admits (`Core::change_in`): deciding it ends the
///   epoch, and the replica decides nothing after it and votes and
///   proposes no more. A change that members endorse through the blocks
///   (`Order::Endorse`, gathered in `core::annals`) is no other: once a
///   quorum's endorsements are decided, each replica holds the change with
///   their signatures as a command, and a block that holds it is in
///   `Changes` like any other. Which blocks hold one is up to the leaders,
///   so the model leaves the gathering out. What follows, the next committee in its own domain,
///   starts afresh, so it is this epoch again with other members. A
///   split that members endorse the same way (`Order::Divide`, gathered
///   in `core::annals` too) changes nothing the committee decides: a
///   member hands the quorum's signatures to the registry, which the
///   registry spec models (`Split`), so it is a command like any other.
///   The new shard's replicas start from the keys the split hands on,
///   which every member makes alike at the same block. A member that took
///   the state past the split instead (`Health::Awaiting`) decides and
///   votes in nothing until it holds a checkpoint the new committee
///   certified, as a crashed replica that catches up does: the model's
///   crashed replicas cover it, and the new shard checkpoints at its first
///   block (`ledger::Origin::Parted`) so that it waits little.
/// - Time is counted in steps of the drift (`core::DRIFT`). Each correct
///   replica's clock runs on its own (`Core::tick`), never back, a crash
///   included; a correct leader dates its block by it, and a correct
///   replica votes for no block dated more than `Drift` past it
///   (`Rejection::Early`). A faulty leader dates its block as it likes.
module bft {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The committee.
  const Replicas: Set[str]
  /// The replicas that do anything their keys can sign.
  const Faulty: Set[str]
  /// The last view the model runs.
  const MaxView: int
  /// How many blocks a faulty leader can propose in one of its views.
  const Slots: int
  /// The leader of each view, `1..MaxView`, as the replicas that keep up
  /// draw it. The code draws it from a hash of the view, among the
  /// members that the record of turns its decided blocks keep has not
  /// left out (`core::schedule`): replicas that decided alike draw alike,
  /// but one that lags may draw other leaders for a while. Any fixed
  /// schedules are among those the code can draw.
  const LeaderOf: int -> str
  /// The replicas that lag, and draw by `LaggingLeaderOf` instead.
  const Lagging: Set[str]
  /// The leader of each view as the lagging replicas draw it. They draw
  /// the leader of view 1 as the others do: the record looks only at
  /// turns `LAG` views back.
  const LaggingLeaderOf: int -> str
  /// The blocks that hold a change the committee admits.
  const Changes: Set[int]

  pure val Correct: Set[str] = Replicas.exclude(Faulty)
  /// The leader of view `v`, as `r` draws it.
  pure def leaderOf(r: str, v: int): str =
    if (Lagging.contains(r)) LaggingLeaderOf.get(v) else LeaderOf.get(v)
  /// The leader of view 1, which every replica draws alike.
  pure val First: str = LeaderOf.get(1)
  /// `f`: the most with `3f + 1 <= n`, as `committee::faults`.
  pure val F: int = (Replicas.size() - 1) / 3
  /// `n - f`, as `committee::quorum`.
  pure val Quorum: int = Replicas.size() - F
  /// Every quorum: a set of replicas is one if it holds one of these. A
  /// count over the state is far harder for Apalache's solver than a
  /// choice among these constant sets.
  pure val Quorums: Set[Set[str]] = Replicas.powerset().filter(q => q.size() == Quorum)
  pure val Views: Set[int] = 1.to(MaxView)
  /// How far past its clock a correct replica takes a block's date.
  pure val Drift: int = 1
  /// The latest a correct replica's clock reads.
  pure val MaxTime: int = 3
  /// The dates a faulty leader gives its blocks: past every clock's
  /// drift, too.
  pure val Times: Set[int] = 0.to(MaxTime + Drift + 1)

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type View = int
  type BlockId = int

  /// A block, with what the model derives from its chain: its height and
  /// every block before it.
  type Block = {
    view: View,
    parent: BlockId,
    // The view of the certificate it extends, `Justify::view`. The
    // certificate certifies `parent`.
    justify: View,
    proposer: str,
    // `Block::time`.
    time: int,
    height: int,
    ancestors: Set[BlockId],
  }

  /// `Justify`: a certificate of `block` from `view`. The genesis block's
  /// is from view 0.
  type QC = { view: View, block: BlockId }

  type Vote = { voter: str, view: View, block: BlockId }

  /// `Timeout`: `voter` gives up on `view`, knowing `high`.
  type Timeout = { voter: str, view: View, high: QC }

  /// `TimeoutCertificate`: a quorum gave up on `view`; `high` is the
  /// newest certificate any of them knew, which it carries.
  type TC = { view: View, high: QC }

  type MaybeTC = NoTC | Entered(TC)

  /// `Proposal`: a block and, when the view before timed out, the
  /// certificate of that. The leader signs the block alone, so anyone can
  /// pass the block on with another timeout certificate, or none.
  type Proposal = { block: BlockId, timeout: MaybeTC }

  /// What a correct replica keeps (`Core`).
  type Replica = {
    view: View,
    // The last view it voted or gave up in. Durable.
    voted: View,
    // The newest certificate it knows. Durable.
    lock: QC,
    // The last view it proposed in. Durable.
    proposed: View,
    // The certificate it entered its view with, if the view before timed
    // out.
    entered: MaybeTC,
    // Every block it decided. Durable.
    decided: Set[BlockId],
    // The latest time its clock told it (`Core::now`). Not durable, but a
    // clock does not run back in a crash.
    clock: int,
  }

  pure val Genesis: BlockId = 0
  pure val GenesisQC: QC = { view: 0, block: Genesis }
  pure val GenesisBlock: Block = {
    view: 0, parent: Genesis, justify: 0, proposer: "", time: 0, height: 0, ancestors: Set(),
  }

  /// A block's id: its view and a slot. A correct leader proposes once,
  /// in slot 0; a faulty one may use them all.
  pure def blockId(view: View, slot: int): BlockId = view * Slots + slot

  /// The ids of a correct leader's second, third, .. block of a view, which
  /// it proposes only when it forgot the first: `Proposed * k + view`.
  pure val Proposed: int = 1000

  pure def max(a: int, b: int): int = if (a > b) a else b

  /// Whether `s` decided a block that ends the epoch.
  pure def ended(s: Replica): bool = Changes.exists(c => s.decided.contains(c))

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  var replicas: str -> Replica
  var blocks: BlockId -> Block
  var proposals: Set[Proposal]
  var votes: Set[Vote]
  var timeouts: Set[Timeout]
  /// Whether a correct leader ever proposed twice in one view.
  var equivocated: bool

  // ------------------------------------------------------------------
  // Certificates
  // ------------------------------------------------------------------

  /// Whether a quorum voted for `q.block` in `q.view`.
  def certified(q: QC): bool =
    q == GenesisQC
      or Quorums.exists(quorum => quorum.forall(r => votes.contains({ voter: r, view: q.view, block: q.block })))

  /// Every certificate that the votes so far make.
  def qcs: Set[QC] =
    votes.map(v => { view: v.view, block: v.block }).filter(q => certified(q)).union(Set(GenesisQC))

  /// Whether a quorum's timeouts of `tc.view` make a certificate whose
  /// newest known certificate is `tc.high`: one of them knew `high`, and
  /// with the others that knew no newer one they are a quorum.
  def timeoutCertified(tc: TC): bool = and {
    timeouts.exists(t => t.view == tc.view and t.high == tc.high),
    Quorums.exists(quorum => quorum.forall(r =>
      timeouts.exists(t => t.voter == r and t.view == tc.view and t.high.view <= tc.high.view)
    )),
  }

  /// Every timeout certificate that the timeouts so far make.
  def tcs: Set[TC] =
    timeouts.map(t => { view: t.view, high: t.high }).filter(tc => timeoutCertified(tc))

  /// The model's `Proposal::verify`, by `r`: the leader of the block's
  /// view, as `r` draws it, proposed it, and the block extends a certificate from the view right
  /// before, or the view before timed out and the block extends a
  /// certificate at least as new as any signer of the timeout knew. Every
  /// certificate in the model is genuine, so it need not be checked.
  def valid(r: str, p: Proposal): bool = {
    val b = blocks.get(p.block)
    and {
      leaderOf(r, b.view) == b.proposer,
      justified(b, p.timeout),
    }
  }

  /// Whether `b`'s certificate, with `timeout`, justifies its view.
  pure def justified(b: Block, timeout: MaybeTC): bool = {
    val afterTimeout = match timeout {
      | NoTC => false
      | Entered(tc) => tc.view + 1 == b.view and b.justify >= tc.high.view
    }
    b.view == b.justify + 1 or afterTimeout
  }

  // ------------------------------------------------------------------
  // A correct replica's steps, as pure functions of its state
  // ------------------------------------------------------------------

  /// `Core::enter`.
  pure def enter(s: Replica, view: View, entered: MaybeTC): Replica =
    { ...s, view: view, entered: entered }

  /// `Core::observe` with `find_commit` and `decide`: learns of `q`, which
  /// may be newer than the lock, end the view, or, when it certifies a
  /// block proposed in the view right after its own certificate's, decide
  /// that block's parent and everything before it, up to the first block
  /// that ends the epoch. Once the epoch ended, it decides nothing more.
  def observe(s: Replica, q: QC): Replica = {
    val child = blocks.get(q.block)
    val commits = q.block != Genesis and child.view == q.view and child.view == child.justify + 1
    val chain = blocks.get(child.parent).ancestors.union(Set(child.parent)).exclude(Set(Genesis))
    // Before the end, no change is decided yet, so the first change on the
    // chain is the first with no change before it.
    val upToEnd = chain.filter(b => Changes.forall(c => not(blocks.get(b).ancestors.contains(c))))
    val decided =
      if (commits and not(ended(s))) s.decided.union(upToEnd)
      else s.decided
    val learned = { ...s, lock: if (q.view > s.lock.view) q else s.lock, decided: decided }
    if (q.view + 1 > s.view) enter(learned, q.view + 1, NoTC) else learned
  }

  /// `Core::timed_out`, after it observes `tc.high`: leaves the view that
  /// `tc` ends.
  pure def timedOut(s: Replica, tc: TC): Replica =
    if (tc.view + 1 > s.view) enter(s, tc.view + 1, Entered(tc)) else s

  /// `Core::check_vote`.
  pure def mayVote(s: Replica, b: Block): bool = and {
    not(ended(s)),
    b.view == s.view,
    s.voted < b.view,
    b.justify >= s.lock.view,
    b.time <= s.clock + Drift,
  }

  // ------------------------------------------------------------------
  // Actions of the correct replicas
  // ------------------------------------------------------------------

  /// Whether `r`, in state `s`, leads its view and has not proposed there.
  /// The code proposes on entering such a view when there is something to
  /// decide; the model takes clients to always have more commands, so the
  /// leader of a view always proposes on entering it.
  def leads(r: str, s: Replica): bool = and {
    // An ended epoch proposes nothing (`Core::propose`).
    not(ended(s)),
    LeaderOf.keys().contains(s.view),
    leaderOf(r, s.view) == r,
    s.proposed < s.view,
  }

  /// What a step of a correct replica changes besides its own state.
  type World = {
    blocks: BlockId -> Block,
    proposals: Set[Proposal],
    votes: Set[Vote],
    equivocated: bool,
  }

  def now: World = { blocks: blocks, proposals: proposals, votes: votes, equivocated: equivocated }

  /// `Core::enter` calls `Core::offer`: when `leading`, `r` proposes in the
  /// view of `s` on top of its lock, and checks and votes for its own
  /// block in the same step (`Core::propose`), so that the journal holds
  /// the vote before the proposal leaves.
  pure def lead(r: str, s: Replica, w: World, leading: bool): (Replica, World) = {
    // The blocks of this view so far: none, unless it forgot it proposed,
    // or another drew itself to lead the view too.
    val ofView = w.blocks.keys().filter(b => w.blocks.get(b).view == s.view)
    val before = ofView.filter(b => w.blocks.get(b).proposer == r).size()
    val id = if (ofView.size() == 0) blockId(s.view, 0) else Proposed * ofView.size() + s.view
    val parent = w.blocks.get(s.lock.block)
    val block = {
      view: s.view,
      parent: s.lock.block,
      justify: s.lock.view,
      proposer: r,
      time: s.clock,
      height: parent.height + 1,
      ancestors: parent.ancestors.union(Set(s.lock.block)),
    }
    val proposed = { ...s, proposed: s.view }
    val shown = {
      ...w,
      blocks: w.blocks.put(id, block),
      proposals: w.proposals.union(Set({ block: id, timeout: s.entered })),
    }
    val own = { voter: r, view: s.view, block: id }
    // A second block of the view is an equivocation, which `equivocated`
    // records.
    val signed = { ...shown, equivocated: shown.equivocated or before > 0 }
    if (not(leading)) (s, w)
    // It checks its own proposal as anyone's, and may find that its
    // certificates do not justify it.
    else if (justified(block, s.entered) and mayVote(proposed, block))
      ({ ...proposed, voted: s.view }, { ...signed, votes: signed.votes.union(Set(own)) })
    else (proposed, signed)
  }

  /// `lead` for `r` in `s`, if `s` leads its view.
  def leadIn(r: str, s: Replica, w: World): (Replica, World) = lead(r, s, w, leads(r, s))

  /// Writes the step of correct replica `r`, which ends in state `s`,
  /// having changed `w` and given up with `gaveUp`, after proposing if `s`
  /// leads its view.
  action settle(r: str, s: Replica, w: World, gaveUp: Set[Timeout]): bool = {
    val led = leadIn(r, s, w)
    all {
      replicas' = replicas.set(r, led._1),
      blocks' = led._2.blocks,
      proposals' = led._2.proposals,
      votes' = led._2.votes,
      equivocated' = led._2.equivocated,
      timeouts' = timeouts.union(gaveUp),
    }
  }

  /// `Core::on_proposal`: learns the block's certificate, which may move it
  /// to a view it leads and so propose there, then the timeout certificate
  /// with it and the certificate that carries, which may do the same, then
  /// votes if it may, for the next leader.
  action receiveProposal(r: str, p: Proposal): bool = {
    val b = blocks.get(p.block)
    val learned = leadIn(r, observe(replicas.get(r), { view: b.justify, block: b.parent }), now)
    val skipped = match p.timeout {
      | NoTC => learned
      | Entered(tc) => {
        val high = leadIn(r, observe(learned._1, tc.high), learned._2)
        leadIn(r, timedOut(high._1, tc), high._2)
      }
    }
    val s = skipped._1
    val w = skipped._2
    val cast = { ...w, votes: w.votes.union(Set({ voter: r, view: b.view, block: p.block })) }
    all {
      valid(r, p),
      mayVote(s, b) or s != replicas.get(r),
      if (mayVote(s, b)) settle(r, { ...s, voted: b.view }, cast, Set())
      else settle(r, s, w, Set()),
    }
  }

  /// Learns of a certificate: as the next leader collecting votes, or from
  /// a proposal, a timeout or a forwarded one.
  action observeQC(r: str, q: QC): bool = {
    val s = observe(replicas.get(r), q)
    all {
      s != replicas.get(r),
      settle(r, s, now, Set()),
    }
  }

  /// `Core::expire`: gives up on its view, again each time the timer
  /// expires, with the newest certificate it knows then.
  action timeout(r: str): bool = {
    val s = replicas.get(r)
    val t = { voter: r, view: s.view, high: s.lock }
    all {
      s.view <= MaxView,
      not(timeouts.contains(t)),
      settle(r, { ...s, voted: max(s.voted, s.view) }, now, Set(t)),
    }
  }

  /// `Core::count_timeout`: a quorum of timeouts of its own view, each of
  /// which it learned the high certificate of (`Core::on_timeout`), ends
  /// the view.
  action collectTimeouts(r: str, tc: TC): bool = {
    val s = replicas.get(r)
    all {
      tc.view == s.view,
      // Its own timeout of the view, the last it sent, counts too.
      timeouts.forall(t => (t.voter == r and t.view == tc.view) implies t.high.view <= tc.high.view),
      {
        // It learns the timeouts' newest certificate first, which may move
        // it to a view it leads.
        val learned = leadIn(r, observe(s, tc.high), now)
        settle(r, timedOut(learned._1, tc), learned._2, Set())
      },
    }
  }

  /// `Message::Skip`: a timeout certificate from another replica teaches
  /// it the newest certificate the timeouts knew, which may move it to a
  /// view it leads, and ends its view.
  action receiveSkip(r: str, tc: TC): bool = {
    val learned = leadIn(r, observe(replicas.get(r), tc.high), now)
    val s = timedOut(learned._1, tc)
    all {
      s != replicas.get(r),
      settle(r, s, learned._2, Set()),
    }
  }

  /// `Core::tick`: the clock of `r` moves on, which changes nothing else.
  /// Clocks of correct replicas differ by no more than the drift, as
  /// `core::DRIFT` takes them to.
  action tick(r: str): bool = {
    val s = replicas.get(r)
    all {
      s.clock < MaxTime,
      Correct.forall(o => s.clock + 1 <= replicas.get(o).clock + Drift),
      replicas' = replicas.set(r, { ...s, clock: s.clock + 1 }),
      blocks' = blocks,
      proposals' = proposals,
      votes' = votes,
      timeouts' = timeouts,
      equivocated' = equivocated,
    }
  }

  /// `Core::recover`, then `Event::Start`: a crash forgets everything but
  /// what the journal keeps, and the replica starts again in the view
  /// after its lock's or the last it voted or gave up in, whichever is
  /// later, and does not propose again in a view it proposed in.
  action crash(r: str): bool = {
    val s = replicas.get(r)
    val restarted = {
      ...s,
      view: max(s.lock.view + 1, s.voted),
      entered: NoTC,
    }
    // It may change nothing the model keeps: what it forgets, the code
    // keeps in memory only.
    settle(r, restarted, now, Set())
  }

  /// `Core::follow`, then `Replica::install`: a correct replica that
  /// missed the end of the epoch is shown it by one in the next epoch,
  /// and takes the state there, which the committee certified: the
  /// blocks the replica `from`, which ended the epoch, decided. It votes
  /// and proposes no more.
  action handOff(r: str, from: str): bool = {
    val s = replicas.get(r)
    val theirs = replicas.get(from)
    all {
      ended(theirs),
      not(ended(s)),
      settle(r, { ...s, decided: theirs.decided }, now, Set()),
    }
  }

  // ------------------------------------------------------------------
  // Actions of the faulty replicas: anything their keys can sign
  // ------------------------------------------------------------------

  /// A vote for any block. A vote whose view is not its block's never
  /// meets enough correct votes to matter, so the model leaves it out.
  action faultyVote(f: str, b: BlockId): bool = all {
    b != Genesis,
    votes' = votes.union(Set({ voter: f, view: blocks.get(b).view, block: b })),
    replicas' = replicas,
    blocks' = blocks,
    proposals' = proposals,
    timeouts' = timeouts,
    equivocated' = equivocated,
  }

  /// A timeout of any view, with any genuine certificate.
  action faultyTimeout(f: str, v: View, q: QC): bool = all {
    timeouts' = timeouts.union(Set({ voter: f, view: v, high: q })),
    equivocated' = equivocated,
    replicas' = replicas,
    blocks' = blocks,
    proposals' = proposals,
    votes' = votes,
  }

  /// A faulty leader proposes any number of blocks in its view, each on
  /// any genuine certificate, and dated `time`.
  action faultyPropose(f: str, v: View, slot: int, q: QC, time: int): bool = {
    val id = blockId(v, slot)
    val parent = blocks.get(q.block)
    all {
      // Some correct replica draws it to lead the view: the others refuse
      // its blocks of the view anyway.
      Correct.exists(r => leaderOf(r, v) == f),
      q.view < v,
      not(blocks.keys().contains(id)),
      blocks' = blocks.put(id, {
        view: v,
        parent: q.block,
        justify: q.view,
        proposer: f,
        time: time,
        height: parent.height + 1,
        ancestors: parent.ancestors.union(Set(q.block)),
      }),
      proposals' = proposals.union(Set({ block: id, timeout: NoTC })),
      replicas' = replicas,
      votes' = votes,
      timeouts' = timeouts,
      equivocated' = equivocated,
    }
  }

  /// Any block passed on with any genuine timeout certificate, or with
  /// none: the leader's signature does not cover it, so anyone can strip
  /// the certificate a block came with.
  action relay(b: BlockId, t: MaybeTC): bool = all {
    b != Genesis,
    not(proposals.contains({ block: b, timeout: t })),
    proposals' = proposals.union(Set({ block: b, timeout: t })),
    replicas' = replicas,
    blocks' = blocks,
    votes' = votes,
    timeouts' = timeouts,
    equivocated' = equivocated,
  }

  // ------------------------------------------------------------------
  // The system
  // ------------------------------------------------------------------

  pure val Fresh: Replica = {
    view: 1, voted: 0, lock: GenesisQC, proposed: 0, entered: NoTC, decided: Set(), clock: 0,
  }

  /// Every correct replica starts in view 1 (`Event::Start`), and its
  /// leader proposes there.
  action init: bool = {
    val first = First
    val block = {
      view: 1, parent: Genesis, justify: 0, proposer: first, time: 0, height: 1,
      ancestors: Set(Genesis),
    }
    val proposes = Correct.contains(first)
    all {
      replicas' = Correct.mapBy(r =>
        if (r == first) { ...Fresh, proposed: 1, voted: 1 } else Fresh
      ),
      blocks' =
        if (proposes) Map(Genesis -> GenesisBlock, blockId(1, 0) -> block)
        else Map(Genesis -> GenesisBlock),
      proposals' = if (proposes) Set({ block: blockId(1, 0), timeout: NoTC }) else Set(),
      votes' = if (proposes) Set({ voter: first, view: 1, block: blockId(1, 0) }) else Set(),
      timeouts' = Set(),
      equivocated' = false,
    }
  }

  action correctStep: bool = {
    nondet r = Correct.oneOf()
    any {
      all { proposals != Set(), nondet p = proposals.oneOf() receiveProposal(r, p) },
      nondet q = qcs.oneOf() observeQC(r, q),
      timeout(r),
      all { tcs != Set(), nondet tc = tcs.oneOf() collectTimeouts(r, tc) },
      all { tcs != Set(), nondet tc = tcs.oneOf() receiveSkip(r, tc) },
      tick(r),
      crash(r),
      nondet from = Correct.oneOf() handOff(r, from),
    }
  }

  action faultyStep: bool = all {
    Faulty != Set(),
    nondet f = Faulty.oneOf()
    nondet v = Views.oneOf()
    nondet q = qcs.oneOf()
    nondet b = blocks.keys().oneOf()
    nondet slot = 0.to(Slots - 1).oneOf()
    nondet time = Times.oneOf()
    any {
      faultyVote(f, b),
      faultyTimeout(f, v, q),
      faultyPropose(f, v, slot, q, time),
      nondet t = tcs.map(tc => Entered(tc)).union(Set(NoTC)).oneOf()
      relay(b, t),
    },
  }

  action step: bool = any { correctStep, faultyStep }

  // ------------------------------------------------------------------
  // Safety
  // ------------------------------------------------------------------

  /// Whether one of `a` and `b` is the other or comes before it.
  def onOneChain(a: BlockId, b: BlockId): bool =
    a == b or blocks.get(a).ancestors.contains(b) or blocks.get(b).ancestors.contains(a)

  def decidedByCorrect: Set[BlockId] = Correct.map(r => replicas.get(r).decided).flatten()

  /// Agreement: every block a correct replica decides is on one chain.
  val agreement: bool =
    tuples(decidedByCorrect, decidedByCorrect).forall(((a, b)) => onOneChain(a, b))

  /// No two different blocks are decided at the same height.
  val oneBlockPerHeight: bool =
    tuples(decidedByCorrect, decidedByCorrect).forall(((a, b)) =>
      blocks.get(a).height == blocks.get(b).height implies a == b
    )

  /// A correct replica votes once in a view at most: so it signs with
  /// each leaf of its keys once at most.
  val voteOnce: bool =
    votes.forall(a => votes.forall(b =>
      (Correct.contains(a.voter) and a.voter == b.voter and a.view == b.view) implies a == b
    ))

  /// A correct replica never votes in a view after giving up on it, nor in
  /// a view after it.
  val noVoteAfterTimeout: bool =
    votes.forall(v => Correct.contains(v.voter) implies v.view <= replicas.get(v.voter).voted)

  /// A view certifies one block at most: two quorums share a correct
  /// replica, which votes once.
  val oneCertificatePerView: bool =
    qcs.forall(a => qcs.forall(b => a.view == b.view implies a.block == b.block))

  /// A correct replica's lock is a genuine certificate, and its view is
  /// past the lock's.
  val lockIsCertified: bool =
    Correct.forall(r => certified(replicas.get(r).lock) and replicas.get(r).view > replicas.get(r).lock.view)

  /// Every correct replica that ended the epoch ended it at the same
  /// block, the first change on the chain.
  val endsAtOneBlock: bool = {
    Changes.forall(a => Changes.forall(b =>
      a == b or not(Correct.exists(r => replicas.get(r).decided.contains(a)) and Correct.exists(r => replicas.get(r).decided.contains(b)))
    ))
  }

  /// A correct replica decides nothing after the block that ends its
  /// epoch: the next committee decides what comes after.
  val nothingAfterTheEnd: bool =
    Correct.forall(r => {
      val decided = replicas.get(r).decided
      Changes.forall(c => not(decided.contains(c)) or
        decided.forall(b => blocks.get(b).height <= blocks.get(c).height)
      )
    })

  /// Every certified block is dated no more than `Drift` past some
  /// correct replica's clock: a quorum holds a correct voter, which
  /// checked the date, and its clock did not run back since. A faulty
  /// leader cannot run the shard's clock, and with it every ingress's
  /// expiry, far ahead.
  val certifiedInTime: bool =
    qcs.forall(q =>
      q.block == Genesis
        or Correct.exists(r => blocks.get(q.block).time <= replicas.get(r).clock + Drift)
    )

  /// Every correct leader's block is dated no more than `Drift` past
  /// any correct replica's clock: a faulty leader's alone can be early.
  val correctBlocksInTime: bool =
    blocks.keys().forall(b =>
      not(Correct.contains(blocks.get(b).proposer))
        or Correct.forall(r => blocks.get(b).time <= replicas.get(r).clock + Drift)
    )

  val safety: bool = and {
    agreement,
    certifiedInTime,
    correctBlocksInTime,
    endsAtOneBlock,
    nothingAfterTheEnd,
    oneBlockPerHeight,
    voteOnce,
    noVoteAfterTimeout,
    oneCertificatePerView,
    lockIsCertified,
    proposesOnce,
  }

  /// A correct leader proposes one block in a view at most, crashes or
  /// not: two blocks of one view are what a faulty leader is caught by,
  /// and two signatures with one leaf what would let anyone sign more.
  val proposesOnce: bool = not(equivocated)

  // ------------------------------------------------------------------
  // States the scenarios reach, to show the invariants above do not
  // hold for want of anything happening.
  // ------------------------------------------------------------------

  /// A correct replica decided a block.
  val decidedSomething: bool = decidedByCorrect != Set()

  /// A correct replica decided a block proposed after a timeout.
  val decidedAfterTimeout: bool =
    decidedByCorrect.exists(b => blocks.get(b).justify + 1 < blocks.get(b).view)

  /// Two certified blocks on different chains: a faulty leader forked and
  /// both forks gathered a quorum, which the lock must keep from both
  /// being decided.
  val certifiedFork: bool =
    qcs.exists(a => qcs.exists(b => not(onOneChain(a.block, b.block))))

  /// A correct replica ended the epoch.
  val endedSomewhere: bool = Correct.exists(r => ended(replicas.get(r)))

  /// Every correct replica ended the epoch.
  val endedEverywhere: bool = Correct.forall(r => ended(replicas.get(r)))

  /// A correct leader proposed a block that the others reject as
  /// unjustified.
  val unjustifiedProposal: bool = proposals.exists(p => {
    val proposer = blocks.get(p.block).proposer
    Correct.contains(proposer) and not(valid(proposer, p))
  })
}

/// The leader schedule `Committee::leader` draws for members 1 to 4 (as
/// n1 to n4), views 1 to 16. The trace replay checks every proposal's
/// leader against the code, so a change to the schedule fails it.
module schedule {
  pure val Leaders: int -> str = Map(1 -> "n2", 2 -> "n4", 3 -> "n2", 4 -> "n4", 5 -> "n2", 6 -> "n2", 7 -> "n1", 8 -> "n4", 9 -> "n2", 10 -> "n2", 11 -> "n1", 12 -> "n4", 13 -> "n3", 14 -> "n4", 15 -> "n1", 16 -> "n3")
  /// The leaders a replica that lags draws: its record of turns differs
  /// from the others', and it draws n1 to lead view 3, which n2 leads for
  /// them, and n3 to lead view 4, which n4 leads for them.
  pure val Lags: int -> str = Leaders.set(3, "n1").set(4, "n3")
}

/// Four replicas, one of them faulty: n4, which leads views 2 and 4.
module n4f1 {
  import schedule.*
  import bft(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n4"),
    MaxView = 5,
    Slots = 2,
    LeaderOf = Leaders,
    Lagging = Set(),
    LaggingLeaderOf = Leaders,
    // The faulty n4's first block of view 2 holds a change: anyone can pass
    // one on.
    Changes = Set(4),
  ).*

  pure val GaveUp1: TC = { view: 1, high: GenesisQC }
  pure val GaveUp2: TC = { view: 2, high: GenesisQC }

  /// The faulty n4 proposes two blocks in view 2 and votes for both; n1
  /// votes for one, n2 for the other. One faulty vote and one correct one
  /// are not a quorum, so neither block is certified.
  run oneFaultCannotCertifyAForkTest =
    init
      .then(receiveProposal("n1", { block: 2, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 2, timeout: NoTC }))
      .then(faultyPropose("n4", 2, 0, { view: 1, block: 2 }, 0))
      .then(faultyPropose("n4", 2, 1, { view: 1, block: 2 }, 0))
      .then(receiveProposal("n1", { block: 4, timeout: NoTC }))
      .then(receiveProposal("n2", { block: 5, timeout: NoTC }))
      .then(faultyVote("n4", 4))
      .then(faultyVote("n4", 5))
      .expect(not(certified({ view: 2, block: 4 })) and not(certified({ view: 2, block: 5 })))

  /// A replica that voted and crashed does not vote again in that view.
  run crashKeepsTheVoteTest =
    init
      .then(receiveProposal("n1", { block: 2, timeout: NoTC }))
      .then(crash("n1"))
      .then(receiveProposal("n1", { block: 2, timeout: NoTC }))
      .fail()

  /// The faulty n4 dates its block of view 2 more than the drift past
  /// every clock: n1 takes its certificate, but does not vote for it until
  /// its clock catches up.
  run aBlockFromTheFutureWaitsForTheClockTest =
    init
      .then(receiveProposal("n1", { block: 2, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 2, timeout: NoTC }))
      .then(faultyPropose("n4", 2, 0, { view: 1, block: 2 }, Drift + 1))
      .then(receiveProposal("n1", { block: 4, timeout: NoTC }))
      .expect(replicas.get("n1").view == 2 and not(votes.exists(v => v.voter == "n1" and v.block == 4)))
      .then(tick("n1"))
      .then(receiveProposal("n1", { block: 4, timeout: NoTC }))
      .expect(votes.contains({ voter: "n1", view: 2, block: 4 }) and safety)

  /// The faulty n4 leads view 2 and keeps the certificate of view 1's
  /// block to itself. The others give up on views 1 and 2 knowing only
  /// genesis, and n2 proposes in view 3 beside the block of view 1, which
  /// is certified too. n4 then proposes the child of view 3's block in view
  /// 4, and once that is certified, view 3's block is decided, not view 1's.
  run forkAfterTimeoutsTest =
    init
      .then(receiveProposal("n1", { block: 2, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 2, timeout: NoTC }))
      .expect(qcs.contains({ view: 1, block: 2 }))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(collectTimeouts("n1", GaveUp1))
      .then(collectTimeouts("n2", GaveUp1))
      .then(collectTimeouts("n3", GaveUp1))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(collectTimeouts("n1", GaveUp2))
      .then(collectTimeouts("n3", GaveUp2))
      .then(collectTimeouts("n2", GaveUp2))
      .expect(Correct.forall(r => replicas.get(r).view == 3))
      .expect(proposals.contains({ block: 6, timeout: Entered(GaveUp2) }))
      .then(receiveProposal("n1", { block: 6, timeout: Entered(GaveUp2) }))
      .then(receiveProposal("n3", { block: 6, timeout: Entered(GaveUp2) }))
      .expect(certifiedFork and not(decidedSomething))
      .then(faultyPropose("n4", 4, 0, { view: 3, block: 6 }, 0))
      .then(receiveProposal("n1", { block: 8, timeout: NoTC }))
      .then(receiveProposal("n2", { block: 8, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 8, timeout: NoTC }))
      .then(observeQC("n1", { view: 4, block: 8 }))
      .expect(replicas.get("n1").decided == Set(6) and decidedAfterTimeout and safety)

  pure val GaveUp3: TC = { view: 3, high: { view: 2, block: 4 } }

  /// Block 4, of view 2, holds a change and is certified. View 3 times out,
  /// and n4 proposes block 8 on it in view 4, which is certified too, and
  /// so is n2's child of it in view 5. That decides block 8 with its
  /// ancestors, but the change in block 4 ends the chain there.
  run aChangeEndsTheChainTest =
    init
      .then(receiveProposal("n1", { block: 2, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 2, timeout: NoTC }))
      .then(faultyPropose("n4", 2, 0, { view: 1, block: 2 }, 0))
      .then(faultyVote("n4", 4))
      .then(receiveProposal("n1", { block: 4, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 4, timeout: NoTC }))
      .expect(qcs.contains({ view: 2, block: 4 }))
      // n1 and n3 learn its certificate, and never see n2's block of view 3.
      .then(observeQC("n1", { view: 2, block: 4 }))
      .then(observeQC("n3", { view: 2, block: 4 }))
      .then(timeout("n1"))
      .then(timeout("n3"))
      .then(faultyTimeout("n4", 3, { view: 2, block: 4 }))
      .then(collectTimeouts("n1", GaveUp3))
      .then(collectTimeouts("n3", GaveUp3))
      .then(faultyPropose("n4", 4, 0, { view: 2, block: 4 }, 0))
      .then(relay(8, Entered(GaveUp3)))
      .then(faultyVote("n4", 8))
      .then(receiveProposal("n1", { block: 8, timeout: Entered(GaveUp3) }))
      .then(receiveProposal("n3", { block: 8, timeout: Entered(GaveUp3) }))
      .then(receiveProposal("n2", { block: 8, timeout: Entered(GaveUp3) }))
      .expect(qcs.contains({ view: 4, block: 8 }) and not(endedSomewhere))
      .then(observeQC("n2", { view: 4, block: 8 }))
      .expect(proposals.contains({ block: 10, timeout: NoTC }))
      .then(receiveProposal("n1", { block: 10, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 10, timeout: NoTC }))
      .then(observeQC("n1", { view: 5, block: 10 }))
      .expect(replicas.get("n1").decided == Set(2, 4) and endedSomewhere and safety)

  /// Once n1 decided block 4, which ends the epoch, it votes for nothing:
  /// view 3's block extends block 4, and its certificate decides it.
  /// n3 missed the end that n1 decided: shown it, it takes the state
  /// there, and votes no more. A replica in the epoch has nothing to show.
  run aReplicaThatMissedTheEndIsHandedOnTest =
    aChangeEndsTheChainTest
      .expect(not(ended(replicas.get("n3"))))
      .then(handOff("n3", "n1"))
      .expect(replicas.get("n3").decided == Set(2, 4) and ended(replicas.get("n3")) and safety)

  run nothingToHandOnBeforeTheEndTest =
    init.then(handOff("n1", "n2")).fail()

  run anEndedReplicaVotesNoMoreTest =
    init
      .then(receiveProposal("n1", { block: 2, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 2, timeout: NoTC }))
      .then(faultyPropose("n4", 2, 0, { view: 1, block: 2 }, 0))
      .then(faultyVote("n4", 4))
      .then(receiveProposal("n1", { block: 4, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 4, timeout: NoTC }))
      .then(observeQC("n2", { view: 2, block: 4 }))
      .expect(proposals.contains({ block: 6, timeout: NoTC }))
      .then(receiveProposal("n1", { block: 6, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 6, timeout: NoTC }))
      .then(faultyPropose("n4", 4, 0, { view: 3, block: 6 }, 0))
      .then(receiveProposal("n1", { block: 8, timeout: NoTC }))
      .expect(replicas.get("n1").decided == Set(2, 4))
      .expect(not(votes.exists(v => v.voter == "n1" and v.view == 4)))
      // n2, which leads view 5, enters it ended and proposes nothing.
      .then(observeQC("n2", { view: 3, block: 6 }))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(collectTimeouts("n2", { view: 4, high: { view: 3, block: 6 } }))
      .expect(replicas.get("n2").view == 5 and ended(replicas.get("n2")))
      .expect(not(proposals.exists(p => blocks.get(p.block).view == 5)))
}

/// `n4f1` without the change, for the model checker. No run of 3 steps
/// ends the epoch: deciding the change takes a certificate of it and one
/// of a block after it, each the votes of two correct replicas on a
/// proposal. So the change adds nothing to the runs `quint verify`
/// explores, and leaving it out lets Apalache unfold the epoch's rules,
/// which range over `Changes`, to nothing.
module n4f1c0 {
  import schedule.*
  import bft(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n4"),
    MaxView = 5,
    Slots = 2,
    LeaderOf = Leaders,
    Lagging = Set(),
    LaggingLeaderOf = Leaders,
    Changes = Set(),
  ).*
}

/// Four replicas, one of them faulty: n4, which leads view 2, no change,
/// one schedule, and leaders for views 1 to 3 and no further, so that
/// every run stays in those views. `inductive` is an inductive invariant
/// of it: it holds in every reachable state, at any depth, and with it
/// `safety`. `quint verify` shows it in three parts (`specs/bft/check.sh`):
///
/// 1. `init` implies `inductive`;
/// 2. each kind of step (`proposalStep` to `relayStep`) from any state in
///    `inductive`, which `assumed` picks, keeps it;
/// 3. `inductive` implies `safety`.
///
/// Three views are what Apalache checks within CI jobs: each kind of
/// step takes it 10 to 45 minutes, `proposalStep` longer, so it is
/// checked one replica and one view to a job. The lemmas hold for any committee
/// that draws one schedule and changes in no block; with `Lagging` or
/// `Changes`, the proposer and decision lemmas need more.
module n4f1v3 {
  import schedule.*
  import bft(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n4"),
    MaxView = 3,
    Slots = 2,
    LeaderOf = 1.to(3).mapBy(v => Leaders.get(v)),
    Lagging = Set(),
    LaggingLeaderOf = 1.to(3).mapBy(v => Leaders.get(v)),
    Changes = Set(),
  ).*

  // ------------------------------------------------------------------
  // The values the state can hold
  // ------------------------------------------------------------------

  /// The view of the block `b`, as `blockId` numbers it.
  pure def viewOf(b: BlockId): View = b / Slots

  /// The blocks a leader can propose: a correct one proposes once in its
  /// view, in slot 0, and a faulty one in any slot of its views.
  pure val Ids: Set[BlockId] =
    tuples(Views, 0.to(Slots - 1))
      .filter(((v, slot)) => slot == 0 or Faulty.contains(LeaderOf.get(v)))
      .map(((v, slot)) => blockId(v, slot))
  pure val AllIds: Set[BlockId] = Ids.union(Set(Genesis))
  pure val AllQCs: Set[QC] = Ids.map(b => { view: viewOf(b), block: b }).union(Set(GenesisQC))
  pure val AllVotes: Set[Vote] =
    tuples(Replicas, Ids).map(((r, b)) => { voter: r, view: viewOf(b), block: b })
  pure val AllTimeouts: Set[Timeout] =
    tuples(Replicas, Views, AllQCs).map(((r, v, q)) => { voter: r, view: v, high: q })
  pure val AllTCs: Set[TC] = tuples(Views, AllQCs).map(((v, q)) => { view: v, high: q })
  pure val MaybeTCs: Set[MaybeTC] = AllTCs.map(tc => Entered(tc)).union(Set(NoTC))
  pure val AllProposals: Set[Proposal] =
    tuples(Ids, MaybeTCs).map(((b, t)) => { block: b, timeout: t })
  /// The views a correct replica can be in: one past the last, once it
  /// learns a certificate or a timeout certificate of the last.
  pure val ReplicaViews: Set[View] = 1.to(MaxView + 1)
  pure val VotedViews: Set[View] = 0.to(MaxView)
  pure val Heights: Set[int] = 0.to(MaxView)

  /// Every variable holds one of the values above.
  val typed: bool = and {
    replicas.keys() == Correct,
    Correct.forall(r => {
      val s = replicas.get(r)
      and {
        ReplicaViews.contains(s.view),
        VotedViews.contains(s.voted),
        isQC(s.lock),
        VotedViews.contains(s.proposed),
        isTC(s.entered),
        s.decided.subseteq(Ids),
        0.to(MaxTime).contains(s.clock),
      }
    }),
    blocks.keys().subseteq(AllIds),
    blocks.keys().contains(Genesis),
    blocks.get(Genesis) == GenesisBlock,
    Ids.forall(b => has(b) implies {
      val block = blocks.get(b)
      and {
        block.view == viewOf(b),
        block.proposer == LeaderOf.get(block.view),
        AllIds.contains(block.parent),
        0.to(MaxView - 1).contains(block.justify),
        Times.contains(block.time),
        Heights.contains(block.height),
        block.ancestors.subseteq(AllIds),
      }
    }),
    // Field by field: Apalache would compare each element with each
    // element of the constant sets.
    proposals.forall(p => Ids.contains(p.block) and isTC(p.timeout)),
    votes.forall(v => Replicas.contains(v.voter) and Ids.contains(v.block) and v.view == viewOf(v.block)),
    timeouts.forall(t => Replicas.contains(t.voter) and Views.contains(t.view) and isQC(t.high)),
  }

  /// Whether `q` is in `AllQCs`.
  pure def isQC(q: QC): bool = q == GenesisQC or (Ids.contains(q.block) and q.view == viewOf(q.block))

  /// Whether `t` is in `MaybeTCs`.
  pure def isTC(t: MaybeTC): bool = match t {
    | NoTC => true
    | Entered(tc) => Views.contains(tc.view) and isQC(tc.high)
  }

  /// Any state that `inductive` holds in, for the second check: each
  /// variable takes any value `typed` allows, and `inductive` keeps those
  /// it holds in.
  action assumed: bool = all {
    nondet view = Correct.setOfMaps(ReplicaViews).oneOf()
    nondet voted = Correct.setOfMaps(VotedViews).oneOf()
    nondet lock = Correct.setOfMaps(AllQCs).oneOf()
    nondet proposed = Correct.setOfMaps(VotedViews).oneOf()
    nondet entered = Correct.setOfMaps(MaybeTCs).oneOf()
    nondet decided = Correct.setOfMaps(Ids.powerset()).oneOf()
    nondet clock = Correct.setOfMaps(0.to(MaxTime)).oneOf()
    nondet made = Ids.powerset().oneOf()
    nondet parent = Ids.setOfMaps(AllIds).oneOf()
    nondet justify = Ids.setOfMaps(0.to(MaxView - 1)).oneOf()
    nondet time = Ids.setOfMaps(Times).oneOf()
    nondet height = Ids.setOfMaps(Heights).oneOf()
    nondet ancestors = Ids.setOfMaps(AllIds.powerset()).oneOf()
    nondet proposals0 = AllProposals.powerset().oneOf()
    nondet votes0 = AllVotes.powerset().oneOf()
    nondet timeouts0 = AllTimeouts.powerset().oneOf()
    all {
      replicas' = Correct.mapBy(r => {
        view: view.get(r),
        voted: voted.get(r),
        lock: lock.get(r),
        proposed: proposed.get(r),
        entered: entered.get(r),
        decided: decided.get(r),
        clock: clock.get(r),
      }),
      blocks' = made.union(Set(Genesis)).mapBy(b =>
        if (b == Genesis) GenesisBlock
        else {
          view: viewOf(b),
          parent: parent.get(b),
          justify: justify.get(b),
          proposer: LeaderOf.get(viewOf(b)),
          time: time.get(b),
          height: height.get(b),
          ancestors: ancestors.get(b),
        }
      ),
      proposals' = proposals0,
      votes' = votes0,
      timeouts' = timeouts0,
      equivocated' = false,
    },
    // Apalache reads the state variables here as the ones just assigned.
    // They are `typed` by construction, which is slow for it to translate.
    lemmas,
  }

  // ------------------------------------------------------------------
  // The inductive invariant
  //
  // Apalache unfolds a quantifier over a set of constants into one formula
  // per element, but a quantifier, a map or a count over a set the state
  // holds into a far larger one: the lemmas below quantify over the
  // values above and ask the state which of them it holds.
  // ------------------------------------------------------------------

  def has(b: BlockId): bool = blocks.keys().contains(b)

  /// Whether `t` is no timeout certificate, or one that carries a genuine
  /// certificate, which a replica that takes it learns.
  def carriesCertified(t: MaybeTC): bool = match t {
    | NoTC => true
    | Entered(tc) => certified(tc.high)
  }

  /// Whether `r` voted for `b`, in its view.
  def votedFor(r: str, b: BlockId): bool = votes.contains({ voter: r, view: viewOf(b), block: b })

  /// Whether `b` is `a` or comes after it.
  def extends(b: BlockId, a: BlockId): bool = b == a or blocks.get(b).ancestors.contains(a)

  /// Whether `b` is a block whose certificate decides its parent: it was
  /// proposed in the view right after the certificate it extends.
  def direct(b: BlockId): bool = has(b) and blocks.get(b).view == blocks.get(b).justify + 1

  /// Every block extends a certificate of its parent from its justify
  /// view, one height up, and its ancestors are its parent's and the
  /// parent.
  val blocksChain: bool = Ids.forall(b => has(b) implies {
    val block = blocks.get(b)
    val parent = blocks.get(block.parent)
    and {
      has(block.parent),
      block.justify < block.view,
      parent.view == block.justify,
      certified({ view: block.justify, block: block.parent }),
      block.height == parent.height + 1,
      block.height <= block.view,
      block.ancestors == parent.ancestors.union(Set(block.parent)),
    }
  })

  /// The ancestors of a block are blocks, lower than it, whose own
  /// ancestors are among its, and they lie on one chain.
  val ancestorsOnOneChain: bool = Ids.forall(b => has(b) implies {
    val ancestors = blocks.get(b).ancestors
    and {
      AllIds.forall(a => ancestors.contains(a) implies and {
        has(a),
        blocks.get(a).height < blocks.get(b).height,
        blocks.get(a).ancestors.subseteq(ancestors),
      }),
      AllIds.forall(x => AllIds.forall(y =>
        (ancestors.contains(x) and ancestors.contains(y)) implies onOneChain(x, y)
      )),
    }
  })

  /// What a correct replica keeps agrees with what it sent.
  val replicasKeep: bool = Correct.forall(r => {
    val s = replicas.get(r)
    and {
      // It proposed only in views it says it proposed in, so it never
      // proposes twice in one.
      Ids.forall(b => (has(b) and blocks.get(b).proposer == r) implies blocks.get(b).view <= s.proposed),
      // Its votes: in views it voted or gave up in, for blocks dated
      // within the drift of its clock, whose certificates it knows of.
      Ids.forall(b => votedFor(r, b) implies and {
        viewOf(b) <= s.voted,
        blocks.get(b).time <= s.clock + Drift,
        blocks.get(b).justify <= s.lock.view,
      }),
      // Its lock is genuine, and its view past the lock's.
      certified(s.lock),
      s.view > s.lock.view,
      // Its clock is within the drift of every other.
      Correct.forall(o => s.clock <= replicas.get(o).clock + Drift),
    }
  })

  /// Every message names blocks that exist, and every timeout carries a
  /// genuine certificate, as does every timeout certificate that a
  /// proposal carries or a correct replica entered its view with.
  val messagesKnown: bool = and {
    proposals.forall(p => has(p.block) and carriesCertified(p.timeout)),
    Correct.forall(r => carriesCertified(replicas.get(r).entered)),
    votes.forall(v => has(v.block)),
    timeouts.forall(t => certified(t.high)),
  }

  /// A correct replica votes once in a view, and its later votes extend
  /// certificates no older than its earlier ones did: it votes in a later
  /// view only once it knows the certificate an earlier block extended.
  val votesClimb: bool = Correct.forall(r => Ids.forall(a => Ids.forall(b =>
    (votedFor(r, a) and votedFor(r, b)) implies and {
      viewOf(a) == viewOf(b) implies a == b,
      viewOf(a) < viewOf(b) implies blocks.get(a).justify <= blocks.get(b).justify,
    }
  )))

  /// Whether a quorum voted for `c`, or can still: faulty replicas can,
  /// and correct ones that have not voted or given up in its view yet.
  def mayCertify(c: BlockId): bool = Quorums.exists(quorum => quorum.forall(r =>
    Faulty.contains(r) or votedFor(r, c) or replicas.get(r).voted < viewOf(c)
  ))

  /// The lock: once a block `c` that directly follows its parent's
  /// certificate is certified, or can still be, every certificate from
  /// the parent's view on extends the parent. Such a certificate's quorum
  /// shares a correct replica with those that voted or can vote for `c`,
  /// and that one voted for `c` and later extended a certificate no older
  /// than `c`'s.
  val locked: bool = Ids.forall(c =>
    (direct(c) and mayCertify(c)) implies
      AllQCs.forall(q =>
        (q.view >= blocks.get(c).justify and certified(q)) implies extends(q.block, blocks.get(c).parent)
      )
  )

  /// Every block a correct replica decided is, or comes before, the
  /// parent of a certified block that directly follows its certificate.
  val decidedCommitted: bool = Correct.forall(r => Ids.forall(d =>
    replicas.get(r).decided.contains(d) implies and {
      has(d),
      Ids.exists(c => and {
        direct(c),
        certified({ view: viewOf(c), block: c }),
        extends(blocks.get(c).parent, d),
      }),
    }
  ))

  /// Whether some correct replica decided `b`.
  def decidedSomewhere(b: BlockId): bool = Correct.exists(r => replicas.get(r).decided.contains(b))

  /// The conjuncts of `safety`, over the values above. That `inductive`
  /// implies `safety` itself is the third check.
  val safe: bool = and {
    Ids.forall(a => Ids.forall(b => (decidedSomewhere(a) and decidedSomewhere(b)) implies and {
      onOneChain(a, b),
      blocks.get(a).height == blocks.get(b).height implies a == b,
    })),
    Ids.forall(a => Ids.forall(b =>
      (viewOf(a) == viewOf(b) and certified({ view: viewOf(a), block: a }) and certified({ view: viewOf(b), block: b }))
        implies a == b
    )),
    Ids.forall(b => certified({ view: viewOf(b), block: b }) implies
      Correct.exists(r => blocks.get(b).time <= replicas.get(r).clock + Drift)
    ),
    Ids.forall(b => (has(b) and Correct.contains(blocks.get(b).proposer)) implies
      Correct.forall(r => blocks.get(b).time <= replicas.get(r).clock + Drift)
    ),
    not(equivocated),
  }

  /// `safety`, with what makes it hold after every step.
  val inductive: bool = typed and lemmas

  /// `inductive` but `typed`.
  val lemmas: bool = and {
    blocksChain,
    ancestorsOnOneChain,
    replicasKeep,
    messagesKnown,
    votesClimb,
    locked,
    decidedCommitted,
    safe,
  }

  // ------------------------------------------------------------------
  // The kinds of step, as `correctStep` and `faultyStep` take them, one
  // action each, so that each is checked on its own. `specs/bft/check.sh`
  // checks that they call every action those two do.
  // ------------------------------------------------------------------

  /// The costliest kind, so it is checked a piece at a time, side by
  /// side: for one correct replica `r`, a proposal of a block of view `v`
  /// (`check.sh` takes each pair in turn). The proposal is picked from the
  /// constant `AllProposals` and looked up in `proposals`, which Apalache
  /// solves faster than a pick from the variable.
  action proposalStep(r: str, v: View): bool = all {
    Correct.contains(r),
    nondet p = AllProposals.filter(p => viewOf(p.block) == v).oneOf()
    all { proposals.contains(p), receiveProposal(r, p) },
  }
  action certificateStep: bool = {
    nondet r = Correct.oneOf()
    nondet q = qcs.oneOf()
    observeQC(r, q)
  }
  action timeoutStep: bool = {
    nondet r = Correct.oneOf()
    timeout(r)
  }
  action collectStep: bool = {
    nondet r = Correct.oneOf()
    all { tcs != Set(), nondet tc = tcs.oneOf() collectTimeouts(r, tc) }
  }
  action skipStep: bool = {
    nondet r = Correct.oneOf()
    all { tcs != Set(), nondet tc = tcs.oneOf() receiveSkip(r, tc) }
  }
  action tickStep: bool = {
    nondet r = Correct.oneOf()
    tick(r)
  }
  action crashStep: bool = {
    nondet r = Correct.oneOf()
    crash(r)
  }
  action handOffStep: bool = {
    nondet r = Correct.oneOf()
    nondet from = Correct.oneOf()
    handOff(r, from)
  }
  action faultyVoteStep: bool = all {
    Faulty != Set(),
    nondet f = Faulty.oneOf()
    nondet b = blocks.keys().oneOf()
    faultyVote(f, b),
  }
  action faultyTimeoutStep: bool = all {
    Faulty != Set(),
    nondet f = Faulty.oneOf()
    nondet v = Views.oneOf()
    nondet q = qcs.oneOf()
    faultyTimeout(f, v, q),
  }
  action faultyProposeStep: bool = all {
    Faulty != Set(),
    nondet f = Faulty.oneOf()
    nondet v = Views.oneOf()
    nondet q = qcs.oneOf()
    nondet slot = 0.to(Slots - 1).oneOf()
    nondet time = Times.oneOf()
    faultyPropose(f, v, slot, q, time),
  }
  action relayStep: bool = all {
    Faulty != Set(),
    nondet b = blocks.keys().oneOf()
    nondet t = tcs.map(tc => Entered(tc)).union(Set(NoTC)).oneOf()
    relay(b, t),
  }
}

/// Four replicas, one of them faulty: n2, which leads views 1, 3 and 5,
/// so that the faulty replica leads the first view, which no correct
/// replica's proposal opens, and most of the others.
module n4f1first {
  import schedule.*
  import bft(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n2"),
    MaxView = 5,
    Slots = 2,
    LeaderOf = Leaders,
    Lagging = Set(),
    LaggingLeaderOf = Leaders,
    Changes = Set(),
  ).*

  pure val GaveUp1: TC = { view: 1, high: GenesisQC }

  /// The faulty n2 proposes nothing in view 1, and the others give up on
  /// it. n4 leads view 2 with the timeout certificate, and n3 enters view
  /// 2 with it too.
  run gaveUpOnTheFirstView =
    init
      .expect(blocks.keys() == Set(Genesis))
      .then(timeout("n1"))
      .then(timeout("n3"))
      .then(timeout("n4"))
      .then(collectTimeouts("n4", GaveUp1))
      .then(collectTimeouts("n3", GaveUp1))
      .expect(proposals.contains({ block: 4, timeout: Entered(GaveUp1) }))
      .expect(replicas.get("n3").view == 2 and replicas.get("n3").voted == 1)

  /// n2 strips the certificate off n4's block and passes the block on
  /// without it: n3 refuses it, though it knows the certificate itself,
  /// since the block extends no certificate of view 1.
  run aStrippedTimeoutCertificateJustifiesNothingTest =
    gaveUpOnTheFirstView
      .then(relay(4, NoTC))
      .then(receiveProposal("n3", { block: 4, timeout: NoTC }))
      .fail()

  /// The same block, with its certificate, is one n3 votes for.
  run theBlockWithItsCertificateIsVotedForTest =
    gaveUpOnTheFirstView
      .then(relay(4, NoTC))
      .then(receiveProposal("n3", { block: 4, timeout: Entered(GaveUp1) }))
      .expect(votes.contains({ voter: "n3", view: 2, block: 4 }) and safety)
}

/// `n4f1` without the change, in which n1 draws other leaders than the
/// others (`Lags`), as a replica that lags behind their record of
/// turns does: two correct replicas lead view 3, and n1 refuses the
/// faulty n4's blocks of view 4. That costs votes, never safety.
module n4f1lag {
  import schedule.*
  import bft(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n4"),
    MaxView = 5,
    Slots = 2,
    LeaderOf = Leaders,
    Lagging = Set("n1"),
    LaggingLeaderOf = Lags,
    Changes = Set(),
  ).*

  pure val GaveUp1: TC = { view: 1, high: GenesisQC }
  pure val GaveUp2: TC = { view: 2, high: GenesisQC }

  /// n1, n2 and n3 give up on views 1 and 2. Entering view 3, n1 and n2
  /// each draw themselves to lead it, and each proposes: a block for
  /// each schedule, and no correct replica proposes twice.
  run twoLeadersOfAViewTest =
    init
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(collectTimeouts("n1", GaveUp1))
      .then(collectTimeouts("n2", GaveUp1))
      .then(collectTimeouts("n3", GaveUp1))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(collectTimeouts("n1", GaveUp2))
      .then(collectTimeouts("n2", GaveUp2))
      .expect(blocks.keys().filter(b => blocks.get(b).view == 3).map(b => blocks.get(b).proposer) == Set("n1", "n2"))
      .expect(proposesOnce and safety)
      // n3 takes n2's block for its leader's, and refuses n1's.
      .then(collectTimeouts("n3", GaveUp2))
      .expect(Correct.forall(r => proposals.filter(p => blocks.get(p.block).view == 3).forall(p =>
        valid(r, p) iff blocks.get(p.block).proposer == leaderOf(r, 3)
      )))
}

/// Four replicas, all correct. With one slot, the block of view `v` is
/// block `v`.
module n4f0 {
  import schedule.*
  import bft(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set(),
    MaxView = 5,
    Slots = 1,
    LeaderOf = Leaders,
    Lagging = Set(),
    LaggingLeaderOf = Leaders,
    Changes = Set(),
  ).*

  /// Two views, each certified: the second certifies the first's child,
  /// which commits the first block, and nothing else.
  run twoChainCommitsTest =
    init
      .then(receiveProposal("n1", { block: 1, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 1, timeout: NoTC }))
      // n4 leads view 2: it collects the votes of n1, n2 and n3, and
      // proposes on entering the view.
      .then(observeQC("n4", { view: 1, block: 1 }))
      .expect(replicas.get("n4").view == 2 and replicas.get("n4").decided == Set())
      .expect(proposals.contains({ block: 2, timeout: NoTC }))
      .then(receiveProposal("n1", { block: 2, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 2, timeout: NoTC }))
      .then(observeQC("n2", { view: 2, block: 2 }))
      .expect(replicas.get("n2").decided == Set(1) and safety)

  /// Three replicas give up on view 1; n4, which leads view 2, collects
  /// their timeouts and proposes with their certificate, which the others
  /// accept.
  run timeoutStartsTheNextViewTest =
    init
      .then(timeout("n1"))
      .then(timeout("n3"))
      .then(timeout("n4"))
      .then(collectTimeouts("n4", { view: 1, high: GenesisQC }))
      .expect(replicas.get("n4").view == 2)
      .expect(proposals.contains({ block: 2, timeout: Entered({ view: 1, high: GenesisQC }) }))
      .expect(Correct.forall(r => proposals.forall(p => valid(r, p))))
      .then(receiveProposal("n1", { block: 2, timeout: Entered({ view: 1, high: GenesisQC }) }))
      .expect(votes.contains({ voter: "n1", view: 2, block: 2 }))

  /// n3 knows view 2's certificate; n1, n2 and n4 know only view 1's and
  /// give up on views 2 and 3, and n4 proposes in view 4 on view 1's
  /// certificate, as their timeout certificate allows. n3's lock keeps it
  /// from voting for the older branch.
  run lockRefusesAnOlderBranchTest =
    init
      .then(receiveProposal("n1", { block: 1, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 1, timeout: NoTC }))
      .then(observeQC("n4", { view: 1, block: 1 }))
      .then(receiveProposal("n1", { block: 2, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 2, timeout: NoTC }))
      .then(observeQC("n3", { view: 2, block: 2 }))
      .then(observeQC("n2", { view: 1, block: 1 }))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n4"))
      .then(collectTimeouts("n1", { view: 2, high: { view: 1, block: 1 } }))
      .then(collectTimeouts("n2", { view: 2, high: { view: 1, block: 1 } }))
      .then(collectTimeouts("n4", { view: 2, high: { view: 1, block: 1 } }))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n4"))
      .then(collectTimeouts("n4", { view: 3, high: { view: 1, block: 1 } }))
      .expect(proposals.contains({ block: 4, timeout: Entered({ view: 3, high: { view: 1, block: 1 } }) }))
      .then(receiveProposal("n3", { block: 4, timeout: Entered({ view: 3, high: { view: 1, block: 1 } }) }))
      .expect(replicas.get("n3").view == 4 and not(votes.exists(v => v.voter == "n3" and v.view == 4)))

  /// n4 misses everything of views 1 to 3 but a `Skip` of view 3, whose
  /// timeouts knew view 1's certificate, which the `Skip` carries. It
  /// learns it, leads view 4 and proposes on it, which the timeout
  /// certificate justifies: the others vote for it.
  run skippedLeaderProposesJustifiedTest =
    skippedLeaderProposes
      .expect(not(unjustifiedProposal))
      .expect(replicas.get("n4").lock == { view: 1, block: 1 })
      .then(receiveProposal("n1", { block: 4, timeout: Entered({ view: 3, high: { view: 1, block: 1 } }) }))
      .expect(votes.contains({ voter: "n1", view: 4, block: 4 }))

  /// The run of `skippedLeaderProposesJustifiedTest` up to n4's proposal.
  run skippedLeaderProposes =
    init
      .then(receiveProposal("n1", { block: 1, timeout: NoTC }))
      .then(receiveProposal("n3", { block: 1, timeout: NoTC }))
      .then(observeQC("n1", { view: 1, block: 1 }))
      .then(observeQC("n2", { view: 1, block: 1 }))
      .then(observeQC("n3", { view: 1, block: 1 }))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(collectTimeouts("n1", { view: 2, high: { view: 1, block: 1 } }))
      .then(collectTimeouts("n2", { view: 2, high: { view: 1, block: 1 } }))
      .then(collectTimeouts("n3", { view: 2, high: { view: 1, block: 1 } }))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(receiveSkip("n4", { view: 3, high: { view: 1, block: 1 } }))

  /// n4, after its proposal of view 4, crashes and restarts in view 4,
  /// which the journal says it proposed in: it does not propose there
  /// again, and the same `Skip` changes nothing.
  run crashedLeaderProposesOnceTest =
    skippedLeaderProposes
      .then(crash("n4"))
      .expect(replicas.get("n4").view == 4 and proposesOnce and safety)
      .then(receiveSkip("n4", { view: 3, high: { view: 1, block: 1 } }))
      .fail()

  /// A replica that gave up on a view does not vote in it.
  run noVoteAfterGivingUpTest =
    init
      .then(timeout("n1"))
      .then(receiveProposal("n1", { block: 1, timeout: NoTC }))
      .fail()
}

/// Four replicas, two of them faulty: more than the protocol tolerates.
/// Agreement must fail here, or the model could not see it fail at all.
module n4f2 {
  import bft(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n3", "n4"),
    MaxView = 4,
    Slots = 2,
    LeaderOf = Map(1 -> "n1", 2 -> "n4", 3 -> "n3", 4 -> "n2"),
    Lagging = Set(),
    LaggingLeaderOf = Map(1 -> "n1", 2 -> "n4", 3 -> "n3", 4 -> "n2"),
    Changes = Set(),
  ).*

  /// The faulty leaders of views 2 and 3 fork the chain, and with two
  /// faulty voters each branch gathers a quorum: n1 decides one block of
  /// view 2, n2 the other.
  run forkDecidedTest =
    init
      .then(receiveProposal("n2", { block: 2, timeout: NoTC }))
      .then(faultyVote("n3", 2))
      .then(faultyPropose("n4", 2, 0, { view: 1, block: 2 }, 0))
      .then(faultyPropose("n4", 2, 1, { view: 1, block: 2 }, 0))
      .then(receiveProposal("n1", { block: 4, timeout: NoTC }))
      .then(receiveProposal("n2", { block: 5, timeout: NoTC }))
      .then(faultyVote("n3", 4))
      .then(faultyVote("n4", 4))
      .then(faultyVote("n3", 5))
      .then(faultyVote("n4", 5))
      .then(faultyPropose("n3", 3, 0, { view: 2, block: 4 }, 0))
      .then(faultyPropose("n3", 3, 1, { view: 2, block: 5 }, 0))
      .then(receiveProposal("n1", { block: 6, timeout: NoTC }))
      .then(receiveProposal("n2", { block: 7, timeout: NoTC }))
      .then(faultyVote("n3", 6))
      .then(faultyVote("n4", 6))
      .then(faultyVote("n3", 7))
      .then(faultyVote("n4", 7))
      .then(observeQC("n1", { view: 3, block: 6 }))
      .then(observeQC("n2", { view: 3, block: 7 }))
      .expect(replicas.get("n1").decided == Set(2, 4))
      .expect(replicas.get("n2").decided == Set(2, 5))
      .expect(not(agreement) and not(oneBlockPerHeight))
}
