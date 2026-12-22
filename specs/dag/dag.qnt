// -*- mode: Bluespec; -*-

/// The BFT consensus on an uncertified DAG that replaces the rounds of
/// ranked proposers (`rounds/rounds.qnt`): the sparse DAG of Bluestreak
/// (Polyanskii, Vorobyev, Müller, "Bluestreak: Uncertified DAG BFT with
/// Sparse Metadata", IACR ePrint 2026/898) with the two-round fast path of
/// FinWhale (Ladelsky, Friedman, "FinWhale: An Optimally Resilient
/// Two-Round Terminating DAG Protocol", DISC 2026), over the commit rule
/// of Mysticeti (Babel et al., NDSS 2025). No code follows it yet: the
/// core that will names it, and runs of it will replay against that core.
///
/// Every member makes one block in each round. Each round has `Ranks`
/// leader slots, each with a member the schedule names.
///
/// - A block that leads no slot of its round refers to its author's block
///   of the round before, and to one block at most of each leader slot of
///   the round before: the reference is its vote for that block, and none
///   its vote to skip the slot.
/// - A block that leads a slot refers as well to the latest block it
///   holds of every member (the sweep), those of the round before among
///   them of a quorum (n - f) of members.
/// - A block of round r claims, of each leader slot of round r - 2, what
///   its author's DAG shows: that a quorum of members' blocks of round
///   r - 1 vote for a block of the slot (`CertCommit`), or that a quorum's
///   vote to skip it (`CertSkip`), or neither.
///
/// A member takes a block in once it holds what the block refers to and
/// blocks of the round before of a quorum, and has checked each claim of
/// the block against its own DAG. So every claim of a block a correct
/// member holds is true, whoever made the block.
///
/// For a slot (L, r), a member decides, the last slot first:
///
/// 1. `n - p` members' blocks of round r + 1 vote for a block: commit it
///    (the fast path, two message delays).
/// 2. A quorum's blocks of round r + 2 claim `CertCommit` of a block:
///    commit it.
/// 3. A quorum's blocks of round r + 2 claim `CertSkip`: skip the slot.
/// 4. Else the slot waits for an anchor: a committed slot of a round
///    after r + 2, the first that settles it, the skipped ones passed
///    over, and none past an undecided one. In the anchor's causal
///    history, a `CertCommit` claim commits its block and a `CertSkip`
///    claim skips the slot. With neither, a block of the slot is
///    eliminated when more than `f + p` members' blocks in the history
///    show that they do not vote for it, or, the leader having made two
///    blocks, `f + p` members' but the leader: the fast path cannot have
///    committed it. A member's block of round r + 1 that does not vote
///    shows so, and so does a later one that passes over that round,
///    which comes after none of its author's of round r + 1 or later:
///    a member that starts again abreast of the others makes no block
///    of the rounds it missed, and without this an equivocating
///    leader's slot would wait for its vote for ever. No block left
///    skips the slot, one commits it, and more leave it to the next
///    anchor.
///
/// The decided slots up to the first undecided one are the output. Each
/// committed leader block commits the blocks of its causal history that
/// no earlier one committed: a sub-DAG, one height of the ledger.
///
/// Safety rests on quorums of members sharing a correct one, which makes
/// one block of a round. `CertCommit` claims of two blocks of a slot, or
/// of one and `CertSkip`, would each take a quorum's blocks of round
/// r + 1, so never both hold. A block the fast path committed has `n - p`
/// votes, `n - p - f` of them of correct members: every anchor's history
/// holds a quorum's blocks of round r + 1, so one of those votes and the
/// block; a quorum never votes to skip, and at most `f + p` members' do
/// not vote for it, so it is never eliminated, while every other block
/// lacks those votes. `n >= 3f + 2p - 1` makes that hold.
///
/// The model is at the level of the protocol, not of the bytes:
///
/// - Blocks are named by author, round and version: a correct author
///   makes version 0 alone, once a round, and keeps it across crashes
///   (the code syncs its own block before sending it), so crashes are
///   left out. A faulty author may make two blocks of a round, which make
///   it equivocate; more add nothing.
/// - The network is a pool of every block ever made. A member takes in a
///   block it may, in any order, or never.
/// - Time is left out: the leaders' timeouts make the protocol live, not
///   safe. A correct member moves to the next round on any quorum of the
///   round's blocks, at any time, and votes for a leader's block if it
///   holds one.
/// - The leaders' reputation changes who a slot's leader is at the
///   boundary of an epoch only, as a function of what the epoch before
///   committed, which all members agree on: within an epoch the
///   schedule is fixed, as the model's is (`Rota::of_the_best`).
/// - The payload, the headers' attested state and the rule a member
///   stops by when idle are left out here.
/// - The model runs one epoch; changes of the committee come later.
module dag {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  const Replicas: Set[str]
  /// The replicas that may sign anything.
  const Faulty: Set[str]
  /// The faults the committee is set to tolerate (`Tolerance::faults`).
  const F: int
  /// The votes the fast path does without (`Tolerance::spare`).
  const P: int
  /// The last round anyone proposes in.
  const MaxRound: int
  /// The leader slots of each round.
  const Ranks: int
  /// Each round's leaders, slot by slot: `Leaders.get(r).get(k)`.
  const Leaders: int -> (int -> str)
  /// Whether the members stop proposing when idle (`idle`). Without, they
  /// propose whenever they may, as under a steady load: the instances
  /// that are about the decisions. A member of the code may go on a
  /// while after it is idle (`Cadence`'s linger), as one without does,
  /// and may wait before it proposes (the cadence's grace and hold):
  /// nothing here asks when a member proposes, only that it may.
  const Drains: bool
  /// The commands the clients may submit.
  const Commands: int
  /// How many blocks with commands of one author may wait for a leader
  /// block that commits to reach them (`Quota`): its blocks carry none
  /// while that many do. The bytes they come to, which the code counts
  /// the same way, are left out here.
  const Window: int
  /// How many rounds below a block the blocks it refers to may be, its
  /// author's own apart, and how many below a leader block the blocks
  /// its sub-DAG takes (`Depth`): what lies deeper is the floor a member
  /// keeps nothing under.
  const Depth: int

  pure val Correct: Set[str] = Replicas.exclude(Faulty)
  pure val N: int = Replicas.size()
  /// The members whose blocks a leader sweeps, that back a claim, that
  /// claim a slot committed or skipped (`Tolerance::quorum`).
  pure val Quorum: int = N - F
  /// The votes that commit a block on the fast path
  /// (`Tolerance::fast_quorum`).
  pure val FastQuorum: int = N - P
  /// More members' blocks than this that do not vote for a block
  /// eliminate it (`Tolerance::unlocking` less one).
  pure val Opposing: int = F + P
  /// The most votes the fast path may do without: the most `p` with
  /// `n >= 3F + 2p - 1`, and no more than `F`.
  pure val FastP: int = {
    val most = (N - 3 * F + 1) / 2
    if (most < F) most else F
  }
  /// A faulty author's blocks of a round.
  pure val Versions: Set[int] = Set(0, 1)
  pure val Slots: int = MaxRound * Ranks

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Block = { author: str, round: int, version: int }
  type Slot = { round: int, rank: int }

  /// What a block claims of a leader slot two rounds before it.
  type Claim = NoClaim | CertCommit(Block) | CertSkip

  type Content = {
    refs: Set[Block],
    // By the rank of the slot, of the round two before.
    claims: int -> Claim,
    // Whether it carries commands.
    load: bool,
    // The ledger its author had applied: the committed leader blocks
    // whose sub-DAGs carry commands, in order, one height each. The
    // header's height and state root, which are a function of it.
    ledger: List[Block],
  }

  /// A slot's decision.
  type Decision = Commit(Block) | Skip | Undecided

  /// How a member decided a slot: the states worth reaching.
  type Way =
    | FastCommit
    | SlowCommit
    | DirectSkip
    | ClaimedCommit
    | ClaimedSkip
    | SurvivorCommit
    | EliminatedSkip
    | Deferred

  type Decided = { decision: Decision, ways: Set[Way] }

  /// The search for the anchor that settles a slot.
  type Search = { settled: bool, found: Decided }

  /// What a correct member commits: the slots' decisions in order, and
  /// the sub-DAG each committed leader block commits.
  type Output = { decided: List[Decision], subdags: List[Set[Block]] }

  type Replica = {
    // The last round it proposed in.
    round: int,
    // The blocks it holds: its DAG.
    seen: Set[Block],
    // Whether it holds a command that none of its blocks carries yet.
    pending: bool,
    // The ledger it has applied, and the blocks of those sub-DAGs.
    applied: List[Block],
    done: Set[Block],
    // The round of the last leader block it committed: 0 before any.
    committed: int,
  }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  /// Every block made, with what it refers to and claims.
  var blocks: Block -> Content
  var replicas: str -> Replica
  /// Every output a correct member has given: the members' agreement and
  /// each one's sticking to what it gave.
  var outputs: Set[Output]
  /// How the members have decided slots so far.
  var ways: Set[Way]
  /// The commands the clients may still submit.
  var left: int

  // ------------------------------------------------------------------
  // The DAG
  // ------------------------------------------------------------------

  pure def block(author: str, round: int): Block = { author: author, round: round, version: 0 }
  pure val Genesis: Set[Block] = Replicas.map(r => block(r, 0))
  pure val NoClaims: int -> Claim = 0.to(Ranks - 1).mapBy(_ => NoClaim)
  /// A block's content with no commands, whose author has applied
  /// nothing.
  pure def bare(past: Set[Block], claims: int -> Claim): Content =
    { refs: past, claims: claims, load: false, ledger: List() }
  /// The second block a faulty author makes of a round.
  pure def second(author: str, round: int): Block = { author: author, round: round, version: 1 }
  /// The first blocks of `round` of the members `vs`.
  pure def at(round: int, vs: Set[str]): Set[Block] = vs.map(v => block(v, round))

  pure def authors(bs: Set[Block]): Set[str] = bs.map(b => b.author)

  /// The slot of number `i`, the slots numbered in their order.
  pure def slotOf(i: int): Slot = { round: 1 + i / Ranks, rank: i % Ranks }
  pure def leaderOf(slot: Slot): str = Leaders.get(slot.round).get(slot.rank)
  pure def inSlot(b: Block, slot: Slot): bool = b.author == leaderOf(slot) and b.round == slot.round
  /// The leader slots of `round`: genesis has none.
  pure def slotsOf(round: int): Set[Slot] =
    if (round < 1) Set() else 0.to(Ranks - 1).map(k => { round: round, rank: k })
  pure def leads(author: str, round: int): bool = slotsOf(round).exists(s => leaderOf(s) == author)

  /// The block of `bs` its author made first: of the blocks of one slot,
  /// the one a decision picks, should two qualify (which `safety` rules
  /// out).
  pure def first(bs: Set[Block]): Block =
    bs.fold({ author: "", round: 0, version: 2 }, (least, b) => if (b.version < least.version) b else least)

  def refs(b: Block): Set[Block] = blocks.get(b).refs
  def claimOf(b: Block, rank: int): Claim = blocks.get(b).claims.get(rank)

  /// The members whose blocks in `dag` vote for `t`.
  def supporters(dag: Set[Block], t: Block): Set[str] =
    authors(dag.filter(x => x.round == t.round + 1 and refs(x).contains(t)))

  /// Whether `x` starts again past round `r`: it comes after none of
  /// its author's of `r` or later, so its author made no block of `r`,
  /// and makes none.
  pure def passes(x: Block, content: Content, r: int): bool =
    x.round > r and content.refs.forall(p => p.author != x.author or p.round < r)

  /// The members with a block in `dag` that shows that they do not vote
  /// for `t`: one of the round after `slot` that does not, or a later
  /// one that passes over that round.
  def opponents(dag: Set[Block], slot: Slot, t: Block): Set[str] =
    authors(dag.filter(x => or {
      x.round == slot.round + 1 and not(refs(x).contains(t)),
      passes(x, blocks.get(x), slot.round + 1),
    }))

  /// The members with a block in `dag` that votes to skip `slot`.
  def skippers(dag: Set[Block], slot: Slot): Set[str] =
    authors(dag.filter(x => x.round == slot.round + 1 and refs(x).forall(p => not(inSlot(p, slot)))))

  /// The members with a block in `dag`, two rounds after `slot`, that
  /// claims `claim` of it.
  def claimers(dag: Set[Block], slot: Slot, claim: Claim): Set[str] =
    authors(dag.filter(c => c.round == slot.round + 2 and claimOf(c, slot.rank) == claim))

  /// Whether a quorum's blocks in `dag` vote for `t`.
  def backed(dag: Set[Block], t: Block): bool = supporters(dag, t).size() >= Quorum

  /// Whether a quorum's blocks in `dag` vote to skip `slot`.
  def passed(dag: Set[Block], slot: Slot): bool = skippers(dag, slot).size() >= Quorum

  /// What `dag` shows of `slot`: the claim a correct member with that DAG
  /// makes two rounds on.
  def shown(dag: Set[Block], slot: Slot): Claim = {
    val found = dag.filter(t => inSlot(t, slot) and backed(dag, t))
    if (found != Set()) CertCommit(first(found))
    else if (passed(dag, slot)) CertSkip
    else NoClaim
  }

  /// Whether `claim` of `slot` is true of `dag`.
  def holds(dag: Set[Block], slot: Slot, claim: Claim): bool =
    match claim {
      | NoClaim => true
      | CertCommit(t) => dag.contains(t) and inSlot(t, slot) and backed(dag, t)
      | CertSkip => passed(dag, slot)
    }

  /// The claims a correct member with `dag` makes in `round`.
  def claimsIn(dag: Set[Block], round: int): int -> Claim =
    if (round < 3) NoClaims else 0.to(Ranks - 1).mapBy(k => shown(dag, { round: round - 2, rank: k }))

  /// Whether a block of `b` with `content` comes after its author's of
  /// the round before: one that does not starts again, after rounds its
  /// author made no block in.
  pure def rooted(b: Block, content: Content): bool =
    content.refs.exists(p => p.author == b.author and p.round == b.round - 1)

  /// Whether `p`, which `b` refers to, is above the floor of `b`: a
  /// member that takes `b` in holds it.
  pure def above(b: Block, p: Block): bool = p.round > b.round - Depth

  /// Whether `content` may be that of `b`, whatever DAG it is seen from:
  /// it refers to earlier blocks, one of an author and round at most, an
  /// earlier one of its author among them, and to none of another under
  /// its floor; it carries no commands unless its author's is of the
  /// round before; it refers no further unless it leads, but to blocks
  /// of the leader slots of the round before; and if it leads, to blocks
  /// of the round before of a quorum.
  pure def wellFormed(b: Block, content: Content): bool = and {
    b.round >= 1,
    content.refs.forall(p => p.round < b.round),
    content.refs.forall(p => content.refs.forall(q => (p.author == q.author and p.round == q.round) implies p == q)),
    content.refs.exists(p => p.author == b.author),
    content.refs.forall(p => p.author == b.author or above(b, p)),
    rooted(b, content) or not(content.load),
    leads(b.author, b.round) or content.refs.forall(p =>
      p.author == b.author or (p.round == b.round - 1 and leads(p.author, p.round))
    ),
    not(leads(b.author, b.round)) or b.round == 1
      or authors(content.refs.filter(p => p.round == b.round - 1)).size() >= Quorum,
    b.round >= 3 or content.claims == NoClaims,
  }

  /// The last round that a member which last committed a leader block
  /// of round `last` keeps no blocks of: twice the depth of a floor
  /// under it. The leader blocks it has yet to commit take blocks above
  /// their floors, which are no lower than a floor under `last`, and a
  /// block there is checked by blocks no further than another floor
  /// under it.
  pure def gone(last: int): int = last - 2 * Depth

  /// `b` and its author's blocks it comes after, of those in `dag` after
  /// round `low`: each block after its author's of the round before that
  /// it refers to.
  def chain(dag: Set[Block], low: int, b: Block): Set[Block] = {
    val first = if (dag.contains(b) and b.round > low) Set(b) else Set()
    range(0, MaxRound).foldl({ reach: first, front: first }, (acc, _) => {
      val older = acc.front.fold(Set(), (found, x) =>
        found.union(refs(x).filter(p => p.author == x.author and p.round == x.round - 1 and p.round > low and dag.contains(p))))
      { reach: acc.reach.union(older), front: older }
    }).reach
  }

  /// The blocks of `author` that the leader blocks of `dag` which
  /// `claims` claim committed refer to: what those sweep up of its
  /// blocks.
  def sweptBy(dag: Set[Block], author: str, claims: int -> Claim): Set[Block] =
    0.to(Ranks - 1).fold(Set(), (found, k) =>
      match claims.get(k) {
        | CertCommit(t) => if (dag.contains(t)) found.union(refs(t).filter(p => p.author == author)) else found
        | CertSkip => found
        | NoClaim => found
      })

  /// The blocks with commands of an author that wait, as of its block
  /// with `claims` after `own`, for a member with `dag` that last
  /// committed a leader block of round `last`: those among `own` and the
  /// blocks it comes after, above the floor of the new block, that are
  /// later than the last of them swept up, by a leader block that one of
  /// them or the new block claims committed. A block under the floor
  /// waits no more: no leader block will commit it, and its commands go
  /// with a later one (`commit`). Every member checks those claims
  /// and reads the same references, so all that keep the blocks down to
  /// the floor count alike, whatever each has committed; one that keeps
  /// fewer counts fewer, of a block too old to be committed.
  def waiting(dag: Set[Block], last: int, own: Block, claims: int -> Claim): Set[Block] = {
    val floor = own.round + 1 - Depth
    val before = chain(dag, if (floor > gone(last)) floor else gone(last), own)
    val swept = before
      .fold(sweptBy(dag, own.author, claims), (found, c) => found.union(sweptBy(dag, c.author, blocks.get(c).claims)))
      .intersect(before)
    val free = swept.fold(0, (most, p) => if (p.round > most) p.round else most)
    before.filter(c => c.round > free and blocks.get(c).load)
  }

  /// Whether a block with `claims` after `own` may carry commands.
  def affords(dag: Set[Block], last: int, own: Block, claims: int -> Claim): bool =
    waiting(dag, last, own, claims).size() < Window

  /// Whether a member that last committed a leader block of round
  /// `last` needs `p`, which `b` refers to, to take `b` in: `p` is of
  /// a round it keeps blocks of, and above the floor of `b` or no
  /// earlier than what the member committed. The slots it has yet to decide are of that round and
  /// later, and the leader block that decides one reaches the votes for
  /// it through the blocks between, each author's after its last: one
  /// left out there, and the votes that committed a block elsewhere are
  /// out of the leader block's reach.
  pure def needed(last: int, b: Block, p: Block): bool =
    p.round > gone(last) and (above(b, p) or p.round >= last)

  /// Whether a member with `dag`, which last committed a leader block of
  /// round `last`, takes `b` in: `b` is of a round it keeps blocks of,
  /// it holds what `b` refers to that it needs and a quorum's blocks of
  /// the round before, each claim of `b` is true of its own DAG, and `b`
  /// carries no commands while too many of its author's wait. Of the
  /// rounds it keeps no blocks of it asks nothing: not the blocks of the
  /// round before, nor those that would show a claim, which is of a slot
  /// long decided.
  def acceptable(dag: Set[Block], last: int, b: Block): bool = and {
    wellFormed(b, blocks.get(b)),
    b.round > gone(last),
    refs(b).filter(p => needed(last, b, p)).subseteq(dag),
    b.round < 2 or b.round - 1 <= gone(last)
      or authors(dag.filter(p => p.round == b.round - 1)).size() >= Quorum,
    b.round - 2 <= gone(last)
      or 0.to(Ranks - 1).forall(k => holds(dag, { round: b.round - 2, rank: k }, claimOf(b, k))),
    not(blocks.get(b).load) or refs(b)
      .filter(p => p.author == b.author and p.round == b.round - 1)
      .forall(own => affords(dag, last, own, blocks.get(b).claims)),
  }

  /// `dag` with the blocks of `bs` a member with it takes in, each once
  /// it may: a block may wait for another of `bs`.
  def taking(dag: Set[Block], last: int, bs: Set[Block]): Set[Block] =
    range(0, MaxRound + 1).foldl(dag, (had, _) => had.union(bs.exclude(had).filter(b => acceptable(had, last, b))))

  /// `b` and every block of `dag` it reaches through references and
  /// blocks of `dag`: what a member with `dag` sees of it. A block the
  /// member took in without one it refers to reaches no further there.
  def history(dag: Set[Block], b: Block): Set[Block] =
    range(0, MaxRound).foldl({ reach: Set(b), front: Set(b) }, (acc, _) => {
      val older = acc.front.fold(Set(), (found, x) => found.union(refs(x).intersect(dag)))
      { reach: acc.reach.union(older), front: older }
    }).reach

  /// Whether the blocks of `reached` show that the fast path cannot have
  /// committed `t`.
  def eliminated(reached: Set[Block], slot: Slot, t: Block): bool = {
    val against = opponents(reached, slot, t)
    or {
      against.size() > Opposing,
      and {
        reached.filter(d => inSlot(d, slot)).size() >= 2,
        against.exclude(Set(leaderOf(slot))).size() >= Opposing,
      },
    }
  }

  /// What the committed anchor `a` settles of `slot`, if it does.
  def anchored(dag: Set[Block], a: Block, slot: Slot): Search = {
    val reached = history(dag, a)
    val claimed = reached.filter(t => inSlot(t, slot) and claimers(reached, slot, CertCommit(t)) != Set())
    if (claimed != Set())
      { settled: true, found: { decision: Commit(first(claimed)), ways: Set(ClaimedCommit) } }
    else if (claimers(reached, slot, CertSkip) != Set())
      { settled: true, found: { decision: Skip, ways: Set(ClaimedSkip) } }
    else {
      val survivors = reached.filter(t => inSlot(t, slot) and not(eliminated(reached, slot, t)))
      if (survivors == Set())
        { settled: true, found: { decision: Skip, ways: Set(EliminatedSkip) } }
      else if (survivors.size() == 1)
        { settled: true, found: { decision: Commit(first(survivors)), ways: Set(SurvivorCommit) } }
      else
        { settled: false, found: { decision: Undecided, ways: Set(Deferred) } }
    }
  }

  /// Slot `i`'s decision by the anchors after it, whose decisions are
  /// `later`.
  def indirect(dag: Set[Block], later: int -> Decision, i: int): Decided = {
    val slot = slotOf(i)
    range(0, Slots).foldl({ settled: false, found: { decision: Undecided, ways: Set() } }, (search, j) =>
      if (search.settled or slotOf(j).round < slot.round + 3) search
      else match later.get(j) {
        | Skip => search
        | Undecided => { ...search, settled: true }
        | Commit(a) => {
          val by = anchored(dag, a, slot)
          { settled: by.settled, found: { ...by.found, ways: search.found.ways.union(by.found.ways) } }
        }
      }
    ).found
  }

  /// Slot `i`'s decision in `dag`, by the decisions `later` of the slots
  /// after it, with how it was reached.
  def decide(dag: Set[Block], later: int -> Decision, i: int): Decided = {
    val slot = slotOf(i)
    val candidates = dag.filter(t => inSlot(t, slot))
    val fast = candidates.filter(t => supporters(dag, t).size() >= FastQuorum)
    val slow = candidates.filter(t => claimers(dag, slot, CertCommit(t)).size() >= Quorum)
    if (fast != Set()) { decision: Commit(first(fast)), ways: Set(FastCommit) }
    else if (slow != Set()) { decision: Commit(first(slow)), ways: Set(SlowCommit) }
    else if (claimers(dag, slot, CertSkip).size() >= Quorum) { decision: Skip, ways: Set(DirectSkip) }
    else indirect(dag, later, i)
  }

  /// Every slot's decision in `dag`, decided from the last slot back to
  /// the first, with the ways they were reached.
  def decisions(dag: Set[Block]): { decided: int -> Decision, ways: Set[Way] } =
    range(0, Slots).foldl({ decided: Map(), ways: Set() }, (acc, j) => {
      val i = Slots - 1 - j
      val d = decide(dag, acc.decided, i)
      { decided: acc.decided.put(i, d.decision), ways: acc.ways.union(d.ways) }
    })

  /// The slots' decisions up to the first undecided one.
  pure def decidedPrefix(each: int -> Decision): List[Decision] =
    range(0, Slots).foldl(List(), (out, i) =>
      if (out.length() == i and each.get(i) != Undecided) out.append(each.get(i)) else out
    )

  /// The blocks leader block `b` commits after those of `done`: what it
  /// reaches above its floor. A block left under the floor of every
  /// leader block that reaches it is in no sub-DAG.
  def swept(dag: Set[Block], b: Block, done: Set[Block]): Set[Block] =
    history(dag, b).filter(x => above(b, x)).exclude(done)

  /// The sub-DAG each committed leader block of `decided` commits.
  def subdagsOf(dag: Set[Block], decided: List[Decision]): List[Set[Block]] =
    decided.foldl({ out: List(), done: Set() }, (acc, d) =>
      match d {
        | Commit(b) => {
          val fresh = swept(dag, b, acc.done)
          { out: acc.out.append(fresh), done: acc.done.union(fresh) }
        }
        | Skip => acc
        | Undecided => acc
      }
    ).out

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  action init = all {
    blocks' = Genesis.mapBy(_ => bare(Set(), NoClaims)),
    replicas' = Correct.mapBy(_ => { round: 0, seen: Genesis, pending: false, applied: List(), done: Set(), committed: 0 }),
    outputs' = Set(),
    ways' = Set(),
    left' = Commands,
  }

  /// The blocks of `dag` before `round`, one of an author and round:
  /// version `pick` where `dag` holds two.
  pure def picked(dag: Set[Block], round: int, pick: int): Set[Block] = {
    val earlier = dag.filter(b => b.round < round)
    earlier.filter(b => b.version == pick or not(earlier.contains({ ...b, version: pick })))
  }

  /// What a member with `dag` refers to from its block of `round` after
  /// `own`: to `own`, to a block it holds of each leader slot of the
  /// round before, and if it leads to the latest block it holds of every
  /// member, above the floor.
  pure def referred(dag: Set[Block], own: Block, round: int, pick: int): Set[Block] = {
    val others = picked(dag, round, pick).filter(b => b.author != own.author and b.round > round - Depth)
    val votes = others.filter(b => b.round == round - 1 and leads(b.author, b.round))
    if (leads(own.author, round)) Set(own).union(votes).union(latest(others)) else Set(own).union(votes)
  }

  /// The block of each author in `bs` of the last round: `bs` holds one
  /// of an author and round.
  pure def latest(bs: Set[Block]): Set[Block] = {
    val last = bs.fold(Replicas.mapBy(_ => -1), (most, b) => if (most.get(b.author) < b.round) most.set(b.author, b.round) else most)
    bs.filter(b => b.round == last.get(b.author))
  }

  /// The members whose blocks in `dag` attest `ledger`.
  def attesters(dag: Set[Block], ledger: List[Block]): Set[str] =
    authors(dag.filter(b => blocks.get(b).ledger == ledger))

  /// Whether a quorum's blocks in `dag` attest `ledger`: a certificate of
  /// the state after it.
  def certified(dag: Set[Block], ledger: List[Block]): bool = attesters(dag, ledger).size() >= Quorum

  /// Whether correct member `v` wants nothing more of the DAG: it holds
  /// no command, each block it holds that carries commands is in the
  /// ledger it has applied or under the floor of the last leader block
  /// it committed, and it holds a certificate of that ledger.
  def served(v: str): bool = {
    val s = replicas.get(v)
    and {
      not(s.pending),
      s.seen.forall(b => not(blocks.get(b).load) or s.done.contains(b) or b.round <= s.committed - Depth),
      certified(s.seen, s.applied),
    }
  }

  /// Whether correct member `v` is idle, and proposes no further: it
  /// wants nothing more (the handover's Idle-Drain rule), its own last
  /// block attests the ledger, and it holds no block of a later round.
  /// Without its own attestation, a member could stop on a certificate
  /// with a faulty member's block that others do not hold, who then lack
  /// its attestation for theirs and a quorum's blocks to propose on. And
  /// were the others to stay a round behind a member whose attestation
  /// came after theirs, it could propose no command it is given then,
  /// for want of a quorum's blocks of its round.
  def idle(v: str): bool = and {
    served(v),
    blocks.get(block(v, replicas.get(v).round)).ledger == replicas.get(v).applied,
    replicas.get(v).seen.forall(b => b.round <= replicas.get(v).round),
  }

  /// Whether correct member `v` may propose in the round after its last:
  /// it holds a quorum's blocks of that one, and is not idle.
  def mayPropose(v: str): bool = {
    val s = replicas.get(v)
    and {
      s.round < MaxRound,
      s.round == 0 or authors(s.seen.filter(p => p.round == s.round)).size() >= Quorum,
      not(Drains and idle(v)),
    }
  }

  /// The block correct member `v` proposes next, with `pick` for the
  /// block of an equivocating author to refer to.
  def proposal(v: str, pick: int): { block: Block, content: Content } = {
    val s = replicas.get(v)
    val r = s.round + 1
    {
      block: block(v, r),
      content: {
        refs: referred(s.seen, block(v, s.round), r, pick),
        claims: claimsIn(s.seen, r),
        load: s.pending and affords(s.seen, s.committed, block(v, s.round), claimsIn(s.seen, r)),
        ledger: s.applied,
      },
    }
  }

  /// The correct members `vs` each propose in the round after their
  /// last: one in a step of a run, more in a step of a scenario, which
  /// is those members' steps one after another.
  action propose(vs: Set[str], pick: int): bool = all {
    vs.forall(v => mayPropose(v)),
    blocks' = vs.fold(blocks, (made, v) => made.put(proposal(v, pick).block, proposal(v, pick).content)),
    replicas' = vs.fold(replicas, (rs, v) => rs.set(v, {
      ...replicas.get(v),
      round: replicas.get(v).round + 1,
      seen: replicas.get(v).seen.union(Set(proposal(v, pick).block)),
      pending: replicas.get(v).pending and not(proposal(v, pick).content.load),
    })),
    outputs' = outputs,
    ways' = ways,
    left' = left,
  }

  /// The round after the last of which correct member `v` holds a
  /// quorum's blocks.
  def abreast(v: str): int =
    1.to(MaxRound).fold(1, (most, r) =>
      if (authors(replicas.get(v).seen.filter(p => p.round == r)).size() >= Quorum) r + 1 else most
    )

  /// Correct member `v`, which made no block in the rounds the others
  /// went through, starts again abreast of them: its block refers to its
  /// last and carries no commands.
  action rejoin(v: str, pick: int): bool = {
    val s = replicas.get(v)
    val r = abreast(v)
    val made = block(v, r)
    all {
      r > s.round + 1,
      r <= MaxRound,
      blocks' = blocks.put(made, {
        refs: referred(s.seen, block(v, s.round), r, pick),
        claims: claimsIn(s.seen, r),
        load: false,
        ledger: s.applied,
      }),
      replicas' = replicas.set(v, { ...s, round: r, seen: s.seen.union(Set(made)) }),
      outputs' = outputs,
      ways' = ways,
      left' = left,
    }
  }

  /// What correct member `v` holds once it takes in those of `bs` it
  /// may.
  def took(v: str, bs: Set[Block]): Set[Block] =
    taking(replicas.get(v).seen, replicas.get(v).committed, bs)

  /// Whether correct member `v` takes `b` in.
  def takes(v: str, b: Block): bool = acceptable(replicas.get(v).seen, replicas.get(v).committed, b)

  /// The correct members `vs` each take in those of the blocks `bs` they
  /// may, each at least one.
  action take(vs: Set[str], bs: Set[Block]): bool = {
    val made = bs.intersect(blocks.keys())
    all {
      vs.forall(v => took(v, made) != replicas.get(v).seen),
      blocks' = blocks,
      replicas' = vs.fold(replicas, (rs, v) => rs.set(v, { ...replicas.get(v), seen: took(v, made) })),
      outputs' = outputs,
      ways' = ways,
      left' = left,
    }
  }

  /// Correct member `v` takes in the block `b`.
  action receive(v: str, b: Block): bool = all {
    blocks.keys().contains(b),
    takes(v, b),
    take(Set(v), Set(b)),
  }

  /// The slots correct member `v` has decided, up to the first it has
  /// not.
  def decidedBy(v: str): List[Decision] = decidedPrefix(decisions(replicas.get(v).seen).decided)

  /// The ledger `decided` makes: the leader blocks it commits whose
  /// sub-DAG carries commands, in order, one height each. A sub-DAG
  /// without commands changes no state, and is no height.
  def ledgerOf(dag: Set[Block], decided: List[Decision]): List[Block] =
    decided.foldl({ out: List(), done: Set() }, (acc, d) =>
      match d {
        | Commit(b) => {
          val fresh = swept(dag, b, acc.done)
          {
            out: if (fresh.exists(x => blocks.get(x).load)) acc.out.append(b) else acc.out,
            done: acc.done.union(fresh),
          }
        }
        | Skip => acc
        | Undecided => acc
      }
    ).out

  /// A client submits a command to correct member `v`, which holds none.
  action submit(v: str): bool = all {
    left > 0,
    not(replicas.get(v).pending),
    blocks' = blocks,
    replicas' = replicas.set(v, { ...replicas.get(v), pending: true }),
    outputs' = outputs,
    ways' = ways,
    left' = left - 1,
  }

  /// Whether `v`, which last committed a leader block of round `last`,
  /// lost a block with commands once it has committed `done` and a
  /// leader block of round `now`: the block came under the floor and is
  /// not committed, so it never is.
  def sunk(v: str, last: int, now: int, done: Set[Block]): bool =
    replicas.get(v).seen.exists(b => and {
      b.author == v,
      b.round > last - Depth,
      b.round <= now - Depth,
      blocks.get(b).load,
      not(done.contains(b)),
    })

  /// Correct member `v` decides what its DAG commits, gives it and
  /// applies it. The commands of a block of its own that never commits
  /// it holds again, for a later one to carry.
  action commit(v: str): bool = {
    val each = decisions(replicas.get(v).seen)
    val decided = decidedPrefix(each.decided)
    val subdags = subdagsOf(replicas.get(v).seen, decided)
    val done = subdags.foldl(Set(), (every, sub) => every.union(sub))
    val committed = decided.foldl(0, (last, d) => match d {
      | Commit(b) => b.round
      | Skip => last
      | Undecided => last
    })
    all {
      blocks' = blocks,
      replicas' = replicas.set(v, {
        ...replicas.get(v),
        applied: ledgerOf(replicas.get(v).seen, decided),
        done: done,
        committed: committed,
        pending: replicas.get(v).pending or sunk(v, replicas.get(v).committed, committed, done),
      }),
      outputs' = outputs.union(Set({ decided: decided, subdags: subdags })),
      ways' = ways.union(each.ways),
      left' = left,
    }
  }

  /// A faulty member makes the block `b` with any content: correct
  /// members take in none that is not well formed.
  action faultyPropose(b: Block, content: Content): bool = all {
    Faulty.contains(b.author),
    1 <= b.round and b.round <= MaxRound,
    Versions.contains(b.version),
    not(blocks.keys().contains(b)),
    content.refs.subseteq(blocks.keys()),
    wellFormed(b, content),
    blocks' = blocks.put(b, content),
    replicas' = replicas,
    outputs' = outputs,
    ways' = ways,
    left' = left,
  }

  /// A faulty member makes the block `b`, which refers to `past` and
  /// claims nothing.
  action faulty(b: Block, past: Set[Block]): bool = faultyPropose(b, bare(past, NoClaims))

  action correctStep = {
    nondet v = Correct.oneOf()
    val s = replicas.get(v)
    any {
      {
        nondet pick = Versions.oneOf()
        propose(Set(v), pick)
      },
      {
        nondet pick = Versions.oneOf()
        rejoin(v, pick)
      },
      {
        nondet b = blocks.keys().exclude(s.seen).oneOf()
        receive(v, b)
      },
      take(Set(v), blocks.keys()),
      commit(v),
      submit(v),
    }
  }

  /// A faulty member's block: what a correct member would refer to and
  /// claim from all the blocks made but those of `drop`, after either of
  /// its own blocks of the round before or of one of the two before
  /// that, with or without the claims.
  action faultyStep = {
    val made = blocks.keys()
    // The blocks the faulty members may make now, so that the evaluator
    // has few choices to go through that lead nowhere.
    val open = tuples(Faulty, 1.to(MaxRound), Versions)
      .map(t => { author: t._1, round: t._2, version: t._3 })
      .filter(b => not(made.contains(b)) and made.exists(p => p.author == b.author and p.round == b.round - 1))
    nondet b = open.oneOf()
    // After its block of the round before, or of one of the two before
    // that: one that starts again, from under its floor where that is
    // three rounds down.
    nondet back = Set(1, 2, 3).oneOf()
    nondet before = Versions.oneOf()
    nondet pick = Versions.oneOf()
    nondet drop = Replicas.oneOf()
    nondet claiming = Set(true, false).oneOf()
    val own = { author: b.author, round: b.round - back, version: before }
    val dag = made.filter(p => p.author != drop)
    all {
      made.contains(own),
      faultyPropose(b, {
        refs: referred(dag, own, b.round, pick),
        claims: if (claiming) claimsIn(dag, b.round) else NoClaims,
        // With commands where the clients have some, by `pick`, so that
        // the evaluator has no more choices to go through.
        load: Commands > 0 and pick == 1 and back == 1,
        // The ledger a correct member has applied, or one that is none:
        // by `drop`, so that the evaluator has no more choices to go
        // through.
        ledger: if (Correct.contains(drop)) replicas.get(drop).applied else List(b),
      }),
    }
  }

  action step = any {
    correctStep,
    faultyStep,
  }

  // ------------------------------------------------------------------
  // Invariants
  // ------------------------------------------------------------------

  pure def prefix(a: List[t], b: List[t]): bool =
    a.length() <= b.length() and a.indices().forall(i => a[i] == b[i])

  pure def consistent(a: List[t], b: List[t]): bool = prefix(a, b) or prefix(b, a)

  /// Every two outputs, of two members or of one at two times, decide
  /// the slots alike as far as both go.
  val agreement: bool = outputs.forall(a => outputs.forall(b => consistent(a.decided, b.decided)))

  /// And commit the same sub-DAGs, one height each, in the same order.
  val ordered: bool = outputs.forall(a => outputs.forall(b => consistent(a.subdags, b.subdags)))

  /// A leader block that `n - p` members' blocks of the next round vote
  /// for, among all the blocks made, whoever holds them, is what every
  /// output decides of its slot, once it decides it: those blocks alone
  /// show one who holds no more of the DAG that the block is committed,
  /// though no correct member holds them all yet. A faulty member's vote
  /// counts only as a block it made: its word that it voted does not.
  val votesBind: bool =
    blocks.keys().filter(t => supporters(blocks.keys(), t).size() >= FastQuorum).forall(t =>
      outputs.forall(o => o.decided.indices().forall(i =>
        inSlot(t, slotOf(i)) implies (o.decided[i] == Commit(t) or o.decided[i] == Undecided)
      ))
    )

  /// A correct member makes one block a round, well formed.
  val proposesOnce: bool =
    blocks.keys().forall(b => (Correct.contains(b.author) and b.round >= 1) implies and {
      b.version == 0,
      b.round <= replicas.get(b.author).round,
      wellFormed(b, blocks.get(b)),
    })

  /// The blocks correct members hold.
  val kept: Set[Block] = Correct.fold(Set(), (every, v) => every.union(replicas.get(v).seen))

  /// The blocks correct members hold claim no two things of a slot.
  val claimsAgree: bool =
    kept.forall(a => kept.forall(b => 0.to(Ranks - 1).forall(k =>
      (a.round == b.round and claimOf(a, k) != NoClaim and claimOf(b, k) != NoClaim)
        implies claimOf(a, k) == claimOf(b, k)
    )))

  /// A correct member's DAG holds what its blocks refer to that it
  /// needs: above their floors, and no earlier than the last leader
  /// block it committed.
  val closed: bool =
    Correct.forall(v => {
      val s = replicas.get(v)
      s.seen.forall(b => refs(b).filter(p => needed(s.committed, b, p)).subseteq(s.seen))
    })

  /// A certificate is of a ledger the correct members apply: every
  /// ledger a quorum's blocks attest goes as far as each correct member's
  /// does, or the other way.
  val certifiedTrue: bool =
    blocks.keys().map(b => blocks.get(b).ledger).forall(ledger =>
      certified(blocks.keys(), ledger) implies Correct.forall(v => consistent(ledger, replicas.get(v).applied))
    )

  /// No more blocks with commands of an author wait than may, as of any
  /// block a correct member holds, by that member's count. An author
  /// makes a block a round, so with a window longer than the rounds
  /// there are none can wait too many, and no chain is walked to see it.
  val rationed: bool =
    Window > MaxRound or Correct.forall(v => {
      val s = replicas.get(v)
      s.seen.forall(b => refs(b).filter(p => p.author == b.author and p.round == b.round - 1).forall(own =>
        waiting(s.seen, s.committed, own, blocks.get(b).claims).size() + (if (blocks.get(b).load) 1 else 0) <= Window
      ))
    })

  /// Whether no correct member has a step left but a client's: each
  /// holds every block the correct members made, has applied what its
  /// DAG commits, and may not propose.
  val calm: bool = Correct.forall(v => and {
    not(mayPropose(v)),
    blocks.keys().forall(b => not(Correct.contains(b.author)) or replicas.get(v).seen.contains(b)),
    replicas.get(v).applied == ledgerOf(replicas.get(v).seen, decidedBy(v)),
  })

  /// The members come to rest with a certificate: once no correct member
  /// has a step left, with rounds left to propose in, each holds a
  /// certificate of the ledger with every command it holds. The faulty
  /// members need do nothing for it. A member may be left short of a
  /// block of its own that attests the ledger, in a round the others
  /// stopped before, which costs nothing: they hold a certificate
  /// without it.
  val drains: bool =
    (Drains and Correct.forall(v => replicas.get(v).round < MaxRound) and calm) implies Correct.forall(v => served(v))

  /// What the model checker is given: `rationed` walks back from every
  /// block held, which it has not the memory for.
  val sound: bool = and {
    agreement,
    ordered,
    votesBind,
    proposesOnce,
    claimsAgree,
    closed,
    certifiedTrue,
    drains,
  }

  val safety: bool = sound and rationed

  // ------------------------------------------------------------------
  // States worth reaching
  // ------------------------------------------------------------------

  /// Each way of deciding a slot is reached: broken by a run that does.
  val noFastCommit: bool = not(ways.contains(FastCommit))
  val noSlowCommit: bool = not(ways.contains(SlowCommit))
  val noDirectSkip: bool = not(ways.contains(DirectSkip))
  val noClaimedCommit: bool = not(ways.contains(ClaimedCommit))
  val noClaimedSkip: bool = not(ways.contains(ClaimedSkip))
  val noSurvivorCommit: bool = not(ways.contains(SurvivorCommit))
  val noEliminatedSkip: bool = not(ways.contains(EliminatedSkip))
  val noDeferred: bool = not(ways.contains(Deferred))

  /// The parameters are those `Tolerance` derives.
  pure val tolerated: bool = and {
    N >= 1,
    0 <= F and 3 * F + 1 <= N,
    0 <= P and P <= FastP,
  }
}

/// The members lead in turn: the first leads round 1, with the second
/// behind it where a round has two leaders, and so on.
module schedule {
  pure def turns(members: List[str], rounds: int, ranks: int): int -> (int -> str) =
    1.to(rounds).mapBy(r => 0.to(ranks - 1).mapBy(k => members[(r - 1 + k) % members.length()]))

  pure val Four: List[str] = List("n1", "n2", "n3", "n4")
}

/// Four members, n1 faulty: the leader of round 1, whose slot the
/// scenarios are about. One leader a round.
module n4f1 {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    F = 1,
    P = 1,
    MaxRound = 6,
    Ranks = 1,
    Leaders = turns(Four, 6, 1),
    Drains = false,
    Commands = 0,
    Window = 16,
    Depth = 64,
  ).*

  run toleratedTest = assert(tolerated)


  pure val All: Set[str] = Set("n2", "n3", "n4")
  pure val b0: Block = block("n1", 1)
  pure val b1: Block = second("n1", 1)

  /// n1's block of round 1 has the votes of the three correct members,
  /// which the fast path commits it on.
  run theFastPathCommitsTest =
    init
      .then(faulty(b0, at(0, Set("n1"))))
      .then(propose(All, 0))
      .then(take(All, at(1, Replicas)))
      .then(propose(All, 0))
      .then(take(Set("n2"), at(2, Set("n3"))))
      .then(commit("n2"))
      .expect(decidedBy("n2") == List() and ways == Set())
      .then(take(Set("n2"), at(2, Set("n4"))))
      .then(commit("n2"))
      .expect(decidedBy("n2") == List(Commit(b0)) and ways == Set(FastCommit) and safety)

  /// n1 makes no block of round 1: the correct members' blocks of round
  /// 2 vote to skip its slot, those of round 3 claim so, and the slot is
  /// skipped on their claims.
  run aSilentLeadersSlotIsSkippedTest =
    init
      .then(propose(All, 0))
      .then(take(All, at(1, All)))
      .then(propose(All, 0))
      .then(take(All, at(2, All)))
      .expect(decidedBy("n2") == List())
      .then(propose(All, 0))
      .expect(All.forall(v => claimOf(block(v, 3), 0) == CertSkip))
      .then(take(All, at(3, All)))
      .then(commit("n2"))
      .expect(decidedBy("n2") == List(Skip, Commit(block("n2", 2))) and ways == Set(DirectSkip, FastCommit))
      .expect(safety)

  /// The correct members take n1's block of round 1 in after they vote
  /// to skip it, and only two of their blocks of round 2 before they
  /// claim: no block claims. The leader of round 4 sweeps the three
  /// blocks of round 2 that do not vote for it, which eliminate it.
  run aBlockThreeDoNotVoteForIsEliminatedTest =
    init
      .then(faulty(b0, at(0, Set("n1"))))
      .then(propose(All, 0))
      .then(take(All, at(1, All)))
      .then(propose(All, 0))
      .then(faulty(block("n1", 2), Set(b0)))
      .then(take(Set("n2", "n3"), Set(b0).union(at(2, Set("n1", "n2", "n3")))))
      .then(take(Set("n4"), Set(b0).union(at(2, Set("n1", "n2")))))
      .then(propose(All, 0))
      .expect(All.forall(v => claimOf(block(v, 3), 0) == NoClaim))
      .then(take(All, at(2, All).union(at(3, All))))
      .then(propose(All, 0))
      .then(take(All, at(4, All)))
      .then(propose(All, 0))
      .then(take(All, at(5, All)))
      .then(commit("n2"))
      .expect(decidedBy("n2")[0] == Skip and ways.contains(EliminatedSkip) and not(ways.contains(DirectSkip)))
      .expect(safety)

  /// A correct member takes no block in before what it refers to, nor
  /// one with a claim its own DAG does not show.
  run aBlockIsCheckedBeforeItIsTakenInTest = {
    val lie = block("n1", 3)
    val late = second("n1", 3)
    init
      .then(faulty(b0, at(0, Set("n1"))))
      .then(propose(All, 0))
      .then(take(All, at(1, Replicas)))
      .then(propose(All, 0))
      .then(faulty(block("n1", 2), Set(b0)))
      .then(faultyPropose(lie, bare(at(2, Set("n1")), NoClaims.set(0, CertSkip))))
      .then(faulty(late, at(2, Set("n1"))))
      .then(take(Set("n2"), at(2, All)))
      .expect(not(takes("n2", late)))
      .then(take(Set("n2"), at(2, Set("n1"))))
      .expect(takes("n2", late) and not(takes("n2", lie)))
      .expect(safety)
  }

  /// A leader's block refers to blocks of the round before of a quorum:
  /// with fewer, an anchor's history could lack the votes that committed
  /// a block on the fast path.
  run aLeaderSweepsAQuorumTest =
    init
      .expect(not(wellFormed(block("n1", 5), bare(at(4, Set("n1", "n2")), NoClaims))))
      .expect(wellFormed(block("n1", 5), bare(at(4, Set("n1", "n2", "n3")), NoClaims)))

  /// n2 does not hold n1's block of round 1 when it leads round 2, and
  /// commits its own block of round 2 before it can decide n1's slot,
  /// which n3 commits on the fast path: n2's block is no anchor for a
  /// slot of the round before it, whose votes it need not hold.
  run noAnchorBeforeTheVotesTest =
    init
      .then(faulty(b0, at(0, Set("n1"))))
      .then(propose(All, 0))
      .then(take(Set("n3", "n4"), at(1, Replicas)))
      .then(take(Set("n2"), at(1, All)))
      .then(propose(All, 0))
      .then(faulty(block("n1", 2), Set(b0)))
      .then(take(Set("n3"), at(2, Set("n1", "n2"))))
      .then(propose(Set("n3"), 0))
      .then(take(Set("n3"), at(2, Set("n4"))))
      .then(commit("n3"))
      .expect(decidedBy("n3") == List(Commit(b0)))
      .then(take(Set("n2"), Set(b0).union(at(2, Set("n1", "n3"))).union(at(3, Set("n3")))))
      .then(propose(Set("n2"), 0))
      .then(faulty(block("n1", 3), at(2, Set("n1", "n2"))))
      .then(take(Set("n2"), at(3, Set("n1"))))
      .then(commit("n2"))
      .expect(decisions(replicas.get("n2").seen).decided.get(1) == Commit(block("n2", 2)))
      .expect(decidedBy("n2") == List() and safety)

  /// What n3 and n4 hold once n1 has made two blocks of round 1, b0 and
  /// b1, and of round 2 one that votes for each; n3 votes for b0 and n4
  /// for b1, and neither holds n2's block of round 2, nor n1's that
  /// votes for b0, when n4 leads round 4, whose block is committed.
  /// `fork` leads to it.
  run split =
    faulty(second("n1", 2), Set(b1))
      .then(take(Set("n3"), at(2, Set("n4")).union(Set(second("n1", 2)))))
      .then(take(Set("n4"), Set(b0).union(at(2, Set("n3"))).union(Set(second("n1", 2)))))
      .then(propose(Set("n3", "n4"), 0))
      .expect(claimOf(block("n3", 3), 0) == NoClaim and claimOf(block("n4", 3), 0) == NoClaim)
      .then(faulty(block("n1", 3), Set(second("n1", 2))))
      .then(take(Set("n3", "n4"), at(3, Set("n1", "n3", "n4"))))
      .then(propose(Set("n3", "n4"), 0))
      .then(faulty(block("n1", 4), at(3, Set("n1", "n3"))))
      .then(take(Set("n3", "n4"), at(4, Set("n1", "n3", "n4"))))
      .then(propose(Set("n3", "n4"), 0))

  /// n1 makes b0 and b1, which n3 holds both and n2 and n4 one each,
  /// before the correct members propose in rounds 1 and 2.
  run fork =
    init
      .then(faulty(b0, at(0, Set("n1"))))
      .then(faulty(b1, at(0, Set("n1"))))
      .then(propose(All, 0))
      .then(take(All, at(1, All)))
      .then(take(Set("n3"), Set(b0, b1)))

  /// The handover's first run of an equivocating leader. n2 and n3 vote
  /// for b0 and n4 for b1; n1's block that votes for b0 reaches n2
  /// alone, which commits b0 on the fast path. n3 and n4 hold n1's
  /// other block, which votes for b1: b1 has two votes and b0 one, and
  /// the anchor of round 4 leaves the slot to the next, since one
  /// member's block but the leader's own does not vote for either. The
  /// anchor of round 5 sweeps n2's vote, which eliminates b1.
  run anEquivocatingLeadersSlotWaitsForTheVotesTest =
    fork
      .then(take(Set("n2"), Set(b0)))
      .then(take(Set("n4"), Set(b1)))
      .then(propose(All, 0))
      .then(faulty(block("n1", 2), Set(b0)))
      .then(take(Set("n2"), at(2, Set("n1", "n3"))))
      .then(commit("n2"))
      .expect(decidedBy("n2") == List(Commit(b0)) and ways == Set(FastCommit))
      .then(split)
      .then(faulty(block("n1", 5), at(4, Set("n1", "n3", "n4")).union(at(2, Set("n2")))))
      .then(take(Set("n3"), at(2, Set("n2")).union(at(5, Set("n1", "n4")))))
      .then(commit("n3"))
      .expect(decisions(replicas.get("n3").seen).decided.get(3) == Commit(block("n4", 4)))
      .expect(decidedBy("n3") == List() and ways.contains(Deferred) and safety)
      .then(take(Set("n4"), at(2, Set("n2")).union(at(5, Set("n1", "n3")))))
      .then(propose(Set("n3", "n4"), 0))
      .then(faulty(block("n1", 6), at(5, Set("n1"))))
      .then(take(Set("n3"), at(6, Set("n1", "n4"))))
      .then(commit("n3"))
      .expect(decidedBy("n3") == List(
        Commit(b0), Skip, Commit(block("n3", 3)), Commit(block("n4", 4)), Commit(block("n1", 5))
      ))
      .expect(ways.contains(SurvivorCommit) and ways.contains(ClaimedSkip) and safety)

  /// The handover's second run: n2 and n4 vote for b1 and n3 for b0, and
  /// n2 commits b1 on the fast path. n3 and n4 hold the blocks they do
  /// in the first run, so they decide nothing else: neither block is
  /// committed for having more votes, or for being the first.
  run neitherBlockOfAnEquivocatingLeaderIsPickedTest =
    fork
      .then(take(Set("n2", "n4"), Set(b1)))
      .then(propose(Set("n2", "n4"), 1))
      .then(propose(Set("n3"), 0))
      .then(take(Set("n2"), at(2, Set("n4"))))
      .then(split)
      .then(take(Set("n2"), Set(second("n1", 2))))
      .then(commit("n2"))
      .expect(decidedBy("n2") == List(Commit(b1)))
      .then(faulty(block("n1", 5), at(4, Set("n1", "n3", "n4"))))
      .then(take(Set("n3"), at(5, Set("n1", "n4"))))
      .then(commit("n3"))
      .expect(decisions(replicas.get("n3").seen).decided.get(3) == Commit(block("n4", 4)))
      .expect(decidedBy("n3") == List() and ways.contains(Deferred) and safety)

  /// n3 votes for b0 and n4 for b1, and n2 makes no block of round 2: it
  /// starts again in round 3. Its block there comes after its own of
  /// round 1, so it shows that n2 made none of round 2 and votes for
  /// neither. The anchor of round 4 sweeps it: with it, two members but
  /// the leader do not vote for either block, and the slot is skipped.
  /// Without it the slot would wait for a vote that never comes.
  run aMemberThatPassedOverTheRoundVotesForNoBlockOfTheSlotTest =
    fork
      .then(take(Set("n4"), Set(b1)))
      .then(propose(Set("n3", "n4"), 0))
      .expect(refs(block("n3", 2)).contains(b0) and refs(block("n4", 2)).contains(b1))
      .then(faulty(block("n1", 2), Set(b0)))
      .then(take(Set("n2", "n4"), Set(b0, b1)))
      .then(take(All, at(2, Set("n1", "n3", "n4"))))
      .expect(abreast("n2") == 3)
      .then(rejoin("n2", 0))
      .expect(refs(block("n2", 3)) == Set(block("n2", 1)))
      .then(propose(Set("n3", "n4"), 0))
      .then(faulty(block("n1", 3), Set(block("n1", 2))))
      .then(take(All, at(3, Replicas)))
      .then(propose(All, 0))
      .then(take(All, at(4, All)))
      .then(propose(All, 0))
      .then(take(Set("n3"), at(5, All)))
      .then(commit("n3"))
      .expect(opponents(replicas.get("n3").seen, { round: 1, rank: 0 }, b0) == Set("n2", "n4"))
      .expect(decidedBy("n3").length() == 4 and decidedBy("n3")[0] == Skip)
      .expect(ways.contains(EliminatedSkip) and safety)
}

/// n4f1 whose members stop when idle, with two commands to submit.
module n4f1d {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    F = 1,
    P = 1,
    MaxRound = 6,
    Ranks = 1,
    Leaders = turns(Four, 6, 1),
    Drains = true,
    Commands = 2,
    Window = 16,
    Depth = 64,
  ).*

  run toleratedTest = assert(tolerated)

  pure val All: Set[str] = Set("n2", "n3", "n4")

  /// No member proposes before a client submits a command. n2's block of
  /// round 1 carries the one it gets, its block of round 2 leads and the
  /// blocks of round 3 commit that. Those attest the ledger before it:
  /// the members propose once more, in round 4, and stop with a
  /// certificate of the ledger with the command.
  run aShardStopsWithACertificateTest =
    init
      .expect(All.forall(v => idle(v) and not(mayPropose(v))))
      .then(submit("n2"))
      .then(propose(Set("n2"), 0))
      .expect(blocks.get(block("n2", 1)).load)
      .then(take(Set("n3", "n4"), at(1, Set("n2"))))
      .expect(All.forall(v => not(idle(v))))
      .then(propose(Set("n3", "n4"), 0))
      .then(take(All, at(1, All)))
      .then(propose(All, 0))
      .then(take(All, at(2, All)))
      .then(propose(All, 0))
      .then(take(All, at(3, All)))
      .then(commit("n2"))
      .then(commit("n3"))
      .then(commit("n4"))
      .expect(All.forall(v => replicas.get(v).applied == List(block("n2", 2)) and not(idle(v))))
      .then(propose(All, 0))
      .expect(All.forall(v => not(idle(v))))
      .then(take(All, at(4, All)))
      .expect(All.forall(v => idle(v) and not(mayPropose(v))))
      .expect(certified(replicas.get("n2").seen, List(block("n2", 2))) and safety)

  /// n2's command is committed in round 3. n4 applies it after it
  /// proposes in round 4, so its block does not attest the ledger with
  /// it, and holds n2's and n3's blocks and one of the faulty n1 that do:
  /// a certificate. n2 does not hold n1's block. n4 does not stop before
  /// a block of its own attests the ledger, which gives n2 a certificate.
  /// n3 then holds blocks of round 5 and does not stop in round 4: with
  /// its block of round 5, n2 holds a quorum's and proposes the command
  /// it is given next.
  run aMemberStopsAfterItAttestsTest = {
    val ledger = List(block("n2", 2))
    val Two = Set("n2", "n3")
    init
      .then(submit("n2"))
      .then(propose(Set("n2"), 0))
      .then(take(Set("n3", "n4"), at(1, Set("n2"))))
      .then(propose(Set("n3", "n4"), 0))
      .then(take(All, at(1, All)))
      .then(propose(All, 0))
      .then(take(All, at(2, All)))
      .then(propose(All, 0))
      .then(take(All, at(3, All)))
      .then(commit("n2"))
      .then(commit("n3"))
      .then(propose(All, 0))
      .expect(Two.forall(v => blocks.get(block(v, 4)).ledger == ledger) and blocks.get(block("n4", 4)).ledger == List())
      .then(faultyPropose(block("n1", 1), { refs: at(0, Set("n1")), claims: NoClaims, load: false, ledger: ledger }))
      .then(take(All, at(4, All)))
      .then(take(Set("n3", "n4"), at(1, Set("n1"))))
      .then(commit("n4"))
      .expect(certified(replicas.get("n4").seen, ledger) and not(certified(replicas.get("n2").seen, ledger)))
      .expect(idle("n3") and not(idle("n4")) and not(idle("n2")))
      .then(propose(Set("n2", "n4"), 0))
      .then(take(Set("n2"), at(5, Set("n4"))))
      .then(take(Set("n3", "n4"), at(5, Set("n2", "n4"))))
      .expect(idle("n2") and idle("n4") and not(idle("n3")))
      .then(propose(Set("n3"), 0))
      .then(take(Set("n2", "n4"), at(5, Set("n3"))))
      .expect(All.forall(v => idle(v)) and calm and safety)
      .then(submit("n2"))
      .expect(mayPropose("n2"))
  }

  /// The faulty member's blocks attest a ledger that is none: no
  /// certificate of it.
  run noCertificateOfAFaultyMembersLedgerTest =
    init
      .then(faultyPropose(block("n1", 1), {
        refs: at(0, Set("n1")),
        claims: NoClaims,
        load: false,
        ledger: List(block("n1", 1)),
      }))
      .expect(not(certified(blocks.keys(), List(block("n1", 1)))) and safety)
}

/// n4f1 where two blocks with commands of one author may wait, with
/// commands to submit.
module n4f1w {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    F = 1,
    P = 1,
    MaxRound = 6,
    Ranks = 1,
    Leaders = turns(Four, 6, 1),
    Drains = false,
    Commands = 6,
    Window = 2,
    Depth = 64,
  ).*

  run toleratedTest = assert(tolerated)

  pure val All: Set[str] = Set("n2", "n3", "n4")
  def carries(b: Block): bool = blocks.get(b).load

  /// n2 is given a command before each round. Its blocks of rounds 1
  /// and 2 carry one each. Its block of round 3 claims the slot of round
  /// 1 skipped, which sweeps up nothing: it carries none, and n2 holds
  /// the command still. Its block of round 4 claims its own of round 2
  /// committed, which refers to its block of round 1: one waits, and it
  /// carries the command. Its block of round 5 claims n3's of round 3
  /// committed, which refers to its block of round 2, and carries the
  /// next. n4's of round 4 refers to its block of round 3: those of
  /// rounds 4 and 5 wait, and its block of round 6 carries none.
  run aMemberWithCommandsWaitsForTheLeadersTest =
    init
      .then(submit("n2"))
      .then(propose(All, 0))
      .then(take(All, at(1, All)))
      .then(submit("n2"))
      .then(propose(All, 0))
      .then(take(All, at(2, All)))
      .expect(carries(block("n2", 1)) and carries(block("n2", 2)) and not(replicas.get("n2").pending))
      .then(submit("n2"))
      .then(propose(All, 0))
      .then(take(All, at(3, All)))
      .expect(claimOf(block("n2", 3), 0) == CertSkip)
      .expect(not(carries(block("n2", 3))) and replicas.get("n2").pending)
      .then(propose(All, 0))
      .then(take(All, at(4, All)))
      .expect(claimOf(block("n2", 4), 0) == CertCommit(block("n2", 2)))
      .expect(carries(block("n2", 4)) and not(replicas.get("n2").pending))
      .then(submit("n2"))
      .then(propose(All, 0))
      .then(take(All, at(5, All)))
      .expect(carries(block("n2", 5)))
      .then(submit("n2"))
      .then(propose(All, 0))
      .then(take(All, at(6, All)))
      .expect(not(carries(block("n2", 6))) and replicas.get("n2").pending)
      .expect(All.forall(v => replicas.get(v).seen.contains(block("n2", 6))) and safety)

  /// A block of n1 with commands, after `own`, that claims `claims`.
  action laden(b: Block, past: Set[Block], claims: int -> Claim): bool =
    faultyPropose(b, { refs: past, claims: claims, load: true, ledger: List() })

  /// n1's blocks of rounds 1 and 2 carry commands. No member takes in
  /// its block of round 3 with more, which claims nothing; each takes in
  /// the one without. Nor one of round 4 with more that claims nothing:
  /// but the one that claims n2's block of round 2 committed, which
  /// refers to n1's of round 1. After that one, its block of round 5
  /// carries commands and claims nothing: what a block claimed counts
  /// for those after it.
  run aBlockWithCommandsIsRefusedWhileTwoWaitTest = {
    val swept = 0.to(0).mapBy(_ => CertCommit(block("n2", 2)))
    val third = Set(second("n1", 3), block("n3", 3))
    init
      .then(laden(block("n1", 1), Set(block("n1", 0)), NoClaims))
      .then(propose(All, 0))
      .then(take(All, at(1, Replicas)))
      .then(laden(block("n1", 2), Set(block("n1", 1)), NoClaims))
      .then(propose(All, 0))
      .then(take(All, at(2, Replicas)))
      .expect(All.forall(v => replicas.get(v).seen.contains(block("n1", 2))))
      .then(laden(block("n1", 3), Set(block("n1", 2), block("n2", 2)), NoClaims))
      .then(faulty(second("n1", 3), Set(block("n1", 2), block("n2", 2))))
      .then(propose(All, 0))
      .then(take(All, at(3, Replicas).union(Set(second("n1", 3)))))
      .expect(All.forall(v => not(replicas.get(v).seen.contains(block("n1", 3)))))
      .expect(All.forall(v => replicas.get(v).seen.contains(second("n1", 3))))
      .then(laden(block("n1", 4), third, NoClaims))
      .then(faultyPropose(second("n1", 4), bare(third, swept)))
      .then(propose(All, 0))
      .then(take(All, at(4, Replicas).union(Set(second("n1", 4)))))
      .expect(All.forall(v => not(replicas.get(v).seen.contains(block("n1", 4)))))
      .expect(All.forall(v => replicas.get(v).seen.contains(second("n1", 4))))
      .then(laden(block("n1", 5), at(4, All).union(Set(second("n1", 4))), NoClaims))
      .then(take(All, at(5, Replicas)))
      .expect(All.forall(v => replicas.get(v).seen.contains(block("n1", 5))) and safety)
  }

  /// n1 makes two blocks of rounds 1 and 2, all with commands, and the
  /// members take in the second ones first: n2's block of round 2
  /// refers to the second of round 1. Of n1's blocks of round 4 that
  /// claim n2's committed, the members take in the one with commands
  /// after the second ones, of which one is swept up, and not the one
  /// after the first ones, of which two wait.
  run theBlocksBesideThoseSweptUpWaitTest = {
    val swept = 0.to(0).mapBy(_ => CertCommit(block("n2", 2)))
    val third = { author: "n1", round: 3, version: 1 }
    init
      .then(laden(second("n1", 1), Set(block("n1", 0)), NoClaims))
      .then(propose(All, 0))
      .then(take(All, at(1, All).union(Set(second("n1", 1)))))
      .then(laden(block("n1", 1), Set(block("n1", 0)), NoClaims))
      .then(laden(block("n1", 2), Set(block("n1", 1)), NoClaims))
      .then(laden(second("n1", 2), Set(second("n1", 1)), NoClaims))
      .then(propose(All, 1))
      .expect(refs(block("n2", 2)).contains(second("n1", 1)))
      .then(take(All, at(2, Replicas).union(Set(block("n1", 1), second("n1", 2)))))
      .then(faulty(block("n1", 3), Set(block("n1", 2), block("n2", 2))))
      .then(faulty(third, Set(second("n1", 2), block("n2", 2))))
      .then(propose(All, 1))
      .then(take(All, at(3, Replicas).union(Set(third))))
      .then(laden(block("n1", 4), Set(block("n1", 3), block("n3", 3)), swept))
      .then(laden(second("n1", 4), Set(third, block("n3", 3)), swept))
      .then(propose(All, 1))
      .then(take(All, at(4, Replicas).union(Set(second("n1", 4)))))
      .expect(All.forall(v => replicas.get(v).seen.contains(block("n1", 3))))
      .expect(All.forall(v => not(replicas.get(v).seen.contains(block("n1", 4)))))
      .expect(All.forall(v => replicas.get(v).seen.contains(second("n1", 4))) and safety)
  }
}

/// Four correct members with a floor three rounds under a block: n4
/// makes no block for a while, or blocks the others do not hold.
module n4f0g {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set(),
    F = 1,
    P = 1,
    MaxRound = 7,
    Ranks = 1,
    Leaders = turns(Four, 7, 1),
    Drains = false,
    Commands = 2,
    Window = 16,
    Depth = 3,
  ).*

  run toleratedTest = assert(tolerated)

  pure val Three: Set[str] = Set("n1", "n2", "n3")

  /// The three go through round `r`, and all hold their blocks of it.
  action round(r: int): bool =
    propose(Three, 0).then(take(Replicas, at(r, Three)))

  /// n4 makes blocks of rounds 1 and 2 that reach no one, and none of
  /// rounds 3 and 4. It starts again in round 5, abreast of the others:
  /// its block refers to its own of round 2, under the floor, which the
  /// others take it in without once they have committed a leader block
  /// of a later round, and not before. No leader sweeps up a block
  /// under its floor: n1's of round 5 refers to none of n4. n2's of
  /// round 6 refers to n4's of round 5, which the leader after commits.
  run aMemberStartsAgainAbreastOfTheOthersTest =
    init
      .then(propose(Replicas, 0))
      .then(take(Replicas, at(1, Three)))
      .then(propose(Replicas, 0))
      .then(take(Replicas, at(2, Three)))
      .then(round(3))
      .then(round(4))
      .expect(abreast("n4") == 5 and replicas.get("n4").round == 2)
      .then(rejoin("n4", 0))
      .expect(refs(block("n4", 5)) == Set(block("n4", 2)))
      .expect(Three.forall(v => not(takes(v, block("n4", 5)))))
      .then(commit("n1"))
      .then(commit("n2"))
      .then(commit("n3"))
      .expect(Three.forall(v => replicas.get(v).committed == 3 and takes(v, block("n4", 5))))
      .then(propose(Three, 0))
      .expect(authors(refs(block("n1", 5))) == Three)
      .then(take(Replicas, at(5, Replicas)))
      .expect(Three.forall(v => replicas.get(v).seen.contains(block("n4", 5))))
      .expect(Three.forall(v => not(replicas.get(v).seen.contains(block("n4", 2)))))
      .then(propose(Replicas, 0))
      .expect(refs(block("n2", 6)).contains(block("n4", 5)))
      .then(take(Replicas, at(6, Replicas)))
      .then(propose(Replicas, 0))
      .then(take(Replicas, at(7, Replicas)))
      .then(commit("n2"))
      .expect(replicas.get("n2").done.contains(block("n4", 5)) and safety)

  /// n4's blocks of rounds 2 and 3 reach the others after round 4. n1's
  /// block of round 5 sweeps up the one of round 3, which is above its
  /// floor, and so reaches the one of round 2, which is under it: the
  /// sub-DAG n1's block commits takes the first and not the second,
  /// which no later one takes either.
  run aBlockUnderTheFloorIsInNoSubdagTest =
    init
      .then(propose(Replicas, 0))
      .then(take(Replicas, at(1, Replicas)))
      .then(propose(Replicas, 0))
      .then(take(Replicas, at(2, Three)))
      .then(propose(Replicas, 0))
      .then(take(Replicas, at(3, Three)))
      .then(round(4))
      .then(take(Three, Set(block("n4", 2), block("n4", 3))))
      .then(propose(Three, 0))
      .expect(refs(block("n1", 5)).contains(block("n4", 3)))
      .then(take(Replicas, at(5, Three)))
      .then(round(6))
      .then(round(7))
      .then(commit("n2"))
      .expect(replicas.get("n2").done.contains(block("n1", 5)))
      .expect(replicas.get("n2").done.contains(block("n4", 3)))
      .expect(not(replicas.get("n2").done.contains(block("n4", 2))) and safety)

  /// A block that does not come after its author's of the round before
  /// carries no commands, and a block refers to none of another member
  /// under its floor.
  run noBlockStartsAgainWithCommandsTest = {
    val again = { refs: Set(block("n4", 2)), claims: NoClaims, load: true, ledger: List() }
    val deep = Set(block("n1", 4), block("n2", 4), block("n3", 4), block("n4", 2))
    all {
      assert(wellFormed(block("n4", 5), { ...again, load: false })),
      assert(not(wellFormed(block("n4", 5), again))),
      assert(wellFormed(block("n1", 5), bare(deep.exclude(Set(block("n4", 2))), NoClaims))),
      assert(not(wellFormed(block("n1", 5), bare(deep, NoClaims)))),
    }
  }
}

/// Four correct members whose blocks have their floors two rounds under
/// them, of whose blocks with commands one may wait: what a member lets
/// go once it has committed.
module n4f0p {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set(),
    F = 1,
    P = 1,
    MaxRound = 8,
    Ranks = 1,
    Leaders = turns(Four, 8, 1),
    Drains = false,
    Commands = 3,
    Window = 1,
    Depth = 2,
  ).*

  run toleratedTest = assert(tolerated)

  pure val Three: Set[str] = Set("n1", "n2", "n3")

  /// The three go through round `r`, and all hold their blocks of it.
  action round(r: int): bool =
    propose(Three, 0).then(take(Replicas, at(r, Three)))

  /// n4 makes blocks of rounds 1 to 3 that reach no one. A member that
  /// has committed nothing takes the one of round 3 in after those
  /// before it only. Once n1 has committed the leader block of round 6,
  /// it keeps no blocks of rounds 1 and 2, two floors under: it takes
  /// n4's of those rounds in no more, and the one of round 3 without
  /// them.
  run aMemberKeepsNoBlocksTwoFloorsUnderWhatItCommittedTest =
    init
      .then(propose(Replicas, 0))
      .then(take(Replicas, at(1, Three)))
      .then(propose(Replicas, 0))
      .then(take(Replicas, at(2, Three)))
      .then(propose(Replicas, 0))
      .then(take(Replicas, at(3, Three)))
      .then(round(4))
      .then(round(5))
      .then(round(6))
      .then(round(7))
      .expect(takes("n1", block("n4", 1)) and not(takes("n1", block("n4", 3))))
      .then(commit("n1"))
      .expect(replicas.get("n1").committed == 6 and gone(6) == 2)
      .expect(not(takes("n1", block("n4", 1))) and not(takes("n1", block("n4", 2))))
      .expect(takes("n1", block("n4", 3)))
      .then(take(Set("n1"), Set(block("n4", 3))))
      .expect(not(replicas.get("n1").seen.contains(block("n4", 2))) and safety)

  /// n4's block of round 1 carries a command and reaches no leader. One
  /// block with commands may wait, so its block of round 2 carries
  /// none. The one of round 3 does: the block of round 1 is under its
  /// floor, where no leader block will commit it, and waits no more. The
  /// others take the three in.
  run aCommandUnderTheFloorWaitsNoMoreTest =
    init
      .then(submit("n4"))
      .then(propose(Replicas, 0))
      .expect(blocks.get(block("n4", 1)).load)
      .then(take(Replicas, at(1, Three)))
      .then(submit("n4"))
      .then(propose(Replicas, 0))
      .expect(not(blocks.get(block("n4", 2)).load) and replicas.get("n4").pending)
      .then(take(Replicas, at(2, Three)))
      .then(propose(Replicas, 0))
      .expect(blocks.get(block("n4", 3)).load and not(replicas.get("n4").pending))
      .then(take(Three, at(1, Set("n4")).union(at(2, Set("n4"))).union(at(3, Replicas))))
      .expect(Three.forall(v => replicas.get(v).seen.contains(block("n4", 3))) and safety)

  /// n4's block of round 1 carries a command and reaches no one. Once n4
  /// has committed the leader block of round 6 it holds the command
  /// again: the block is under the floor. It starts again abreast of the
  /// others with a block that carries none, and holds the command still.
  run aCommandUnderTheFloorIsHeldAgainTest =
    init
      .then(submit("n4"))
      .then(propose(Replicas, 0))
      .expect(blocks.get(block("n4", 1)).load and not(replicas.get("n4").pending))
      .then(take(Replicas, at(1, Three)))
      .then(round(2))
      .then(round(3))
      .then(round(4))
      .then(round(5))
      .then(round(6))
      .then(round(7))
      .expect(not(replicas.get("n4").pending))
      .then(commit("n4"))
      .expect(replicas.get("n4").committed == 6 and replicas.get("n4").pending)
      .then(rejoin("n4", 0))
      .expect(not(blocks.get(block("n4", 8)).load) and replicas.get("n4").pending and safety)
}

/// n4f0g with a faulty member, n1, and leaders that make the scenario
/// short: n1 leads rounds 1 and 6, n2 round 2, n3 rounds 5 and 7, and n4
/// rounds 3 and 4.
module n4f1g {
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    F = 1,
    P = 1,
    MaxRound = 7,
    Ranks = 1,
    Leaders = Map(
      1 -> Map(0 -> "n1"),
      2 -> Map(0 -> "n2"),
      3 -> Map(0 -> "n4"),
      4 -> Map(0 -> "n4"),
      5 -> Map(0 -> "n3"),
      6 -> Map(0 -> "n1"),
      7 -> Map(0 -> "n3"),
    ),
    Drains = false,
    Commands = 0,
    Window = 16,
    Depth = 3,
  ).*

  run toleratedTest = assert(tolerated)

  pure val b0: Block = block("n1", 1)
  pure val other: Block = second("n1", 2)
  pure val anchor: Block = block("n1", 6)

  /// A member that has committed nothing takes a block in with its
  /// author's last, however far under the floor that is: the block may
  /// be all that leads a later leader block to a vote.
  ///
  /// n1's block of round 1 has three votes: n1's own, n3's and n4's. n3
  /// holds them and commits it. n4 makes no block of rounds 3 and 4, and
  /// starts again in round 5, with a block that refers to its vote, of
  /// round 2 and under the floor. n1 goes on from another block of round
  /// 2, which does not vote, and n2 never voted: n1's block of round 6
  /// refers to theirs of round 5 and to n4's, and reaches a vote through
  /// n4's alone. n2 decides the slot of round 1 by it. Were n2 to take
  /// n4's block of round 5 in without the one of round 2, n1's block of
  /// round 6 would reach no block of the slot there, and n2 would skip
  /// what n3 committed.
  run aBlockIsTakenInWithItsAuthorsLastUntilALaterLeaderCommitsTest =
    init
      .then(faulty(b0, at(0, Set("n1"))))
      .then(propose(Correct, 0))
      .then(take(Set("n3", "n4"), at(1, Replicas)))
      .then(take(Set("n2"), at(1, Set("n3", "n4"))))
      .then(propose(Correct, 0))
      .expect(not(refs(block("n2", 2)).contains(b0)) and refs(block("n4", 2)).contains(b0))
      .then(faulty(block("n1", 2), Set(b0)))
      .then(faulty(other, at(0, Set("n1"))))
      .then(take(Set("n3"), Set(block("n1", 2), block("n2", 2))))
      .then(take(Set("n2"), Set(b0, block("n3", 2), other)))
      .then(propose(Set("n2", "n3"), 0))
      .then(faulty(block("n1", 3), Set(other)))
      .then(take(Set("n2"), Set(block("n3", 3), block("n1", 3))))
      .then(take(Set("n3"), Set(other, block("n1", 3), block("n2", 3))))
      .then(propose(Set("n2", "n3"), 0))
      .then(faulty(block("n1", 4), Set(block("n1", 3))))
      .then(take(Set("n2"), Set(block("n3", 4), block("n1", 4))))
      .then(take(Set("n3"), Set(block("n4", 2))))
      .then(commit("n3"))
      .expect(decidedBy("n3") == List(Commit(b0)) and ways == Set(FastCommit))
      .then(take(Set("n4"), blocks.keys()))
      .expect(abreast("n4") == 5 and replicas.get("n4").round == 2)
      .then(rejoin("n4", 0))
      .expect(refs(block("n4", 5)) == Set(block("n4", 2)))
      .then(propose(Set("n2"), 0))
      .then(faulty(block("n1", 5), Set(block("n1", 4))))
      .then(take(Set("n2"), Set(block("n1", 5))))
      .expect(replicas.get("n2").committed == 0 and not(takes("n2", block("n4", 5))))
      .then(take(Set("n2"), Set(block("n4", 2), block("n4", 5))))
      .then(take(Set("n4"), Set(block("n1", 5), block("n2", 5))))
      .then(faultyPropose(anchor, bare(at(5, Set("n1", "n2", "n4")), NoClaims.set(0, CertSkip))))
      .then(propose(Set("n2", "n4"), 0))
      .then(take(Set("n2"), Set(anchor, block("n4", 6))))
      .then(take(Set("n4"), Set(anchor, block("n2", 6))))
      .then(propose(Set("n2", "n4"), 0))
      .then(faultyPropose(block("n1", 7), bare(Set(anchor), NoClaims.set(0, CertSkip))))
      .then(take(Set("n2"), Set(block("n4", 7), block("n1", 7))))
      .then(commit("n2"))
      .expect(decidedBy("n2")[0] == Commit(b0) and decidedBy("n2")[5] == Commit(anchor))
      .expect(ways.contains(SurvivorCommit) and safety)
}

/// n4f1 without faults: every run is of correct members.
module n4f0 {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set(),
    F = 1,
    P = 1,
    MaxRound = 6,
    Ranks = 1,
    Leaders = turns(Four, 6, 1),
    Drains = false,
    Commands = 0,
    Window = 16,
    Depth = 64,
  ).*

  run toleratedTest = assert(tolerated)
}

/// n4f1 with two leaders a round.
module n4f1k2 {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    F = 1,
    P = 1,
    MaxRound = 5,
    Ranks = 2,
    Leaders = turns(Four, 5, 2),
    Drains = false,
    Commands = 0,
    Window = 16,
    Depth = 64,
  ).*

  run toleratedTest = assert(tolerated)
}

/// Four members, n4 faulty: one that votes on the slot of round 1, and
/// leads round 4.
module n4f1v {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n4"),
    F = 1,
    P = 1,
    MaxRound = 6,
    Ranks = 1,
    Leaders = turns(Four, 6, 1),
    Drains = false,
    Commands = 0,
    Window = 16,
    Depth = 64,
  ).*

  run toleratedTest = assert(tolerated)

  /// The handover's run of an equivocating voter. n1's block b of round
  /// 1 has the votes of n1, n2 and of one of n4's two blocks of round 2,
  /// which n2 commits it on, on the fast path. n1 and n3 hold n4's other
  /// block, which like n3's votes to skip: two votes each way. That is
  /// no quorum to claim the slot skipped on, and the two blocks that do
  /// not vote for b do not eliminate it: the anchor of round 4 commits
  /// it.
  run anEquivocatingVotersSkipEliminatesNothingTest = {
    val b = block("n1", 1)
    val Two = Set("n1", "n3")
    init
      .then(propose(Set("n1", "n2", "n3"), 0))
      .then(faulty(block("n4", 1), at(0, Set("n4"))))
      .then(take(Set("n1", "n2"), at(1, Replicas)))
      .then(take(Set("n3"), at(1, Set("n2", "n4"))))
      .then(propose(Set("n1", "n2", "n3"), 0))
      .then(faulty(block("n4", 2), at(1, Set("n4", "n1"))))
      .then(faulty(second("n4", 2), at(1, Set("n4"))))
      .then(take(Set("n2"), at(2, Set("n1", "n4"))))
      .then(commit("n2"))
      .expect(decidedBy("n2") == List(Commit(b)) and ways == Set(FastCommit))
      .then(take(Two, Set(b, second("n4", 2)).union(at(2, Set("n1", "n2", "n3")))))
      .then(propose(Two, 0))
      .expect(Two.forall(v => claimOf(block(v, 3), 0) == NoClaim))
      .then(faulty(block("n4", 3), Set(second("n4", 2), block("n2", 2))))
      .then(take(Two, at(3, Set("n1", "n3", "n4"))))
      .then(propose(Two, 0))
      .then(faulty(block("n4", 4), at(3, Set("n1", "n3", "n4"))))
      .then(take(Two, at(4, Set("n1", "n3", "n4"))))
      .then(propose(Two, 0))
      .then(faulty(block("n4", 5), at(4, Set("n4"))))
      .then(take(Set("n3"), at(5, Set("n1", "n4"))))
      .then(commit("n3"))
      .expect(decidedBy("n3") == List(
        Commit(b), Commit(block("n2", 2)), Commit(block("n3", 3)), Commit(block("n4", 4))
      ))
      .expect(ways.contains(SurvivorCommit) and safety)
  }

  /// n1's block t of round 1 has n1's vote and that of one of n4's two
  /// blocks of round 2; n2 and n3 hold it too late to vote for it. n4's
  /// block of round 4 sweeps n1's vote, n4's and n2's block: one block
  /// that does not vote for t, which commits it. n3 holds n4's other
  /// block, which with n2's and its own is a quorum to claim the slot
  /// skipped on, and n1's block of round 5 has n3's claim in its history.
  /// n3 holds two votes for n4's block of round 4 and three for n1's of
  /// round 5: it does not decide the slot by the later anchor while the
  /// earlier one is undecided, which n2 commits t by.
  run noAnchorPastAnUndecidedOneTest = {
    val t = block("n1", 1)
    val All = Set("n1", "n2", "n3")
    val skip = second("n4", 2)
    init
      .then(propose(All, 0))
      .then(faulty(block("n4", 1), at(0, Set("n4"))))
      .then(take(Set("n1"), at(1, Set("n2", "n3", "n4"))))
      .then(take(Set("n2"), at(1, Set("n3", "n4"))))
      .then(take(Set("n3"), at(1, Set("n2", "n4"))))
      .then(propose(All, 0))
      .then(faulty(block("n4", 2), at(1, Set("n4", "n1"))))
      .then(faulty(skip, at(1, Set("n4"))))
      .then(take(Set("n1", "n2"), Set(t).union(at(2, Set("n1", "n2", "n4")))))
      .then(take(Set("n3"), Set(skip).union(at(2, Set("n2")))))
      .then(propose(All, 0))
      .expect(claimOf(block("n3", 3), 0) == CertSkip)
      .expect(claimOf(block("n1", 3), 0) == NoClaim and claimOf(block("n2", 3), 0) == NoClaim)
      .then(faulty(block("n4", 3), at(2, Set("n4", "n2"))))
      .then(take(Set("n1", "n2"), at(3, Set("n1", "n2", "n4"))))
      .then(propose(Set("n1", "n2"), 0))
      .then(faulty(block("n4", 4), at(3, Set("n1", "n2", "n4"))))
      .then(take(Set("n3"), Set(t).union(at(2, Set("n1"))).union(at(3, Set("n1", "n2")))))
      .then(propose(Set("n3"), 0))
      .then(take(Set("n1", "n2"), at(4, Set("n1", "n2", "n4"))))
      .then(take(Set("n1"), Set(skip).union(at(2, Set("n3"))).union(at(3, Set("n3"))).union(at(4, Set("n3")))))
      .then(take(Set("n3"), at(4, Set("n1", "n2"))))
      .then(propose(All, 0))
      .then(faulty(block("n4", 5), at(4, Set("n4"))))
      .then(take(Set("n1"), at(5, Set("n2", "n3"))))
      .then(take(Set("n2"), Set(skip).union(at(2, Set("n3"))).union(at(3, Set("n3"))).union(at(4, Set("n3")))
        .union(at(5, Set("n1", "n3")))))
      .then(take(Set("n3"), at(2, Set("n4")).union(at(3, Set("n4"))).union(at(4, Set("n4")))
        .union(at(5, Set("n1", "n2")))))
      .then(propose(All, 0))
      .then(take(Set("n3"), at(6, Set("n1", "n2"))))
      .then(commit("n3"))
      .expect(decisions(replicas.get("n3").seen).decided.get(3) == Undecided)
      .expect(decisions(replicas.get("n3").seen).decided.get(4) == Commit(block("n1", 5)))
      .expect(decidedBy("n3") == List())
      .then(take(Set("n2"), at(5, Set("n4"))))
      .then(commit("n2"))
      .expect(decidedBy("n2") == List(Commit(t), Commit(block("n2", 2))) and safety)
  }
}

/// n4f1v with a fast path that does without no vote: three votes are a
/// quorum and no fast quorum, so a block is committed on claims.
module n4f1p0 {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n4"),
    F = 1,
    P = 0,
    MaxRound = 5,
    Ranks = 1,
    Leaders = turns(Four, 5, 1),
    Drains = false,
    Commands = 0,
    Window = 16,
    Depth = 64,
  ).*

  run toleratedTest = assert(tolerated)

  pure val All: Set[str] = Set("n1", "n2", "n3")
  pure val b: Block = block("n1", 1)

  /// n4 says nothing after round 1: n1's block of round 1 has three
  /// votes, which each correct member's block of round 3 claims, and is
  /// committed on the three claims.
  run aQuorumsClaimsCommitTest =
    init
      .then(propose(All, 0))
      .then(faulty(block("n4", 1), at(0, Set("n4"))))
      .then(take(All, at(1, Replicas)))
      .then(propose(All, 0))
      .then(take(All, at(2, All)))
      .then(commit("n2"))
      .expect(decidedBy("n2") == List())
      .then(propose(All, 0))
      .expect(All.forall(v => claimOf(block(v, 3), 0) == CertCommit(b)))
      .then(take(All, at(3, All)))
      .then(commit("n2"))
      .expect(decidedBy("n2")[0] == Commit(b) and ways == Set(SlowCommit) and safety)

  /// n2 and n3 hold two votes for n1's block of round 1 when they
  /// propose in round 3, and n1 three: its block alone claims the block
  /// committed. The anchor of round 4 has that claim in its history,
  /// and commits the block.
  run anAnchorCommitsOnOneClaimTest =
    init
      .then(propose(All, 0))
      .then(faulty(block("n4", 1), at(0, Set("n4"))))
      .then(take(All, at(1, Replicas)))
      .then(propose(All, 0))
      .then(faulty(block("n4", 2), at(1, Set("n4"))))
      .then(take(Set("n1"), at(2, Set("n2", "n3"))))
      .then(take(Set("n2"), at(2, Set("n3", "n4"))))
      .then(take(Set("n3"), at(2, Set("n2", "n4"))))
      .then(propose(All, 0))
      .expect(claimOf(block("n1", 3), 0) == CertCommit(b))
      .expect(claimOf(block("n2", 3), 0) == NoClaim and claimOf(block("n3", 3), 0) == NoClaim)
      .then(faulty(block("n4", 3), at(2, Set("n4", "n2"))))
      .then(take(All, at(2, Replicas).union(at(3, Replicas))))
      .then(propose(All, 0))
      .then(faulty(block("n4", 4), at(3, Replicas)))
      .then(take(All, at(4, Replicas)))
      .then(propose(All, 0))
      .then(faulty(block("n4", 5), at(4, Set("n4"))))
      .then(take(Set("n2"), at(5, Replicas)))
      .then(commit("n2"))
      .expect(decidedBy("n2")[0] == Commit(b) and ways.contains(ClaimedCommit) and not(ways.contains(SlowCommit)))
      .expect(safety)
}

/// Six members, n6 faulty: a quorum is five, more than two thirds.
module n6f1 {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4", "n5", "n6"),
    Faulty = Set("n6"),
    F = 1,
    P = 1,
    MaxRound = 4,
    Ranks = 1,
    Leaders = turns(List("n1", "n2", "n3", "n4", "n5", "n6"), 4, 1),
    Drains = false,
    Commands = 0,
    Window = 16,
    Depth = 64,
  ).*

  run toleratedTest = assert(tolerated)


  /// Three members' blocks vote for n1's block of round 1 and three's
  /// to skip it: no claim on either, where quorums of `2f + 1` would
  /// claim both.
  run threeOfSixClaimNothingTest = {
    val Voters = Set("n1", "n2", "n3")
    val Others = Set("n4", "n5")
    init
      .then(propose(Voters.union(Others), 0))
      .then(faulty(block("n6", 1), at(0, Set("n6"))))
      .then(take(Voters, at(1, Replicas)))
      .then(take(Others, at(1, Replicas.exclude(Set("n1")))))
      .then(propose(Voters.union(Others), 0))
      .then(faulty(block("n6", 2), at(1, Set("n6"))))
      .then(take(Set("n2"), at(2, Replicas)))
      .then(propose(Set("n2"), 0))
      .expect(claimOf(block("n2", 3), 0) == NoClaim and safety)
  }
}

/// Seven members, two faulty: a quorum is five, and the fast path does
/// without one vote of seven.
module n7f2 {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4", "n5", "n6", "n7"),
    Faulty = Set("n6", "n7"),
    F = 2,
    P = 1,
    MaxRound = 4,
    Ranks = 1,
    Leaders = turns(List("n1", "n2", "n3", "n4", "n5", "n6", "n7"), 4, 1),
    Drains = false,
    Commands = 0,
    Window = 16,
    Depth = 64,
  ).*

  run toleratedTest = assert(tolerated)


  /// Four members' blocks vote to skip n1's block of round 1, as many
  /// as eliminate a block and one fewer than a quorum: no claim that the
  /// slot is skipped, which with a claim on the other three and two
  /// faulty members' votes that it is committed would both hold.
  run fourOfSevenClaimNoSkipTest = {
    val Voters = Set("n1", "n2", "n3")
    val Others = Set("n4", "n5")
    val Liars = Set("n6", "n7")
    init
      .then(propose(Voters.union(Others), 0))
      .then(faulty(block("n6", 1), at(0, Set("n6"))))
      .then(faulty(block("n7", 1), at(0, Set("n7"))))
      .then(take(Voters, at(1, Replicas)))
      .then(take(Others, at(1, Replicas.exclude(Set("n1")))))
      .then(propose(Voters.union(Others), 0))
      .then(faulty(block("n6", 2), at(1, Set("n6"))))
      .then(faulty(block("n7", 2), at(1, Set("n7"))))
      .then(take(Set("n2"), at(2, Replicas)))
      .expect(skippers(replicas.get("n2").seen, { round: 1, rank: 0 }) == Others.union(Liars))
      .then(propose(Set("n2"), 0))
      .expect(claimOf(block("n2", 3), 0) == NoClaim and safety)
  }
}

/// Nine members, two faulty: the fast path does without two votes.
module n9f2 {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4", "n5", "n6", "n7", "n8", "n9"),
    Faulty = Set("n8", "n9"),
    F = 2,
    P = 2,
    MaxRound = 3,
    Ranks = 1,
    Leaders = turns(List("n1", "n2", "n3", "n4", "n5", "n6", "n7", "n8", "n9"), 3, 1),
    Drains = false,
    Commands = 0,
    Window = 16,
    Depth = 64,
  ).*

  run toleratedTest = assert(tolerated)

}

/// n4f1 with two faulty members, more than it tolerates: each of two
/// correct members commits another block of a slot, which shows `safety`
/// needs the bound on the faults.
module n4f2 {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1", "n4"),
    F = 1,
    P = 1,
    MaxRound = 2,
    Ranks = 1,
    Leaders = turns(Four, 2, 1),
    Drains = false,
    Commands = 0,
    Window = 16,
    Depth = 64,
  ).*

  run twoFaultsBreakSafetyTest = {
    val b0 = block("n1", 1)
    val b1 = second("n1", 1)
    init
      .then(faulty(b0, at(0, Set("n1"))))
      .then(faulty(b1, at(0, Set("n1"))))
      .then(faulty(block("n4", 1), at(0, Set("n4"))))
      .then(propose(Set("n2", "n3"), 0))
      .then(take(Set("n2"), Set(b0).union(at(1, Set("n3", "n4")))))
      .then(take(Set("n3"), Set(b1).union(at(1, Set("n2", "n4")))))
      .then(propose(Set("n2", "n3"), 0))
      .then(faulty(block("n1", 2), Set(b0)))
      .then(faulty(second("n1", 2), Set(b1)))
      .then(faulty(block("n4", 2), Set(b0, block("n4", 1))))
      .then(faulty(second("n4", 2), Set(b1, block("n4", 1))))
      .then(take(Set("n2"), at(2, Set("n1", "n4"))))
      .then(take(Set("n3"), Set(second("n1", 2), second("n4", 2))))
      .then(commit("n2"))
      .then(commit("n3"))
      .expect(decidedBy("n2") == List(Commit(b0)) and decidedBy("n3") == List(Commit(b1)) and not(safety) and not(votesBind))
  }
}

/// n4f1 with a fast path that does without two votes, more than four
/// members allow (`FastP` is 1): two blocks of a slot are committed on
/// it, which shows `safety` needs the bound on `P`.
module n4f1p2 {
  import schedule.*
  import dag(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Faulty = Set("n1"),
    F = 1,
    P = 2,
    MaxRound = 2,
    Ranks = 1,
    Leaders = turns(Four, 2, 1),
    Drains = false,
    Commands = 0,
    Window = 16,
    Depth = 64,
  ).*

  run tooLargeAPBreaksSafetyTest = {
    val b0 = block("n1", 1)
    val b1 = second("n1", 1)
    init
      .expect(not(tolerated))
      .then(faulty(b0, at(0, Set("n1"))))
      .then(faulty(b1, at(0, Set("n1"))))
      .then(propose(Set("n2", "n3", "n4"), 0))
      .then(take(Set("n2"), Set(b0).union(at(1, Set("n3", "n4")))))
      .then(take(Set("n3"), Set(b1).union(at(1, Set("n2", "n4")))))
      .then(propose(Set("n2", "n3"), 0))
      .then(faulty(block("n1", 2), Set(b0)))
      .then(faulty(second("n1", 2), Set(b1)))
      .then(take(Set("n2"), at(2, Set("n1"))))
      .then(take(Set("n3"), Set(second("n1", 2))))
      .then(commit("n2"))
      .then(commit("n3"))
      .expect(decidedBy("n2") == List(Commit(b0)) and decidedBy("n3") == List(Commit(b1)) and not(safety) and not(votesBind))
  }
}
