// -*- mode: Bluespec; -*-

/// The CFT consensus `oleaph-raft` runs shards on: Raft, with a
/// leader that sends entries to its followers before its own disk holds
/// them, and a leader and followers that sync their logs on a thread of
/// their own and count only what their disks hold.
///
/// The model is at the level of the protocol, not of the bytes:
///
/// - Every replica follows the protocol; replicas only stop (crash) and
///   come back. A crash keeps what the replica's disk holds and loses the
///   rest: the entries it appended but had not synced, and every volatile
///   field.
/// - The term and the vote are on disk before any message that depends on
///   them leaves: the code syncs them before it answers.
/// - A replica's log in memory (`log`) and on disk (`disk`) are apart. A
///   sync (`sync`) makes the disk what the log is then, at once: the
///   write-ahead log cuts a torn tail back to its last synced batch, so a
///   crash leaves some synced state, never a mix.
/// - A follower acknowledges only a prefix that its disk holds and that it
///   has from the leader of its term (`acknowledged`), and a leader counts
///   its own log only as far as its disk holds it (`durable`). An entry is
///   committed once a quorum's disks hold it.
/// - A replica may keep its log loose (`loosen`, `tighten`), as a
///   space kept in memory does: it syncs only now and then, a follower
///   acknowledges what its log holds in memory, and a leader counts its
///   whole log. An entry is then committed once a quorum's memories hold
///   it. Only a change of members, and what follows it, counts once the disk
///   holds the change, which is synced at once: others act on it (`firm`).
///   A loose replica that crashes may have lost entries it
///   acknowledged: it comes back forgetful, and it neither votes nor
///   stands until a leader's append brings its log up to the leader's
///   commit. Only when every voter forgot does one stand anyway, the most
///   up to date of them, with every voter's vote (`revive`): what none of
///   them holds is lost then, as a power cut of a whole shard kept in
///   memory loses the last moments.
/// - A replica's disk may lose entries it held (`damage`), which the write-ahead
///   log tells from a torn tail. It keeps its term, its vote and its
///   incarnation, which it writes twice. It comes back with what is left,
///   `Damaged`, and neither votes nor stands, as if it forgot. A revival
///   takes voters that are not damaged in every quorum, so that entries
///   that only damaged disks held are never given up without a word: the
///   shard waits instead. It is `Whole` again once its disk, not only its
///   memory, holds the leader's log.
/// - A replica's disk may lose everything (`wipe`), and the replica cannot
///   tell: it is as one that never held anything, `Empty`. So every
///   replica that finds nothing on its disk counts as one that lost
///   everything. Its vote counts for nothing, as it may have cast it in
///   that term, and nothing it acknowledges counts: a leader that the
///   others left behind could commit with it otherwise. It becomes `Whole`
///   as a damaged one does, but only a leader may bring that about whose log
///   some of every quorum, other than itself, hold up to an entry that the
///   leader appended once it heard of it (`vouched`): none of those votes for
///   a candidate of a later term that the replica voted for and forgot.
///   The same goes for the leader that a revival makes (`affirmed`): being
///   elected puts nothing on its disk, and gives it no lost vote back.
/// - What a replica asked for, or was asked, before its disk lost something
///   counts for nothing after: a request for votes names the candidate's
///   incarnation, which the answer repeats and the voter keeps with its
///   vote, and one for a revival names that of every voter.
/// - What has no leader yet has to start from empty replicas. The one
///   that founds the shard is `Founding`: an empty replica may vote for it,
///   and is `Whole` from then on, with an empty log. It sends nothing as
///   the leader until its own disk holds the first entry of its term: while
///   it founds, no other replica acknowledged anything.
/// - The network is a pool of every message ever sent. Any replica may
///   read any of them, at any time, in any order, or never: delays,
///   reordering, duplication and loss.
/// - A leader sends any part of its log, from any index (`sendPiece`),
///   which covers every choice of the code's next index and of how much it
///   sends at once, and says whether the part runs to the end. Refusals are
///   left out: they only tell a leader to send from further back, which it
///   may do anyway.
/// - A shard starts with one replica, which founds it (`found`): it
///   appends the first change of members, of term 0, which names the
///   voters. Or the replica starts from a seed (`seed`), as a store sows
///   a shard's first state: a snapshot whose last entry is that change,
///   committed and on its disk before it starts. Every other replica
///   starts empty, a member of nothing, and stands for nothing until a
///   leader sent it a change that names it.
/// - Membership changes by joint consensus. A change is an entry of the
///   log, and a replica takes the members its log's last change names at
///   once, committed or not. The leader goes from the members `old` to
///   `new` through a joint entry, under which a decision takes a majority
///   of both, and appends the entry of `new` alone once the joint one is
///   committed (`leave`). It starts a change only when its last one is
///   committed and it has committed an entry of its own term. A leader
///   that the committed members leave out steps down (`retire`).
///   Learners take the log and vote for nobody.
/// - A replica the members leave out may drop its log (`receiveDismiss`),
///   which frees its disk. It asks whether it is left out (`inquire`), and
///   a leader whose last change is committed says so. It keeps its term, its
///   vote and where its log ended (`ended`): without them it would grant its
///   vote to a member that never heard of the change, and the old voters
///   could elect a leader that lacks what is committed since. Dropping the
///   log starts a new incarnation, the one the leader named: what the
///   replica acknowledged before counts for nothing if it joins again, and
///   an answer that comes after it joined again drops nothing.
/// - A replica that joins again without having heard that it was left out
///   drops its log as well, before it takes the change that brings it back
///   (`receiveAppend`), and starts from the snapshot or the log of the
///   leader: what its own old snapshot needs may be gone (`specs/disuse`).
///   It keeps which change it did so for (`left`), as the leader's log may
///   name that again. To tell, it puts no snapshot in place of a change
///   that left it out (`compact`).
/// - A replica asks for votes only once a quorum would vote for it
///   (pre-vote), so a replica cut off from the others does not push the
///   term up for everyone when it comes back. A follower votes for nobody
///   and answers no pre-vote until it stops waiting for its leader itself
///   (`timeout`): a quorum that heard from a leader elects no other until
///   each of them waited its patience, which is what lets a leader read on
///   a lease. A follower that comes back from a crash waits too.
/// - Time is one clock that every replica reads (`now`, which `pass`
///   moves on). A follower waits at least `Patience` after it last heard
///   from its leader, or came back. A leader stamps each append with the
///   time, a follower echoes the latest stamp it took, and the leader holds
///   a lease while a quorum echoed stamps less than `Patience` old
///   (`holdsLease`): it may answer reads from its own state then. The code
///   shortens the lease by a heartbeat and an eighth, for clocks read late
///   and clocks that run at different rates, which one exact clock leaves
///   out. A leader that holds no lease may step down (the code's
///   check-quorum), which is always safe and the model leaves out.
module raft {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// Every replica that may ever be a member.
  const Replicas: Set[str]
  /// The voters a replica founds the shard with (`found`).
  const Initial: Set[str]
  /// The values clients propose.
  const Values: Set[str]
  /// The last term a replica may start.
  const MaxTerm: int
  /// The longest log a leader grows.
  const MaxLog: int
  /// The least time a follower waits for its leader, and a leader's lease.
  const Patience: int

  /// No replica, for a vote not cast or a leader not known.
  pure val Nobody: str = ""

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Role = Follower | PreCandidate | Candidate | Leader
  type Verdict = Granted | Refused
  /// What a replica knows of what it acknowledged and voted for: all of it
  /// (`Whole`); or it crashed while loose, and has not caught up with a
  /// leader since, so it may have lost entries it acknowledged
  /// (`Forgetful`); or its disk lost entries, whatever it kept loose
  /// (`Damaged`); or its disk held nothing, so it may have held anything,
  /// and voted (`Empty`); or it founds the shard, and no other replica
  /// heard from it as the leader, and is otherwise as if `Empty`
  /// (`Founding`).
  type Recall = Whole | Forgetful | Damaged | Empty | Founding
  /// Who votes and who learns. Under a joint entry (`old != new`) a
  /// decision takes a majority of `old` and a majority of `new`.
  type Members = { old: Set[str], new: Set[str], learners: Set[str] }
  /// What an entry carries: nothing (the entry a new leader appends
  /// first, so that it commits an entry of its own term and every earlier
  /// one with it), a client's value, or a change of members.
  type Payload = Blank | Command(str) | Change(Members)
  type Entry = { term: int, payload: Payload }

  type Replica = {
    // On disk.
    term: int,
    // Whom it voted for in `term`, and the incarnation that one asked in, -1
    // for no vote: a candidate that lost its disk may ask in the same term
    // again.
    voted: str,
    votedIn: int,
    disk: List[Entry],
    // Whether it keeps its log loose: it syncs now and then, and counts
    // its log in memory.
    loose: bool,
    recall: Recall,
    // How many times it crashed while loose or lost part of its disk: an
    // acknowledgement it sent before the latest of them may tell of
    // entries it lost.
    incarnation: int,
    // Where its log ended when it last dropped it: it votes as if it still
    // held that log, and does not stand until its log is as long again.
    ended: { term: int, index: int },
    // The last change it knows of, by its index, that it dropped its log
    // over: that one, and any before, makes it drop none again.
    left: int,
    // How much of the log a snapshot holds in place of its entries, which
    // are committed: the replica reads none of them, only the last one's
    // term and the members they name. The log and the disk keep them so
    // that the properties can compare logs whole.
    base: int,
    // In memory.
    log: List[Entry],
    role: Role,
    // The leader of `term`, once heard from.
    leader: str,
    // As a follower, whether it still waits for its leader, which it heard
    // from or, since it started, may yet: it votes for nobody until it
    // stops waiting itself (`timeout`), which it may once `now` reaches
    // `deadline`.
    waits: bool,
    deadline: int,
    // As a follower, the latest stamp of an append it took from its
    // leader, which it echoes; -1 for none.
    stamp: int,
    // As a leader, the latest stamp each follower echoed; -1 for none.
    stamps: str -> int,
    // As a candidate, the voters that granted their vote; as a
    // pre-candidate, those that would.
    granted: Set[str],
    // As a pre-candidate, the voters that forgot and hold no more than it
    // does, itself among them when it forgot.
    forgot: Set[str],
    // The voters that answered it, as either, whose disks lost something.
    hurt: Set[str],
    // As a pre-candidate, those among both, each in the incarnation it
    // answered in.
    met: Set[(str, int)],
    // As a candidate, whether it stands for a revival: some voter forgot,
    // so it needs every voter's vote.
    reviving: bool,
    // As a follower, how much of `log` it has from the leader of `term`.
    verified: int,
    // As a leader, how much of each follower's log it knows the follower
    // holds, in the follower's latest incarnation it heard from. It keeps
    // this, `incarnations` and `stamps` for the members its log names
    // alone (`appends`).
    matched: str -> int,
    // As a leader, the latest incarnation of each follower it heard from;
    // -1 for none.
    incarnations: str -> int,
    // As a leader, the index of the entry it appended when it first heard of
    // that incarnation, for a follower that was empty; -1 for one that was
    // not.
    since: str -> int,
    // How much of `log` it knows is committed.
    commit: int,
    // How much of `log` its disk has to hold for it to remember again; 0
    // while it does not know.
    healing: int,
  }

  type Message =
    // `handed`: the leader of the term before handed its lead to the
    // candidate, and stepped down. `incarnation`: the candidate's, which a
    // vote names as `asked`: a vote it asked for before it lost its disk
    // counts for nothing. `met`: for a revival, or for one that founds the
    // shard, the voters that said they would vote for it, or forgot, each in
    // the incarnation it said so in.
    | RequestVote({ term: int, from: str, lastTerm: int, lastIndex: int, revive: bool, handed: bool, incarnation: int, met: Set[(str, int)] })
    | Vote({ term: int, from: str, to: str, verdict: Verdict, damaged: bool, asked: int })
    // A pre-candidate asks whether a voter would vote for it in `term`,
    // the term after its own, which it has not started.
    | PreVote({ term: int, from: str, lastTerm: int, lastIndex: int, founding: bool, incarnation: int })
    // `forgot`: the voter refuses because it forgot, and holds no more
    // than the pre-candidate. `damaged`: because its disk lost something.
    | PreVoted({ term: int, from: str, to: str, verdict: Verdict, forgot: bool, damaged: bool, incarnation: int, asked: int })
    // `incarnation`: the follower's latest the leader heard from, once it
    // is `vouched`.
    | Append({ term: int, from: str, to: str, prev: int, prevTerm: int, entries: List[Entry], commit: int, stamp: int, incarnation: int, whole: bool })
    // `empty`: the follower was empty and is not whole yet, so neither the
    // index nor the stamp counts.
    | Ack({ term: int, from: str, to: str, index: int, stamp: int, incarnation: int, empty: bool })
    // The leader's snapshot: the state of the entries up to `base`, which
    // the model writes as the entries themselves.
    | Snapshot({ term: int, from: str, to: str, base: int, state: List[Entry] })
    // The leader of `term` hands its lead to `to`, whose log holds all of
    // its own, and has stepped down.
    | Handover({ term: int, from: str, to: str })
    // Whether the members still name `from`, in `incarnation`.
    | Inquiry({ from: str, incarnation: int })
    // The leader of `term`, whose members leave `to` out, committed: it may
    // drop its log, which starts `incarnation`. `left`: the leader's last
    // change.
    | Dismiss({ term: int, from: str, to: str, incarnation: int, left: int })

  // ------------------------------------------------------------------
  // Helpers
  // ------------------------------------------------------------------

  pure def max(a: int, b: int): int = if (a > b) a else b
  pure def min(a: int, b: int): int = if (a < b) a else b

  /// The term of `l`'s last entry, 0 for an empty log.
  pure def lastTerm(l: List[Entry]): int =
    if (l.length() == 0) 0 else l[l.length() - 1].term

  /// The term of the entry at `index`, counted from 1; 0 for index 0.
  pure def termAt(l: List[Entry], index: int): int =
    if (index == 0) 0 else l[index - 1].term

  /// A replica whose disk holds nothing.
  pure val Unused: Replica = {
    term: 0,
    voted: Nobody,
    votedIn: -1,
    disk: [],
    loose: false,
    recall: Empty,
    incarnation: 0,
    reviving: false,
    ended: { term: 0, index: 0 },
    left: 0,
    base: 0,
    log: [],
    role: Follower,
    leader: Nobody,
    waits: true,
    deadline: 0,
    stamp: -1,
    stamps: Replicas.mapBy(_ => -1),
    granted: Set(),
    forgot: Set(),
    hurt: Set(),
    met: Set(),
    healing: 0,
    verified: 0,
    matched: Replicas.mapBy(_ => 0),
    incarnations: Replicas.mapBy(_ => -1),
    since: Replicas.mapBy(_ => -1),
    commit: 0,
  }

  /// How long a prefix `a` and `b` share.
  pure def common(a: List[Entry], b: List[Entry]): int =
    a.foldl((0, true), (acc, e) =>
      if (acc._2 and acc._1 < b.length() and b[acc._1] == e) (acc._1 + 1, true) else (acc._1, false)
    )._1

  /// The members of a log that names none: nobody. A replica whose log
  /// is empty, which nobody founded and no leader sent anything, stands
  /// for nothing.
  pure val Start: Members = { old: Set(), new: Set(), learners: Set() }

  /// The first entry of a shard's log, which the replica that founds it
  /// appends in term 0: its voters, `Initial`. The others take it from
  /// the first leader, like any other entry, and it commits with that
  /// leader's blank entry.
  pure val First: Entry = { term: 0, payload: Change({ old: Initial, new: Initial, learners: Set() }) }

  /// Whether `holders` hold a majority of `group`.
  pure def majority(group: Set[str], holders: Set[str]): bool =
    2 * group.intersect(holders).size() > group.size()

  /// Whether `holders` make a quorum of `m`.
  pure def quorum(m: Members, holders: Set[str]): bool =
    majority(m.old, holders) and majority(m.new, holders)

  /// Whether every quorum of `m`, and of the members a change goes from or
  /// to, takes one of `holders`.
  pure def blocks(m: Members, holders: Set[str]): bool =
    not(majority(m.old, m.old.exclude(holders))) and not(majority(m.new, m.new.exclude(holders)))

  pure def voters(m: Members): Set[str] = m.old.union(m.new)

  /// Every voter and learner: whom a leader sends its log, and whose
  /// acknowledgements it reads.
  pure def followed(m: Members): Set[str] = voters(m).union(m.learners)

  pure def joint(m: Members): bool = m.old != m.new

  /// The index of `l`'s last change, counted from 1; 0 for none.
  pure def lastChange(l: List[Entry]): int =
    l.foldl((0, 0), (acc, e) => (
      acc._1 + 1,
      match e.payload { | Change(_) => acc._1 + 1 | _ => acc._2 },
    ))._2

  /// The members `l`'s last change names, or `Start`.
  pure def membersOf(l: List[Entry]): Members =
    l.foldl(Start, (m, e) => match e.payload { | Change(c) => c | _ => m })

  /// Whether a log that ends at `aIndex` in `aTerm` is at least as up to
  /// date as one that ends at `bIndex` in `bTerm`.
  pure def covers(aTerm: int, aIndex: int, bTerm: int, bIndex: int): bool =
    aTerm > bTerm or (aTerm == bTerm and aIndex >= bIndex)

  /// Whether the log of `s` is as up to date as the one it last dropped.
  pure def regained(s: Replica): bool =
    covers(lastTerm(s.log), s.log.length(), s.ended.term, s.ended.index)

  /// By the changes that the replica `r` reads in `log`, whose first `base`
  /// entries a snapshot holds: the index of the one that left it out, if it
  /// is out since it was a member (`gone`), and of the last one that did
  /// before it came back (`back`); 0 for none.
  pure def absences(r: str, log: List[Entry], base: int): { at: int, member: bool, gone: int, back: int } =
    log.foldl({ at: 0, member: false, gone: 0, back: 0 }, (was, e) => {
      val at = was.at + 1
      match e.payload {
        | Change(m) =>
            val member = followed(m).contains(r)
            if (at <= base) { at: at, member: member, gone: 0, back: 0 }
            else if (member) { at: at, member: true, gone: 0, back: if (was.gone > 0) was.gone else was.back }
            else { at: at, member: false, gone: if (was.member) at else was.gone, back: was.back }
        | _ => { ...was, at: at }
      }
    })

  /// The incarnation `s` goes on in when it starts one by itself: not the
  /// next, which a leader may have named already (`receiveInquiry`).
  pure def unnamed(s: Replica): int = s.incarnation + 2

  /// The incarnation of `s`, which a leader named as `named`. An empty
  /// replica takes the one after it, which no leader heard of: it may have
  /// been in the one named before its disk lost everything.
  pure def renamed(s: Replica, named: int): int =
    if (named <= s.incarnation) s.incarnation
    else if (s.recall == Empty or s.recall == Founding) named + 1
    else named

  /// Where the log of `s`, which it gives up, or the last one it did, ended.
  pure def ending(s: Replica): { term: int, index: int } =
    if (regained(s)) { term: lastTerm(s.log), index: s.log.length() } else s.ended

  /// The replica `s`, which drops its log, in memory and on disk, and keeps
  /// where it ended.
  pure def drops(s: Replica, incarnation: int, left: int): Replica = {
    ...s,
    incarnation: incarnation,
    ended: ending(s),
    left: left,
    log: [],
    disk: [],
    base: 0,
    commit: 0,
    verified: 0,
    role: Follower,
    leader: Nobody,
    granted: Set(),
    forgot: Set(),
    hurt: Set(),
    met: Set(),
    healing: 0,
    stamp: -1,
  }

  /// Whether `r`, whose replica is `s`, may stand for election: it votes
  /// under its log's last change, or that change may not be committed and
  /// it voted under the one before. Without the second, a replica that
  /// holds a change that leaves it out, and that no voter of the change
  /// holds, could keep every leader out: it does not stand, and it
  /// refuses its vote to every voter, whose logs are behind its own. One
  /// that dropped its log does not stand before it holds as much again: its
  /// own vote would stand for entries it lacks.
  pure def eligible(r: str, s: Replica): bool = and {
    regained(s),
    or {
      voters(membersOf(s.log)).contains(r),
      lastChange(s.log) > s.commit and voters(membersOf(s.log.slice(0, max(lastChange(s.log) - 1, 0)))).contains(r),
    },
  }

  /// Whether the disk of `s` lost what it acknowledged, as far as it
  /// knows.
  pure def lost(s: Replica): bool = s.recall == Damaged or s.recall == Empty

  /// Whether `s` may stand and be elected by a quorum.
  pure def stands(s: Replica): bool = s.recall == Whole or s.recall == Founding

  /// What `s` recalls once it follows a leader: one that founds the shard
  /// is as empty as any other then.
  pure def following(s: Replica): Recall = if (s.recall == Founding) Empty else s.recall

  /// How much of `s.log` its disk holds.
  pure def durable(s: Replica): int = common(s.log, s.disk)

  /// How much of `s.log` counts from memory: all of it before the first
  /// change that the disk of `s` does not hold. A command that others than
  /// the shard act on, as a split, is as a change here (`Payload::Firm`).
  pure def firm(s: Replica): int =
    s.log.indices()
      .filter(i => i >= durable(s) and match s.log[i].payload { | Change(_) => true | _ => false })
      .fold(s.log.length(), (first, i) => if (i < first) i else first)

  /// How much of its log a replica counts as held: what its disk holds,
  /// or, while it keeps it loose, what counts from memory.
  pure def held(s: Replica): int = if (s.loose) firm(s) else durable(s)

  /// How much of `s.log` the leader `s` counts itself for: nothing while it
  /// may have voted for a candidate of a later term, and lost that vote.
  pure def counted(s: Replica): int = if (s.recall == Empty or s.recall == Founding) 0 else held(s)

  /// Whether others than `peer` vouch for it to the leader `s`, which is `r`:
  /// some of every quorum, but not it, hold the entry at `since`, which the
  /// leader appended itself. `peer` may have voted for a candidate of a
  /// later term before, and lost that. The candidate's log lacks the entry,
  /// so none of those votes for it from then on, and one that did so before
  /// takes no entry of the leader: with the lost vote or without, no quorum
  /// elects it.
  pure def backed(r: str, s: Replica, peer: str, since: int): bool = {
    val others = Replicas.exclude(Set(peer)).filter(p => (if (p == r) counted(s) else s.matched.get(p)) >= since)
    blocks(membersOf(s.log), others)
  }

  /// The incarnation of `peer` that the leader `s`, which is `r`, addresses:
  /// the latest it heard from. For a follower that was empty, once it is
  /// vouched for since the leader first heard of the incarnation.
  pure def vouched(r: str, s: Replica, peer: str): int = {
    val since = s.since.get(peer)
    if (since < 0 or backed(r, s, peer, since)) s.incarnations.get(peer) else -1
  }

  /// `s`, which is `r`, once it knows more of what others hold. One that a
  /// revival made the leader while it was empty is as any that was empty:
  /// others have to vouch for it, by an entry of its own term, before its
  /// disk makes it whole.
  pure def affirmed(r: str, s: Replica): Replica = {
    val first = s.log.length() - s.log.select(e => e.term == s.term).length() + 1
    if (not(s.role == Leader and s.recall == Empty and s.healing == 0 and backed(r, s, r, first))) s
    else if (durable(s) >= first) healed(s)
    else { ...s, healing: first }
  }

  /// The leader `s` with a change to `m` at the end of its log. It forgets
  /// what it knew of a replica that `m` leaves out: one that joins again
  /// later is new to it, and may have lost its disk in between. It keeps
  /// the incarnation it named to a replica it dismissed.
  pure def appends(s: Replica, m: Members): Replica = {
    ...s,
    log: s.log.append({ term: s.term, payload: Change(m) }),
    matched: s.matched.keys().mapBy(p => if (followed(m).contains(p)) s.matched.get(p) else 0),
    incarnations: s.incarnations.keys().mapBy(p => if (followed(m).contains(p) or not(followed(membersOf(s.log)).contains(p))) s.incarnations.get(p) else -1),
    since: s.since.keys().mapBy(p => if (followed(m).contains(p)) s.since.get(p) else -1),
    stamps: s.stamps.keys().mapBy(p => if (followed(m).contains(p)) s.stamps.get(p) else -1),
  }

  /// What a follower may acknowledge: as much as it has from the leader of
  /// its term and holds.
  pure def acknowledged(s: Replica): int = min(s.verified, held(s))

  /// `log` after it takes `entries` after its first `prev`: an entry that
  /// differs from the one at its index cuts the log there, and an entry it
  /// already holds changes nothing, so a stale message never cuts what a
  /// later one appended.
  pure def merged(log: List[Entry], prev: int, entries: List[Entry]): List[Entry] = {
    val n = entries.length()
    // The index in `entries` of the first that differs, -1 for none.
    val conflict = entries.foldl((0, -1), (acc, e) => (
      acc._1 + 1,
      if (acc._2 < 0 and prev + acc._1 < log.length() and log[prev + acc._1].term != e.term) acc._1 else acc._2,
    ))._2
    if (conflict >= 0)
      log.slice(0, prev + conflict).concat(entries.slice(conflict, n))
    else if (prev + n <= log.length())
      log
    else
      log.slice(0, prev).concat(entries)
  }

  /// `s` once it hears of `term`: a later term makes it a follower of a
  /// leader it does not know yet, with no vote cast.
  pure def heard(s: Replica, term: int): Replica =
    if (term > s.term)
      { ...s, term: term, voted: Nobody, votedIn: -1, role: Follower, leader: Nobody, waits: s.role == Follower and s.waits, stamp: -1, granted: Set(), forgot: Set(), hurt: Set(), met: Set(), verified: 0 }
    else
      s

  /// `s`, whose disk holds what it lacked, remembers again.
  pure def healed(s: Replica): Replica =
    { ...s, recall: Whole, healing: 0 }

  /// A replica after a crash at `t`: its disk and nothing else. Its
  /// snapshot is committed. It waits as if it had just heard from a
  /// leader: it may have echoed a stamp before it crashed. If it was
  /// loose, it may have lost entries it acknowledged: it forgot, and starts
  /// a new incarnation.
  pure def restarted(s: Replica, t: int): Replica = {
    ...s,
    recall: if (s.loose and s.recall == Whole) Forgetful else s.recall,
    incarnation: if (s.loose) unnamed(s) else s.incarnation,
    reviving: false,
    log: s.disk,
    role: Follower,
    leader: Nobody,
    waits: true,
    deadline: t + Patience,
    stamp: -1,
    stamps: Replicas.mapBy(_ => -1),
    granted: Set(),
    forgot: Set(),
    hurt: Set(),
    met: Set(),
    healing: 0,
    verified: 0,
    matched: Replicas.mapBy(_ => 0),
    incarnations: Replicas.mapBy(_ => -1),
    since: Replicas.mapBy(_ => -1),
    commit: s.base,
  }

  // ------------------------------------------------------------------
  // State
  // ------------------------------------------------------------------

  var replicas: str -> Replica
  var messages: Set[Message]
  /// Ghost: every (term, replica) that became a leader.
  var elected: Set[(int, str)]
  /// Ghost: the entry committed at each index, counted from 1, and the
  /// term of the leader that first committed it.
  var decided: int -> (Entry, int)
  /// Ghost: a commit met an index decided otherwise.
  var broken: bool
  /// The time, which every replica reads.
  var now: int
  /// Ghost: some replica kept its log loose.
  var loosened: bool
  /// Ghost: the replicas that start from a seed of their own no more, once
  /// one did (`sprout`): their disks held something.
  var planted: Set[str]

  /// `planted`, once the disk of `r` held something.
  def planting(r: str): Set[str] = if (planted == Set()) planted else planted.union(Set(r))

  /// `decided` once the entries of `log` up to `n` are committed in `term`.
  def decide(log: List[Entry], n: int, term: int): (int, int -> (Entry, int), bool) =
    log.foldl((1, decided, broken), (acc, e) =>
      if (acc._1 > n)
        acc
      else if (acc._2.keys().contains(acc._1))
        (acc._1 + 1, acc._2, acc._3 or acc._2.get(acc._1)._1 != e)
      else
        (acc._1 + 1, acc._2.put(acc._1, (e, term)), acc._3)
    )

  // ------------------------------------------------------------------
  // Actions
  // ------------------------------------------------------------------

  /// Whether nobody founded the shard: no replica holds anything, or did
  /// before every one lost its disk.
  val unfounded: bool = and {
    Replicas.forall(q => replicas.get(q).log == [] and replicas.get(q).disk == []),
    elected == Set(),
    decided == Map(),
  }

  /// `r` founds the shard: it appends `First`, in memory only. One
  /// replica does so, once, before any other holds anything. One that stopped
  /// before its disk held `First` does so again. One that voted for it is
  /// whole since, and founds nothing.
  action found(r: str): bool = all {
    unfounded,
    planted == Set(),
    Set(Empty, Founding).contains(replicas.get(r).recall),
    replicas' = replicas.set(r, { ...replicas.get(r), recall: Founding, log: [First] }),
    messages' = messages,
    elected' = elected,
    decided' = decided,
    broken' = broken,
    now' = now,
    loosened' = loosened,
    planted' = planted,
  }

  /// `r` starts the shard from a seed: a snapshot whose last entry is
  /// `First`, committed, on its disk before it starts again. One replica does
  /// so, once, before any other holds anything, and founds the shard; the
  /// others take it from its leader. `First` commits in term 0, on one disk. No leader
  /// heard from it, so it echoed no stamp: it waits for none (the code's
  /// `Core::sprout`).
  action seed(r: str): bool = all {
    unfounded,
    // It starts as after a crash, from what its disk holds, but free.
    replicas' = replicas.set(r, { ...restarted({ ...replicas.get(r), disk: [First], base: 1 }, now), recall: Founding, waits: false }),
    messages' = messages,
    elected' = elected,
    decided' = decided.put(1, (First, 0)),
    broken' = broken,
    now' = now,
    loosened' = loosened,
    planted' = planted,
  }

  /// `r` starts from a seed that every member of the shard starts from, as
  /// each applies the split that makes the shard: it is whole. It does so
  /// once, and only while its disk never held anything: what is left of a
  /// replica whose disk did, and lost it, starts from no seed.
  action sprout(r: str): bool = {
    val s = replicas.get(r)
    all {
      Initial.contains(r),
      unfounded or planted != Set(),
      not(planted.contains(r)),
      s.log == [],
      s.recall == Empty,
      replicas' = replicas.set(r, { ...restarted({ ...s, disk: [First], base: 1 }, now), recall: Whole, waits: false }),
      messages' = messages,
      elected' = elected,
      decided' = if (decided.keys().contains(1)) decided else decided.put(1, (First, 0)),
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted.union(Set(r)),
    }
  }

  /// `s`, the replica `r`, once it stands in the next term, and its
  /// request for votes, for a revival or not, handed the lead or not.
  pure def stood(r: str, s: Replica, revive: bool, handed: bool, met: Set[(str, int)]): (Replica, Message) = (
    { ...s, term: s.term + 1, voted: r, votedIn: s.incarnation, role: Candidate, leader: Nobody, waits: false, stamp: -1, granted: Set(r), forgot: Set(), hurt: if (lost(s)) Set(r) else Set(), verified: 0, reviving: revive, met: Set() },
    RequestVote({ term: s.term + 1, from: r, lastTerm: lastTerm(s.log), lastIndex: s.log.length(), revive: revive, handed: handed, incarnation: s.incarnation, met: if (revive or s.recall == Founding) met else Set() }),
  )

  /// Whether the voters in `granted` carry `s`, a pre-candidate, as a
  /// quorum: not when it forgot or lost anything.
  pure def carries(s: Replica, granted: Set[str]): bool =
    stands(s) and quorum(membersOf(s.log), granted)

  /// Whether `answered` holds every voter of `s`.
  pure def everyone(s: Replica, answered: Set[str]): bool =
    voters(membersOf(s.log)).subseteq(answered)

  /// Whether the voters that `answered` carry a revival by `s`: every one
  /// does, and every quorum has one whose disk lost nothing, not in
  /// `hurt`: it holds what the quorum committed, unless it forgot.
  pure def revives(s: Replica, answered: Set[str], hurt: Set[str]): bool = and {
    everyone(s, answered),
    blocks(membersOf(s.log), answered.exclude(hurt)),
  }

  /// Whether the votes in `counted` elect `s`, a candidate: a quorum, or
  /// for a revival, every voter.
  pure def elects(s: Replica, counted: Set[str], hurt: Set[str]): bool =
    if (s.reviving) revives(s, counted, hurt) else quorum(membersOf(s.log), counted)

  /// Whether a candidate whose log ends at `endIndex` in `endTerm` is at
  /// least as up to date as `s`, and as the log `s` dropped.
  pure def upToDate(s: Replica, endTerm: int, endIndex: int): bool = and {
    covers(endTerm, endIndex, lastTerm(s.log), s.log.length()),
    covers(endTerm, endIndex, s.ended.term, s.ended.index),
  }

  /// `r` stops waiting for a leader. A voter asks whether the voters would
  /// vote for it in the next term; a quorum of itself alone makes it
  /// stand. A replica that may not stand only stops waiting.
  action timeout(r: str): bool = {
    val s = replicas.get(r)
    val granted = if (stands(s)) Set(r) else Set()
    val forgot = if (stands(s)) Set() else Set(r)
    val hurt = if (lost(s)) Set(r) else Set()
    val pre = { ...s, role: PreCandidate, leader: Nobody, waits: false, stamp: -1, granted: granted, forgot: forgot, hurt: hurt, met: Set(), verified: 0 }
    val ask = PreVote({ term: s.term + 1, from: r, lastTerm: lastTerm(s.log), lastIndex: s.log.length(), founding: s.recall == Founding, incarnation: s.incarnation })
    val normal = carries(s, granted)
    val alone = normal or revives(s, Set(r), hurt)
    val may = eligible(r, s)
    all {
      s.role != Leader,
      s.term < MaxTerm,
      // A follower that waits does so until its deadline.
      not(s.role == Follower and s.waits) or now >= s.deadline,
      replicas' = replicas.set(r,
        if (not(may)) { ...s, leader: Nobody, waits: false, stamp: -1 }
        else if (alone) stood(r, s, not(normal), false, Set())._1
        else pre),
      messages' = if (not(may)) messages else messages.union(Set(if (alone) stood(r, s, not(normal), false, Set())._2 else ask)),
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r` answers a pre-candidate: it would vote for it unless it still
  /// waits for a leader, leads, or is in a later term, or its log is more
  /// up to date, or it forgot. A replica that forgot says so, if its log
  /// is no more up to date. An empty one would vote for one that founds the
  /// shard. It changes nothing.
  action receivePreVote(r: str, m: { term: int, from: str, lastTerm: int, lastIndex: int, founding: bool, incarnation: int }): bool = {
    val s = replicas.get(r)
    val behind = upToDate(s, m.lastTerm, m.lastIndex) and m.term > s.term
    val grant = and {
      s.role != Leader and not(s.role == Follower and s.waits),
      s.recall == Whole or (m.founding and s.recall == Empty),
      behind,
    }
    val forgot = not(grant) and s.recall != Whole and s.recall != Founding and behind
    all {
      r != m.from,
      replicas' = replicas,
      // A refusal carries the voter's own term, or the pre-candidate's
      // when it forgot too.
      messages' = messages.union(Set(PreVoted(
        if (grant) { term: m.term, from: r, to: m.from, verdict: Granted, forgot: false, damaged: false, incarnation: s.incarnation, asked: m.incarnation }
        else if (forgot) { term: m.term, from: r, to: m.from, verdict: Refused, forgot: true, damaged: lost(s), incarnation: s.incarnation, asked: m.incarnation }
        else { term: s.term, from: r, to: m.from, verdict: Refused, forgot: false, damaged: false, incarnation: s.incarnation, asked: m.incarnation }
      ))),
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r` counts a grant of its pre-vote; a quorum of them makes it stand,
  /// unless it forgot. Some voters may have forgot instead: once every
  /// voter granted or forgot, it stands for a revival, if it may
  /// (`revives`). It counts only answers to what it asked in the
  /// incarnation it is in: one it asked for before its disk lost something
  /// is about a log it no longer has.
  /// A refusal in a later term makes it take that term: asking again in a
  /// term the voter has seen would never win it.
  action receivePreVoted(r: str, m: { term: int, from: str, to: str, verdict: Verdict, forgot: bool, damaged: bool, incarnation: int, asked: int }): bool = {
    val s = replicas.get(r)
    val granted = if (m.verdict == Granted) s.granted.union(Set(m.from)) else s.granted
    val forgot = if (m.forgot) s.forgot.union(Set(m.from)) else s.forgot
    val hurt = if (m.damaged) s.hurt.union(Set(m.from)) else s.hurt
    val met = s.met.filter(p => p._1 != m.from).union(Set((m.from, m.incarnation)))
    val normal = carries(s, granted)
    val won = normal or revives(s, granted.union(forgot), hurt)
    all {
      m.to == r,
      if (m.verdict == Granted or m.forgot) all {
        s.role == PreCandidate,
        m.term == s.term + 1,
        m.asked == s.incarnation,
        s.term < MaxTerm,
        replicas' = replicas.set(r, if (won) stood(r, s, not(normal), false, met)._1 else { ...s, granted: granted, forgot: forgot, hurt: hurt, met: met }),
        messages' = if (won) messages.union(Set(stood(r, s, not(normal), false, met)._2)) else messages,
      } else all {
        m.verdict == Refused,
        not(m.forgot),
        m.term > s.term,
        replicas' = replicas.set(r, heard(s, m.term)),
        messages' = messages,
      },
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r` answers a request for its vote. It grants it once a term, and
  /// only to a candidate whose log is at least as up to date as its own.
  /// A follower that waits for its leader does not read it: it does not
  /// even take its term. A replica that forgot grants only a revival,
  /// which it reads even while it waits: no voter holds a lease then. A
  /// follower reads a request of the replica a leader handed its lead to
  /// even while it waits: that leader stepped down, and holds no lease. An
  /// empty replica votes for one that founds the shard, and is whole then:
  /// it was new. It does so, as it grants a revival, only in the incarnation
  /// it said it would in: an old request does not make a replica whole that
  /// lost its disk since, nor revive a shard over what it wrote since. It
  /// grants its vote twice in a term only to the same incarnation of a
  /// candidate: one that lost its disk could lead the same term twice.
  action receiveVoteRequest(r: str, m: { term: int, from: str, lastTerm: int, lastIndex: int, revive: bool, handed: bool, incarnation: int, met: Set[(str, int)] }): bool = {
    val s = heard(replicas.get(r), m.term)
    val named = m.met.contains((r, s.incarnation))
    val invited = s.recall == Empty and not(m.revive) and named
    val grant = and {
      m.term == s.term,
      s.voted == Nobody or (s.voted == m.from and s.votedIn == m.incarnation),
      upToDate(s, m.lastTerm, m.lastIndex),
      if (m.revive) named else s.recall == Whole or invited,
    }
    all {
      r != m.from,
      not(replicas.get(r).role == Follower and replicas.get(r).waits) or (m.revive and not(stands(replicas.get(r)))) or m.handed,
      replicas' = replicas.set(r, if (grant) { ...s, voted: m.from, votedIn: m.incarnation, recall: if (invited) Whole else s.recall } else s),
      messages' = messages.union(Set(Vote({ term: s.term, from: r, to: m.from, verdict: if (grant) Granted else Refused, damaged: grant and lost(s) and not(invited), asked: m.incarnation }))),
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r` counts a vote; a quorum of them, or every voter's for a revival,
  /// makes it the leader of its term, which appends a blank entry. A vote
  /// it asked for in an earlier incarnation does not count. A
  /// revival loses what the new leader does not hold: no voter does. Only a
  /// shard that some replica kept loose loses anything so.
  action receiveVote(r: str, m: { term: int, from: str, to: str, verdict: Verdict, damaged: bool, asked: int }): bool = {
    val s = heard(replicas.get(r), m.term)
    val counts = s.role == Candidate and m.term == s.term and m.asked == s.incarnation
    val counted = if (counts and m.verdict == Granted) s.granted.union(Set(m.from)) else s.granted
    val hurt = if (counts and m.damaged) s.hurt.union(Set(m.from)) else s.hurt
    val won = s.role == Candidate and elects(s, counted, hurt)
    val memory = s.recall == Forgetful and s.loose and firm(s) == s.log.length()
    val kept = decided.keys().filter(i => i <= s.log.length() and s.log[i - 1] == decided.get(i)._1)
    all {
      m.to == r,
      replicas' = replicas.set(r, if (won)
        {
          ...s,
          granted: counted,
          hurt: hurt,
          // It holds in memory what it lost, at most, and is whole once its
          // disk does, or, if it was empty, once it is `affirmed`.
          recall: if (memory) Whole else s.recall,
          healing: if (s.recall == Damaged or (s.recall == Forgetful and not(memory))) s.log.length() + 1 else 0,
          reviving: false,
          role: Leader,
          leader: r,
          matched: Replicas.mapBy(_ => 0),
          incarnations: Replicas.mapBy(_ => -1),
          since: Replicas.mapBy(_ => -1),
          stamps: Replicas.mapBy(_ => -1),
          log: s.log.append({ term: s.term, payload: Blank }),
        }
      else
        { ...s, granted: counted, hurt: hurt }),
      messages' = messages,
      elected' = if (won) elected.union(Set((s.term, r))) else elected,
      decided' = if (won and s.reviving and loosened) kept.mapBy(i => decided.get(i)) else decided,
      // A change that others acted on is not lost, whatever else is.
      broken' = or {
        broken,
        won and s.reviving and decided.keys().exists(i =>
          not(kept.contains(i)) and match decided.get(i)._1.payload { | Change(_) => true | _ => false }
        ),
      },
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// The leader `r` appends a client's value to its log, in memory only.
  /// `MaxLog` bounds what clients add; blank entries come on top.
  action propose(r: str, v: str): bool = {
    val s = replicas.get(r)
    all {
      s.role == Leader,
      s.log.length() < MaxLog,
      replicas' = replicas.set(r, { ...s, log: s.log.append({ term: s.term, payload: Command(v) }) }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// The leader `r` sends `peer` its log after the first `prev` entries, to
  /// the end.
  action sendAppend(r: str, peer: str, prev: int): bool =
    sendPiece(r, peer, prev, replicas.get(r).log.length())

  /// The leader `r` sends `peer` its log after the first `prev` entries up to
  /// `upto`, synced or not, unless it founds the shard, and says whether its
  /// log ends there. It reads the term of the entry at `prev`, so `prev`
  /// is not inside its snapshot.
  action sendPiece(r: str, peer: str, prev: int, upto: int): bool = {
    val s = replicas.get(r)
    all {
      s.role == Leader,
      s.recall != Founding,
      r != peer,
      followed(membersOf(s.log)).contains(peer),
      s.base <= prev,
      prev <= upto,
      upto > 0,
      upto <= s.log.length(),
      messages' = messages.union(Set(Append({
        term: s.term,
        from: r,
        to: peer,
        prev: prev,
        prevTerm: termAt(s.log, prev),
        entries: s.log.slice(prev, upto),
        commit: s.commit,
        stamp: now,
        incarnation: vouched(r, s, peer),
        whole: upto == s.log.length(),
      }))),
      replicas' = replicas,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r` takes entries from the leader of its term, if its log holds the
  /// entry they follow, in memory only. The end of the log of a
  /// leader that heard from `r`'s latest incarnation holds every entry the
  /// leader counted `r` for: once an append that runs to it (`whole`) told
  /// `r` where that is, `r` no longer forgets, once its disk holds as much,
  /// or, while it is loose and its disk lost nothing, once its memory counts
  /// for as much (`held`). If the leader dismissed `r`, which
  /// never heard, the append names the incarnation it is to answer in: `r`
  /// takes that, on disk, and the dismissal can no longer make it drop its
  /// log. If the
  /// entries bring `r` back after a change that left it out, it takes none
  /// and drops its log, but waits for the leader, which it heard from. An
  /// append that differs from what `r` knows is committed it does not take
  /// at all: a leader sent it that lacks some of that, and that `r` heard
  /// from only as its disk lost its term. Nor does it take one that cuts its
  /// log and leaves it ending in an earlier term than the leader's: it would
  /// vote for a candidate that lacks what it told it held. The code keeps
  /// such a piece aside, and takes it together with those after it, as the
  /// one append the leader could have sent, once they reach an entry of the
  /// leader's term.
  action receiveAppend(r: str, m: { term: int, from: str, to: str, prev: int, prevTerm: int, entries: List[Entry], commit: int, stamp: int, incarnation: int, whole: bool }): bool = {
    val s = heard(replicas.get(r), m.term)
    val last = m.prev + m.entries.length()
    val log = merged(s.log, m.prev, m.entries)
    val back = absences(r, log, s.base).back
    val known = m.incarnation == s.incarnation and m.whole
    // As far as an earlier append asked of the disk, unless this one cut
    // the log before there.
    val asked = if (common(s.log, log) >= s.healing) s.healing else 0
    val healing = if (s.recall == Whole) 0 else if (asked > 0) asked else if (known) last else 0
    // One that only forgot needs no more than it counts as held.
    val holds = if (s.recall == Forgetful) held({ ...s, log: log }) else common(log, s.disk)
    val remembers = healing > 0 and holds >= healing
    // Of the entries before its snapshot's end the code keeps no terms: an
    // append that ends there, in an entry of an earlier term than the
    // leader's, does not tell it that they are the leader's.
    val tells = s.base <= last or termAt(log, last) == m.term
    all {
      m.to == r,
      m.term == s.term,
      m.prev <= s.log.length(),
      termAt(s.log, m.prev) == m.prevTerm,
      common(s.log, log) >= s.commit,
      common(s.log, log) == s.log.length() or lastTerm(log) == m.term,
      replicas' = replicas.set(r, if (back > s.left) {
        ...drops(s, max(unnamed(s), renamed(s, m.incarnation)), back),
        waits: true,
        deadline: now + Patience,
      } else {
        ...s,
        role: Follower,
        leader: m.from,
        waits: true,
        deadline: now + Patience,
        stamp: max(s.stamp, m.stamp),
        granted: Set(),
        log: log,
        recall: if (remembers) Whole else following(s),
        healing: if (remembers) 0 else healing,
        incarnation: renamed(s, m.incarnation),
        verified: if (tells) max(s.verified, last) else s.verified,
        commit: max(s.commit, min(m.commit, last)),
      }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r` writes its log to disk, and remembers again if that is what it
  /// lacked. The leader that founds the shard is whole once its disk holds
  /// the first entry of its term.
  action sync(r: str): bool = {
    val s = replicas.get(r)
    all {
      s.disk != s.log,
      replicas' = replicas.set(r, if (s.healing > 0 or (s.recall == Founding and lastTerm(s.log) > 0)) { ...healed(s), disk: s.log } else { ...s, disk: s.log }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planting(r),
    }
  }

  /// The follower `r` tells its leader how much of the leader's log it
  /// holds.
  action ack(r: str): bool = ackUpTo(r, acknowledged(replicas.get(r)))

  /// The follower `r` tells its leader that it holds the log up to `n`. It
  /// may hold more, but has no room for what the leader would send then. Of
  /// what it keeps to itself it knows all committed, so that nothing waits
  /// for it.
  action ackUpTo(r: str, n: int): bool = {
    val s = replicas.get(r)
    all {
      s.role == Follower,
      s.leader != Nobody,
      n > 0,
      n == acknowledged(s) or (n < acknowledged(s) and acknowledged(s) <= s.commit),
      messages' = messages.union(Set(Ack({ term: s.term, from: r, to: s.leader, index: n, stamp: s.stamp, incarnation: s.incarnation, empty: s.recall == Empty }))),
      replicas' = replicas,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// The leader `r` learns how much of its log a follower holds, and the
  /// latest stamp it echoes. An acknowledgement from a later incarnation
  /// replaces what the earlier ones told; one from an earlier incarnation
  /// tells nothing, and neither does one from a replica that is no member.
  /// One from an empty replica tells no more than its incarnation, for which
  /// the leader appends an entry, to vouch for it once others hold that.
  action receiveAck(r: str, m: { term: int, from: str, to: str, index: int, stamp: int, incarnation: int, empty: bool }): bool = {
    val s = heard(replicas.get(r), m.term)
    val known = s.incarnations.get(m.from)
    val matched =
      if (m.incarnation > known) (if (m.empty) 0 else m.index)
      else if (m.empty) s.matched.get(m.from)
      else if (m.incarnation == known) max(s.matched.get(m.from), m.index)
      else s.matched.get(m.from)
    val emptied = m.empty and m.incarnation > known
    all {
      m.to == r,
      replicas' = replicas.set(r, if (m.term != s.term) s else affirmed(r, if (s.role == Leader and m.term == s.term and followed(membersOf(s.log)).contains(m.from))
        {
          ...s,
          matched: s.matched.set(m.from, matched),
          incarnations: s.incarnations.set(m.from, max(known, m.incarnation)),
          stamps: s.stamps.set(m.from, if (m.empty) (if (m.incarnation > known) -1 else s.stamps.get(m.from)) else max(s.stamps.get(m.from), m.stamp)),
          since: if (m.incarnation < known) s.since
            else if (not(m.empty)) s.since.set(m.from, -1)
            else if (emptied) s.since.set(m.from, s.log.length() + 1)
            else s.since,
          log: if (emptied) s.log.append({ term: s.term, payload: Blank }) else s.log,
        }
      else
        s)),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r` puts a snapshot of its log up to `n`, which is committed and on
  /// its disk, in place of those entries, on disk at once. It keeps the
  /// change that left it out: should it come back, it drops its log.
  action compact(r: str, n: int): bool = {
    val s = replicas.get(r)
    all {
      s.base < n,
      n <= s.commit,
      n <= durable(s),
      absences(r, s.log.slice(0, n), s.base).gone == 0,
      replicas' = replicas.set(r, { ...s, base: n }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// The leader `r` sends `peer` its snapshot, for a follower whose log
  /// lacks entries it no longer holds.
  action sendSnapshot(r: str, peer: str): bool = {
    val s = replicas.get(r)
    all {
      s.role == Leader,
      s.recall != Founding,
      r != peer,
      followed(membersOf(s.log)).contains(peer),
      s.base > 0,
      messages' = messages.union(Set(Snapshot({
        term: s.term,
        from: r,
        to: peer,
        base: s.base,
        state: s.log.slice(0, s.base),
      }))),
      replicas' = replicas,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r` takes a snapshot from the leader of its term, on disk at once,
  /// unless it knows as much committed already. A replica whose disk holds
  /// the snapshot's last entry needs only to learn that it is committed:
  /// it keeps its entries, those after it with them, so a stale snapshot
  /// cuts nothing a later message appended and the replica acknowledged.
  /// Any other log, whose disk holds less than the snapshot and
  /// acknowledged no more, is replaced by it.
  action receiveSnapshot(r: str, m: { term: int, from: str, to: str, base: int, state: List[Entry] }): bool = {
    val s = heard(replicas.get(r), m.term)
    val follows = { ...s, recall: following(s), role: Follower, leader: m.from, waits: true, deadline: now + Patience, granted: Set(), verified: max(s.verified, m.base) }
    val holds = m.base <= held(s) and termAt(s.log, m.base) == lastTerm(m.state)
    all {
      m.to == r,
      m.term == s.term,
      replicas' = replicas.set(r, if (m.base <= s.commit)
        follows
      else if (holds)
        { ...follows, commit: m.base }
      else
        { ...follows, base: m.base, commit: m.base, log: m.state, disk: m.state, healing: 0, ended: ending(s) }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planting(r),
    }
  }

  /// Whether the leader `s`, which is `r`, may commit its log up to `n`:
  /// an entry of its own term that a quorum holds, its own log counted as
  /// far as it holds it.
  pure def commits(r: str, s: Replica, n: int): bool = and {
    s.role == Leader,
    n > s.commit,
    n <= s.log.length(),
    s.log[n - 1].term == s.term,
    quorum(membersOf(s.log), Replicas.filter(p => if (p == r) counted(s) >= n else s.matched.get(p) >= n)),
  }

  /// The leader `r` commits its log up to `n`.
  action advanceCommit(r: str, n: int): bool = {
    val s = replicas.get(r)
    val after = decide(s.log, n, s.term)
    all {
      commits(r, s, n),
      replicas' = replicas.set(r, { ...s, commit: n }),
      messages' = messages,
      elected' = elected,
      decided' = after._2,
      broken' = after._3,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// Whether the leader `s` may change its members: its last change is
  /// committed, and so is an entry of its own term.
  pure def settled(s: Replica): bool = and {
    s.role == Leader,
    lastChange(s.log) <= s.commit,
    termAt(s.log, s.commit) == s.term,
  }

  /// The leader `r` starts a change to the voters `new` and the learners
  /// `learners`: a joint entry, or, when the voters stay, the entry of the
  /// new members alone.
  action change(r: str, new: Set[str], learners: Set[str]): bool = {
    val s = replicas.get(r)
    val m = membersOf(s.log)
    val target = if (new == m.new) { old: new, new: new, learners: learners } else { old: m.new, new: new, learners: learners }
    all {
      settled(s),
      not(joint(m)),
      s.log.length() < MaxLog,
      new != Set(),
      new.intersect(learners) == Set(),
      target != m,
      replicas' = replicas.set(r, appends(s, target)),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// The leader `r`, whose joint entry is committed, appends the entry of
  /// its new members alone.
  action leave(r: str): bool = {
    val s = replicas.get(r)
    val m = membersOf(s.log)
    all {
      settled(s),
      joint(m),
      replicas' = replicas.set(r, appends(s, { old: m.new, new: m.new, learners: m.learners })),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// The leader `r`, whom its committed members leave out, steps down.
  action retire(r: str): bool = {
    val s = replicas.get(r)
    val m = membersOf(s.log)
    all {
      settled(s),
      not(joint(m)),
      not(m.new.contains(r)),
      replicas' = replicas.set(r, { ...s, role: Follower, leader: Nobody }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// The leader `r` hands its lead to the voter `peer`, whose log it
  /// knows holds all of its own, and steps down: it answers no read from
  /// now on, and `peer` stands at once once it hears.
  action handOver(r: str, peer: str): bool = {
    val s = replicas.get(r)
    val m = membersOf(s.log)
    all {
      settled(s),
      not(joint(m)),
      peer != r,
      voters(m).contains(peer),
      s.matched.get(peer) >= s.log.length(),
      replicas' = replicas.set(r, { ...s, role: Follower, leader: Nobody }),
      messages' = messages.union(Set(Handover({ term: s.term, from: r, to: peer }))),
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r`, which follows the leader of its term that handed it the lead,
  /// stands in the next term at once, without a pre-vote, unless it may
  /// not stand or forgot.
  action receiveHandover(r: str, m: { term: int, from: str, to: str }): bool = {
    val s = replicas.get(r)
    all {
      m.to == r,
      s.role == Follower,
      s.leader == m.from,
      s.term == m.term,
      s.term < MaxTerm,
      eligible(r, s),
      s.recall == Whole,
      replicas' = replicas.set(r, stood(r, s, false, true, Set())._1),
      messages' = messages.union(Set(stood(r, s, false, true, Set())._2)),
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r`, which leads nothing, asks whether the members still name it.
  action inquire(r: str): bool = {
    val s = replicas.get(r)
    all {
      s.role != Leader,
      s.log != [],
      messages' = messages.union(Set(Inquiry({ from: r, incarnation: s.incarnation }))),
      replicas' = replicas,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// The leader `r` tells a replica that its committed members leave out
  /// that it may drop its log. From now on it reads no acknowledgement the
  /// replica sent before, should it join again.
  action receiveInquiry(r: str, m: { from: str, incarnation: int }): bool = {
    val s = replicas.get(r)
    val named = max(s.incarnations.get(m.from), m.incarnation + 1)
    all {
      settled(s),
      m.from != r,
      not(followed(membersOf(s.log)).contains(m.from)),
      replicas' = replicas.set(r, { ...s, incarnations: s.incarnations.set(m.from, named) }),
      messages' = messages.union(Set(Dismiss({ term: s.term, from: r, to: m.from, incarnation: named, left: lastChange(s.log) }))),
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r`, which the members leave out, drops its log, in memory and on
  /// disk, and keeps where it ended. An answer to an incarnation before its
  /// own, or of a leader before the latest it heard of, may come after it
  /// joined again: it drops nothing then.
  action receiveDismiss(r: str, m: { term: int, from: str, to: str, incarnation: int, left: int }): bool = {
    val s = heard(replicas.get(r), m.term)
    all {
      m.to == r,
      m.term == s.term,
      m.incarnation > s.incarnation,
      replicas' = replicas.set(r, drops(s, renamed(s, m.incarnation), m.left)),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r` keeps its log loose from now on.
  action loosen(r: str): bool = all {
    not(replicas.get(r).loose),
    replicas' = replicas.set(r, { ...replicas.get(r), loose: true }),
    messages' = messages,
    elected' = elected,
    decided' = decided,
    broken' = broken,
    now' = now,
    loosened' = true,
    planted' = planted,
  }

  /// `r` keeps its log on disk again, once its disk holds it all.
  action tighten(r: str): bool = {
    val s = replicas.get(r)
    all {
      s.loose,
      s.disk == s.log,
      replicas' = replicas.set(r, { ...s, loose: false }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r` stops and comes back with what its disk holds, and a machine that
  /// applied the log up to `n` before: it knows that much committed (the
  /// code's `Core::resume`). Its state is on the disk beside the log, which may
  /// lack what the state holds: that takes the log's place then, as a
  /// snapshot, or the shard could commit others there. It keeps the change
  /// that left it out, as `compact` does, and where the log on its disk
  /// ended, which it may have acknowledged, unless that counts no more: a
  /// loose one starts in a new incarnation.
  action crashApplied(r: str, n: int): bool = {
    val s = replicas.get(r)
    val behind = durable(s) < n
    val ended = if (s.loose) s.ended else ending({ ...s, log: s.disk })
    val stopped = if (behind) { ...s, disk: s.log.slice(0, n), base: n, ended: ended } else s
    all {
      s.base < n,
      n <= s.commit,
      behind implies absences(r, s.log.slice(0, n), s.base).gone == 0,
      replicas' = replicas.set(r, { ...restarted(stopped, now), commit: n }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// `r` stops and comes back with what its disk holds.
  action crash(r: str): bool = all {
    replicas' = replicas.set(r, restarted(replicas.get(r), now)),
    messages' = messages,
    elected' = elected,
    decided' = decided,
    broken' = broken,
    now' = now,
    loosened' = loosened,
    planted' = planted,
  }

  /// `r`, which was `was` before it was whole, crashes, and its disk does not
  /// hold yet that it is whole since: it need not wait for that, as its disk
  /// holds the log that made it whole.
  action relapse(r: str, was: Recall): bool = {
    val s = replicas.get(r)
    all {
      s.recall == Whole,
      s.disk != [],
      replicas' = replicas.set(r, { ...restarted(s, now), recall: was }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// The disk of `r` loses its log from the entry after the first `n` on, or
  /// all of it if a snapshot holds that one. `r` comes back forgetful with
  /// what is left, in an incarnation that no leader named. Its machine applied
  /// what it knew committed, and what is left of that it still knows.
  action damage(r: str, n: int): bool = {
    val s = replicas.get(r)
    val left = if (n < s.base) { base: 0, disk: [] } else { base: s.base, disk: s.disk.slice(0, n) }
    all {
      n <= s.disk.length(),
      s.disk != [],
      replicas' = replicas.set(r, {
        ...restarted({ ...s, base: left.base, disk: left.disk }, now),
        recall: if (s.recall == Empty or s.recall == Founding) Empty else Damaged,
        incarnation: unnamed(s),
        commit: max(left.base, min(s.commit, left.disk.length())),
      }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planted,
    }
  }

  /// The disk of `r` loses its log from the entry after the first `n` on, or
  /// all of it if a snapshot holds that one, and with it what the replica
  /// kept of its term, its vote and what it recalls: all is as old as what is
  /// left. `r` comes back empty, in an incarnation it was never in: the code
  /// takes the time.
  action wipe(r: str, n: int): bool = {
    val s = replicas.get(r)
    val left = if (n < s.base) { base: 0, disk: [] } else { base: s.base, disk: s.disk.slice(0, n) }
    all {
      n <= s.disk.length(),
      s.recall != Empty or s.disk != [] or s.term > 0,
      replicas' = replicas.set(r, {
        ...restarted({ ...s, base: left.base, disk: left.disk }, now),
        term: lastTerm(left.disk),
        voted: Nobody,
        votedIn: -1,
        loose: false,
        recall: Empty,
        incarnation: s.incarnation + 10,
        ended: { term: 0, index: 0 },
        // Its disk took the changes that left it out before the log that
        // names them.
        left: absences(r, left.disk, left.base).back,
      }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
      now' = now,
      loosened' = loosened,
      planted' = planting(r),
    }
  }

  /// A shard that nobody founded: every replica is empty.
  action init: bool = all {
    replicas' = Replicas.mapBy(_ => Unused),
    messages' = Set(),
    elected' = Set(),
    decided' = Map(),
    broken' = false,
    now' = 0,
    loosened' = false,
    planted' = Set(),
  }

  /// `r` just founded the shard, and every replica is whole, as if each had
  /// voted for the founder: where scenarios that are not about the founding
  /// start.
  action begin(r: str): bool = all {
    replicas' = Replicas.mapBy(q => { ...Unused, recall: Whole, log: if (q == r) [First] else [] }),
    messages' = Set(),
    elected' = Set(),
    decided' = Map(),
    broken' = false,
    now' = 0,
    loosened' = false,
    planted' = Set(),
  }

  /// Time passes.
  action pass: bool = all {
    now' = now + 1,
    loosened' = loosened,
    planted' = planted,
    replicas' = replicas,
    messages' = messages,
    elected' = elected,
    decided' = decided,
    broken' = broken,
  }

  /// One message, read by the replica it is for; a request for votes, by
  /// any replica but the candidate. The kinds take turns, so that a pool
  /// full of one kind does not starve the others in random runs.
  action deliver: bool = {
    val requests = messages.filter(m => match m { | RequestVote(_) => true | _ => false })
    val votes = messages.filter(m => match m { | Vote(_) => true | _ => false })
    val appends = messages.filter(m => match m { | Append(_) => true | _ => false })
    val acks = messages.filter(m => match m { | Ack(_) => true | _ => false })
    val snapshots = messages.filter(m => match m { | Snapshot(_) => true | _ => false })
    val asks = messages.filter(m => match m { | PreVote(_) => true | _ => false })
    val answers = messages.filter(m => match m { | PreVoted(_) => true | _ => false })
    val handovers = messages.filter(m => match m { | Handover(_) => true | _ => false })
    val inquiries = messages.filter(m => match m { | Inquiry(_) => true | _ => false })
    val dismissals = messages.filter(m => match m { | Dismiss(_) => true | _ => false })
    nondet kind = Set(requests, votes, appends, acks, snapshots, asks, answers, handovers, inquiries, dismissals).filter(k => k != Set()).oneOf()
    nondet m = kind.oneOf()
    nondet voter = Replicas.oneOf()
    match m {
      | RequestVote(q) => receiveVoteRequest(voter, q)
      | Vote(q) => receiveVote(q.to, q)
      | Append(q) => receiveAppend(q.to, q)
      | Ack(q) => receiveAck(q.to, q)
      | Snapshot(q) => receiveSnapshot(q.to, q)
      | PreVote(q) => receivePreVote(voter, q)
      | PreVoted(q) => receivePreVoted(q.to, q)
      | Handover(q) => receiveHandover(q.to, q)
      | Inquiry(q) => receiveInquiry(voter, q)
      | Dismiss(q) => receiveDismiss(q.to, q)
    }
  }

  action step: bool = {
    nondet r = Replicas.oneOf()
    nondet peer = Replicas.oneOf()
    nondet v = Values.oneOf()
    nondet prev = 0.to(MaxLog).oneOf()
    nondet n = 1.to(MaxLog).oneOf()
    nondet new = Replicas.powerset().oneOf()
    nondet learners = Replicas.powerset().oneOf()
    nondet upto = 0.to(MaxLog).oneOf()
    any {
      found(r),
      seed(r),
      timeout(r),
      propose(r, v),
      change(r, new, learners),
      leave(r),
      retire(r),
      handOver(r, peer),
      inquire(r),
      sendPiece(r, peer, prev, upto),
      compact(r, n),
      sendSnapshot(r, peer),
      sync(r),
      ack(r),
      ackUpTo(r, upto),
      advanceCommit(r, n),
      crash(r),
      damage(r, prev),
      wipe(r, prev),
      sprout(r),
      crashApplied(r, n),
      loosen(r),
      tighten(r),
      deliver,
      pass,
    }
  }

  /// `step`, weighted for random runs: a replica stops waiting mostly
  /// while it knows no leader of its term, a crash, an election or a
  /// proposal is a rare step (proposals fill the log, which leaves no room
  /// for a change of members), a leader sends from an index its log has,
  /// and its snapshot only to a follower it knows lacks it, a replica
  /// compacts all it knows committed, and a leader commits as far as it
  /// may, as the code does. Random runs of
  /// `step` mostly spend the terms on elections that nobody wins or on
  /// leaders that crash before they send anything; these reach commits,
  /// and commits in later terms, often. Every run of `progress` is a run
  /// of `step`.
  action progress: bool = {
    nondet r = Replicas.oneOf()
    nondet peer = Replicas.exclude(Set(r)).oneOf()
    nondet v = Values.oneOf()
    nondet prev = replicas.get(r).base.to(replicas.get(r).log.length()).oneOf()
    // As far as it may commit, as the code does.
    val n = 1.to(replicas.get(r).log.length()).filter(i => commits(r, replicas.get(r), i)).fold(0, max)
    nondet rare = 0.to(5).oneOf()
    nondet rarer = 0.to(100).oneOf()
    nondet new = Replicas.powerset().oneOf()
    nondet learners = Replicas.powerset().oneOf()
    nondet was = Set(Forgetful, Damaged, Empty).oneOf()
    nondet cut = 0.to(replicas.get(r).disk.length()).oneOf()
    nondet upto = prev.to(replicas.get(r).log.length()).oneOf()
    any {
      found(r),
      seed(r),
      all { rare == 0, replicas.get(r).leader == Nobody, timeout(r) },
      // A replica that may not stand stops waiting at once: it sends
      // nothing, and until it does it refuses every pre-vote, which an
      // unfounded replica, at the start, would do for long.
      all { not(eligible(r, replicas.get(r))), replicas.get(r).leader == Nobody, timeout(r) },
      // A follower stops waiting for its leader, which may have crashed.
      // Seldom: each one starts a pre-vote, and runs full of them are slow
      // to simulate (m4 took three times as long with 1 in 31).
      all { rarer == 0, timeout(r) },
      all { rare == 0, crash(r) },
      sprout(r),
      all { rarer == 1, damage(r, cut) },
      all { rarer == 2, wipe(r, cut) },
      all { rarer == 3, relapse(r, was) },
      all { rare == 0, crashApplied(r, prev) },
      all { rare == 0, loosen(r) },
      all { rare == 0, tighten(r) },
      all { rare == 0, propose(r, v) },
      all { rare == 0, compact(r, replicas.get(r).commit) },
      all { replicas.get(r).matched.get(peer) < replicas.get(r).base, sendSnapshot(r, peer) },
      change(r, new, learners),
      leave(r),
      retire(r),
      all { rare == 0, handOver(r, peer) },
      // Only a replica some committed change leaves out has a use for it.
      all { not(followed(committedMembers).contains(r)), inquire(r) },
      sendAppend(r, peer, prev),
      all { rare == 0, sendPiece(r, peer, prev, upto) },
      sync(r),
      ack(r),
      all { rare == 0, ackUpTo(r, upto) },
      advanceCommit(r, n),
      deliver,
      // Time passes seldom, against the steps a heartbeat takes.
      all { rare == 0, pass },
    }
  }

  // ------------------------------------------------------------------
  // Properties
  // ------------------------------------------------------------------

  /// At most one leader in a term.
  val electionSafety: bool =
    elected.forall(a => elected.forall(b => a._1 == b._1 implies a._2 == b._2))

  /// Two logs, in memory or on disk, that hold an entry of the same term at
  /// an index agree on everything up to it.
  val logMatching: bool = {
    val logs = Replicas.map(r => replicas.get(r).log).union(Replicas.map(r => replicas.get(r).disk))
    logs.forall(a => logs.forall(b =>
      a.indices().forall(i =>
        (i < b.length() and a[i].term == b[i].term) implies a.indices().forall(j => j <= i implies a[j] == b[j])
      )
    ))
  }

  //= docs/architecture.md#transactions
  //# Every replica decides alike.
  /// No index is committed with two entries, and what a replica takes as
  /// committed is what was.
  val stateMachineSafety: bool = and {
    not(broken),
    Replicas.forall(r => {
      val s = replicas.get(r)
      s.commit <= s.log.length() and s.log.indices().forall(i =>
        i < s.commit implies (decided.keys().contains(i + 1) and decided.get(i + 1)._1 == s.log[i])
      )
    }),
  }

  /// A leader's log holds every entry committed by its term.
  val leaderCompleteness: bool =
    Replicas.forall(r => {
      val s = replicas.get(r)
      s.role == Leader implies decided.keys().forall(i =>
        decided.get(i)._2 <= s.term implies (i <= s.log.length() and s.log[i - 1] == decided.get(i)._1)
      )
    })

  /// The members the committed log names.
  val committedMembers: Members =
    // Over a constant range, which the model checker needs: the log
    // seldom holds more than MaxLog + 8 entries, and all after are blank.
    membersOf(range(1, MaxLog + 9).foldl([], (l, i) => if (decided.keys().contains(i)) l.append(decided.get(i)._1) else l))

  //= docs/architecture.md#consensus
  //# The leader sends an entry while its own disk still writes it, and commits
  //# once a majority of the disks hold it.
  //= docs/cluster.md#durability
  //# A `cft` space syncs every write to the disks of a majority before it
  //# answers.
  //= docs/cluster.md#when-a-disk-loses-data
  //# no write that `sync` or `fast` answered is lost as long as the disks of a
  //# majority hold what they held.
  /// A majority of the committed log's new voters hold every committed
  /// entry on disk, or, while loose, in memory up to a change of members
  /// that their disks lack, or forgot and so stand for nothing until they
  /// hold it again: no crash loses one. A seed, which commits in term 0, is
  /// on the disk of the replica that started from it.
  val durability: bool =
    decided.keys().forall(i => {
      val holders = Replicas.filter(r => {
        val s = replicas.get(r)
        val d = s.disk
        val l = s.log
        or {
          i <= d.length() and d[i - 1] == decided.get(i)._1,
          s.loose and i <= firm(s) and l[i - 1] == decided.get(i)._1,
          s.recall != Whole,
        }
      })
      (decided.get(i)._2 == 0 and holders.size() > 0) or majority(committedMembers.new, holders)
    })

  /// A replica's snapshot is committed and on its disk.
  val snapshotted: bool =
    Replicas.forall(r => {
      val s = replicas.get(r)
      s.base <= s.commit and durable(s) >= s.base
    })

  /// Whether the leader `r` may answer reads from its own state: it has
  /// committed an entry of its term, and a quorum echoed stamps less than
  /// `Patience` old, its own counted as now: not while it may have voted for
  /// another and lost that.
  def holdsLease(r: str): bool = {
    val s = replicas.get(r)
    val fresh = Replicas.filter(p => p == r or (s.stamps.get(p) >= 0 and s.stamps.get(p) + Patience > now))
    and {
      s.role == Leader,
      s.recall != Empty,
      termAt(s.log, s.commit) == s.term,
      quorum(membersOf(s.log), fresh),
    }
  }

  /// While a leader holds its lease, no replica leads a later term, so
  /// none has committed what it does not know.
  val leaseSafety: bool =
    Replicas.forall(r => holdsLease(r) implies Replicas.forall(q =>
      replicas.get(q).role == Leader implies replicas.get(q).term <= replicas.get(r).term
    ))

  /// No replica holds a change that brought it back beside what it had
  /// before it was left out.
  val anew: bool = Replicas.forall(r => {
    val s = replicas.get(r)
    absences(r, s.log, s.base).back <= s.left
  })

  val safety: bool = and {
    electionSafety,
    logMatching,
    stateMachineSafety,
    leaderCompleteness,
    durability,
    snapshotted,
    leaseSafety,
    anew,
  }

  // Witnesses: states worth reaching, which `quint run` shows reachable by
  // finding a run that breaks them.

  val committedSomething: bool = decided.keys().size() == 0
  val committedInALaterTerm: bool = not(decided.keys().exists(i => decided.get(i)._2 >= 2))
  val changedVoters: bool = committedMembers.new == Initial or joint(committedMembers)
  val heldLease: bool = not(Replicas.exists(r => holdsLease(r)))
  /// A replica a leader handed its lead to leads.
  val ledByHandover: bool =
    not(messages.exists(m => match m {
      | Handover(h) => replicas.get(h.to).role == Leader and replicas.get(h.to).term == h.term + 1
      | _ => false
    }))
  /// A leader left a voter out and took it back.
  val tookBackAVoter: bool =
    not(Replicas.exists(r => {
      val s = replicas.get(r)
      val m = membersOf(s.log)
      s.role == Leader and Initial.intersect(followed(m)).exists(p =>
        s.log.indices().exists(i => match s.log[i].payload { | Change(c) => not(followed(c).contains(p)) | _ => false }))
    }))
  /// A replica that dropped its log.
  val dropped: bool = not(Replicas.exists(r => replicas.get(r).ended.index > 0))
  /// A replica that dropped its log joined again and holds as much.
  val droppedAndCameBack: bool =
    not(Replicas.exists(r => {
      val s = replicas.get(r)
      s.ended.index > 0 and s.log != [] and regained(s) and followed(membersOf(s.log)).contains(r)
    }))
  /// A replica that nobody told it was left out joined again: it dropped its
  /// old log as it saw so, and took the leader's.
  val cameBackUntold: bool =
    not(Replicas.exists(r => {
      val s = replicas.get(r)
      s.left > 0 and s.log.length() > s.left and not(messages.exists(m => match m { | Dismiss(d) => d.to == r | _ => false }))
    }))
  /// A replica whose disk lost everything holds a log it counts for again. No
  /// other is in so late an incarnation (see `wipe`).
  val refilledADisk: bool =
    not(Replicas.exists(r => {
      val s = replicas.get(r)
      s.recall == Whole and s.incarnation >= 10 and s.log.length() > 1
    }))
  /// A follower caught up from a snapshot it did not take itself, which
  /// replaced its log: its snapshot is its whole disk.
  val installedSnapshot: bool =
    not(Replicas.exists(r => {
      val s = replicas.get(r)
      s.role == Follower and s.base > 0 and s.disk.length() == s.base and s.leader != Nobody and replicas.get(s.leader).base == s.base
    }))
}

/// Three voters.
module n3 {
  import raft(
    Replicas = Set("n1", "n2", "n3"),
    Initial = Set("n1", "n2", "n3"),
    Values = Set("a", "b"),
    MaxTerm = 3,
    MaxLog = 4,
    Patience = 2,
  ).*

  pure val F: Entry = First

  /// n1 founds the shard; n1 and n2 stop waiting for a leader; n2 would
  /// vote for n1, which asks for the votes of term 1, and n2 grants its
  /// own.
  run electN1 =
    begin("n1")
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVote("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, damaged: false, asked: 0 }))

  pure val B1: Entry = { term: 1, payload: Blank }
  pure val A1: Entry = { term: 1, payload: Command("a") }

  /// The elected n1 appends `a` after its blank entry and sends both to
  /// n2.
  run n2TakesA =
    electN1
      .then(propose("n1", "a"))
      .then(sendAppend("n1", "n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1, A1], commit: 0, stamp: 0, incarnation: -1, whole: true }))

  /// Both disks hold `a`, and n1 commits it.
  run electAndCommitTest =
    n2TakesA
      .then(sync("n2"))
      .then(ack("n2"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))
      .then(sync("n1"))
      .then(advanceCommit("n1", 3))
      .expect(decided.get(3)._1 == A1 and decided.get(2)._1 == B1 and decided.get(1)._1 == F and safety)

  /// The leader's disk need not be among the quorum: n2's and n3's disks
  /// hold `a`, n1's does not yet, and n1 commits it.
  run commitBeforeTheLeadersSyncTest =
    n2TakesA
      .then(sendAppend("n1", "n3", 0))
      .then(receiveAppend("n3", { term: 1, from: "n1", to: "n3", prev: 0, prevTerm: 0, entries: [F, B1, A1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n2"))
      .then(sync("n3"))
      .then(ack("n2"))
      .then(ack("n3"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))
      .then(receiveAck("n1", { term: 1, from: "n3", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))
      .then(advanceCommit("n1", 3))
      .expect(replicas.get("n1").disk == [] and safety)

  /// n2 has no room for more: it answers, but tells n1 of less than it
  /// holds, once it knows that committed. n1 forgets nothing it knew.
  run aFollowerWithoutRoomTellsOfLessTest =
    electAndCommitTest
      .then(sendAppend("n1", "n2", 3))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 3, prevTerm: 1, entries: [], commit: 3, stamp: 0, incarnation: 0, whole: true }))
      .then(ackUpTo("n2", 2))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 2, stamp: 0, incarnation: 0, empty: false }))
      .expect(replicas.get("n1").matched.get("n2") == 3 and safety)

  /// What n1 has yet to commit may wait for n2, which tells of it, or not
  /// at all.
  run aFollowerTellsOfWhatIsNotCommittedTest =
    n2TakesA
      .then(sync("n2"))
      .then(ackUpTo("n2", 2))
      .fail()

  /// n2 holds `a` in memory only, so it acknowledges nothing.
  run noAckBeforeTheSyncTest =
    n2TakesA
      .then(ack("n2"))
      .fail()

  /// One follower's disk and the leader's memory are not a quorum.
  run theLeadersMemoryIsNotItsDiskTest =
    n2TakesA
      .then(sync("n2"))
      .then(ack("n2"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))
      .then(advanceCommit("n1", 3))
      .fail()

  /// A crash loses what the disk does not hold.
  run aCrashLosesTheUnsyncedTest =
    n2TakesA
      .then(crash("n2"))
      .expect(replicas.get("n2").log == [] and replicas.get("n2").term == 1 and safety)

  /// n1 commits `a` with n2 and crashes, with a machine that applied it: it
  /// puts a snapshot in place of that before it hears from anybody.
  run whatItsMachineAppliedIsCommittedTest =
    electAndCommitTest
      .then(crashApplied("n1", 3))
      .then(compact("n1", 3))
      .expect(replicas.get("n1").base == 3 and safety)

  /// n2's disk holds `a`, but it did not hear that `a` committed: no
  /// machine applied it.
  run noMachineAppliedMoreThanCommittedTest =
    electAndCommitTest
      .then(crashApplied("n2", 3))
      .fail()

  /// n1 commits `a` that n2's and n3's disks hold, and crashes before its
  /// own log does, with a state on its disk that holds `a`: it goes on after
  /// `a`.
  run aCrashRecallsWhatItsStateHoldsTest =
    commitBeforeTheLeadersSyncTest
      .then(crashApplied("n1", 3))
      .expect(replicas.get("n1").base == 3 and replicas.get("n1").disk == [F, B1, A1] and safety)

  /// A stale message does not cut what a later one appended: n2 holds
  /// the blank entry, `a` and `b`, and takes the message that sent the
  /// first two once more.
  run aStaleAppendCutsNothingTest =
    n2TakesA
      .then(propose("n1", "b"))
      .then(sendAppend("n1", "n2", 3))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 3, prevTerm: 1, entries: [{ term: 1, payload: Command("b") }], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1, A1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .expect(replicas.get("n2").log.length() == 4)

  /// n2 voted for n1 in term 1 and grants n3 nothing in it.
  run oneVoteATermTest =
    electN1
      .then(timeout("n2"))
      .then(receiveVoteRequest("n2", { term: 1, from: "n3", lastTerm: 0, lastIndex: 0, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .expect(messages.contains(Vote({ term: 1, from: "n2", to: "n3", verdict: Refused, damaged: false, asked: 0 })))

  /// n1 commits `a` with n2; once n2 stops waiting for n1, it would not
  /// vote for n3, whose log is empty, nor does it.
  run anOutOfDateCandidateGetsNoVoteTest =
    electAndCommitTest
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(receivePreVote("n2", { term: 2, from: "n3", lastTerm: 0, lastIndex: 0, founding: false, incarnation: 0 }))
      .expect(messages.contains(PreVoted({ term: 1, from: "n2", to: "n3", verdict: Refused, forgot: false, damaged: false, incarnation: 0, asked: 0 })))
      .then(receiveVoteRequest("n2", { term: 2, from: "n3", lastTerm: 0, lastIndex: 0, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .expect(messages.contains(Vote({ term: 2, from: "n2", to: "n3", verdict: Refused, damaged: false, asked: 0 })))

  /// n2 follows n1: it would vote for nobody, and reads no request for
  /// votes, not even its term.
  run aFollowerVotesForNobodyTest =
    electAndCommitTest
      .then(receivePreVote("n2", { term: 2, from: "n3", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 0 }))
      .expect(messages.contains(PreVoted({ term: 1, from: "n2", to: "n3", verdict: Refused, forgot: false, damaged: false, incarnation: 0, asked: 0 })))
      .then(receiveVoteRequest("n2", { term: 2, from: "n3", lastTerm: 1, lastIndex: 3, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .fail()

  /// n2 waits for n1, and a later term it hears of, from an answer to a
  /// request it never made, does not stop it waiting.
  run aFollowerWaitsInALaterTermTest =
    electAndCommitTest
      .then(receiveVote("n2", { term: 2, from: "n3", to: "n2", verdict: Refused, damaged: false, asked: 0 }))
      .expect(replicas.get("n2").term == 2)
      .then(receiveVoteRequest("n2", { term: 2, from: "n3", lastTerm: 1, lastIndex: 3, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .fail()

  /// n2 comes back from a crash and waits before it votes.
  run aReplicaThatComesBackWaitsTest =
    electAndCommitTest
      .then(crash("n2"))
      .then(receiveVoteRequest("n2", { term: 2, from: "n3", lastTerm: 1, lastIndex: 3, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .fail()

  /// A replica that nobody founded and no leader sent anything stands
  /// for nothing: it only stops waiting.
  run aReplicaNobodyFoundedStandsForNothingTest =
    init
      .then(timeout("n3"))
      .expect(replicas.get("n3").role == Follower and not(replicas.get("n3").waits) and messages == Set())

  /// The shard is founded once: n2 cannot found it after n1.
  run aShardIsFoundedOnceTest =
    init.then(found("n1")).then(found("n2")).fail()

  /// Nor seeded after it was seeded or founded, nor founded after it was
  /// seeded.
  run aShardIsSeededOnceTest =
    init.then(seed("n1")).then(seed("n2")).fail()

  run aFoundedShardIsNotSeededTest =
    init.then(found("n1")).then(seed("n2")).fail()

  run aSeededShardIsNotFoundedTest =
    init.then(seed("n1")).then(found("n2")).fail()

  /// A seeded replica holds its seed committed, on disk, and stands for
  /// the voters it names.
  run aSeededReplicaStandsTest =
    init
      .then(seed("n2"))
      .expect(decided.get(1) == (F, 0) and replicas.get("n2").commit == 1 and durability)
      // It waits as a replica that just started does.
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .expect(replicas.get("n2").role == PreCandidate)

  /// The seeded n1 leads term 1 and commits its blank entry with n2,
  /// which takes the seed from n1's snapshot.
  run aSeededShardCommitsTest =
    init
      .then(seed("n1"))
      .then(pass)
      .then(pass)
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVote("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, damaged: false, asked: 0 }))
      .then(receiveSnapshot("n2", { term: 1, from: "n1", to: "n2", base: 1, state: [F] }))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 1, prevTerm: 0, entries: [B1], commit: 1, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n2"))
      .then(ack("n2"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 2, stamp: 0, incarnation: 0, empty: false }))
      .then(sync("n1"))
      .then(advanceCommit("n1", 2))
      .expect(decided.get(2) == (B1, 1) and decided.get(1) == (F, 0) and safety)

  /// A replica that stops waiting asks first: its term stays.
  run aPreVoteStartsNoTermTest =
    init
      .then(found("n3"))
      .then(timeout("n3"))
      .expect(replicas.get("n3").term == 0 and replicas.get("n3").role == PreCandidate)

  /// n3 asks for term 1 and n2, in term 3, refuses: n3 takes term 3, so
  /// that it asks for term 4 next.
  run aRefusalOfALaterTermIsTakenTest =
    init
      .then(found("n3"))
      .then(timeout("n3"))
      .then(receivePreVoted("n3", { term: 3, from: "n2", to: "n3", verdict: Refused, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .expect(all {
        replicas.get("n3").term == 3,
        replicas.get("n3").role == Follower,
        not(replicas.get("n3").waits),
      })

  /// n2 stops waiting for n1 and asks, then hears from n1 again: an
  /// answer that comes late makes it stand no more.
  run aFollowerCountsNoLatePreVoteTest =
    electAndCommitTest
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 3, prevTerm: 1, entries: [], commit: 3, stamp: 0, incarnation: -1, whole: true }))
      .then(receivePreVoted("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .fail()

  /// n1 holds a lease once n2 echoed its stamp and n1 committed an entry
  /// of its term, until `Patience` passed since the stamp.
  run aLeaderHoldsALeaseUntilThePatiencePassesTest =
    n2TakesA
      .then(sync("n2"))
      .then(ack("n2"))
      .expect(messages.contains(Ack({ term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false })))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))
      .expect(not(holdsLease("n1")))
      .then(sync("n1"))
      .then(advanceCommit("n1", 3))
      .expect(holdsLease("n1"))
      .then(pass)
      .expect(holdsLease("n1"))
      .then(pass)
      .expect(not(holdsLease("n1")))

  /// n2 echoed n1's stamp: it waits out the lease before it stands.
  run aFollowerWaitsOutTheLeaseTest =
    electAndCommitTest
      .then(pass)
      .then(timeout("n2"))
      .fail()

  /// n2 comes back from a crash and waits as if it had just heard from
  /// n1, whose stamp it may have echoed.
  run aReplicaThatComesBackWaitsOutTheLeaseTest =
    electAndCommitTest
      .then(pass)
      .then(crash("n2"))
      .then(pass)
      .then(timeout("n2"))
      .fail()

  /// n1 appends `a` in term 1 and syncs it, n2 syncs it too, then n2 leads
  /// term 2 (n3 votes). Entries of an earlier term on a quorum's disks are
  /// not committed by counting: the leader of term 2 commits only up to
  /// one of its own, and the earlier ones with it.
  run anOldEntryIsNotCommittedByCountingTest =
    n2TakesA
      .then(sync("n1"))
      .then(sync("n2"))
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(receivePreVoted("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(timeout("n3"))
      .then(receiveVoteRequest("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVote("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, damaged: false, asked: 0 }))
      .then(sendAppend("n2", "n3", 0))
      .then(receiveAppend("n3", { term: 2, from: "n2", to: "n3", prev: 0, prevTerm: 0, entries: [F, B1, A1, { term: 2, payload: Blank }], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n3"))
      .then(ack("n3"))
      .then(receiveAck("n2", { term: 2, from: "n3", to: "n2", index: 4, stamp: 0, incarnation: 0, empty: false }))
      .then(advanceCommit("n2", 3))
      .fail()

  /// n2 voted for n1 in term 1 and crashed: it still grants n3 nothing in
  /// term 1.
  run aCrashKeepsTheVoteTest =
    electN1
      .then(crash("n2"))
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(receiveVoteRequest("n2", { term: 1, from: "n3", lastTerm: 0, lastIndex: 0, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .expect(messages.contains(Vote({ term: 1, from: "n2", to: "n3", verdict: Refused, damaged: false, asked: 0 })))

  /// n1 commits `a` with n2 and puts it in a snapshot.
  run n1Compacts =
    electAndCommitTest.then(compact("n1", 3))

  /// A replica keeps in its snapshot only what it knows committed.
  run aSnapshotHoldsOnlyTheCommittedTest =
    n2TakesA.then(sync("n1")).then(compact("n1", 1)).fail()

  /// A leader reads nothing inside its snapshot: it sends n3, whose log is
  /// empty, the snapshot instead of the entries.
  run noAppendFromInsideTheSnapshotTest =
    n1Compacts.then(sendAppend("n1", "n3", 0)).fail()

  /// n3, whose log is empty, takes the snapshot, which is on its disk and
  /// committed at once, and acknowledges it.
  run aSnapshotCatchesUpAFollowerTest =
    n1Compacts
      .then(sendSnapshot("n1", "n3"))
      .then(receiveSnapshot("n3", { term: 1, from: "n1", to: "n3", base: 3, state: [F, B1, A1] }))
      .expect(and {
        replicas.get("n3").log == [F, B1, A1],
        replicas.get("n3").disk == [F, B1, A1],
        replicas.get("n3").commit == 3,
        replicas.get("n3").base == 3,
        safety,
      })
      .then(ack("n3"))
      .expect(messages.contains(Ack({ term: 1, from: "n3", to: "n1", index: 3, stamp: -1, incarnation: 0, empty: false })))

  /// n2 took `b` after `a` and acknowledged it; the snapshot up to `a`,
  /// which comes late, keeps `b`.
  run aLateSnapshotKeepsTheEntriesAfterItTest =
    n1Compacts
      .then(sendSnapshot("n1", "n2"))
      .then(propose("n1", "b"))
      .then(sendAppend("n1", "n2", 3))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 3, prevTerm: 1, entries: [{ term: 1, payload: Command("b") }], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n2"))
      .then(receiveSnapshot("n2", { term: 1, from: "n1", to: "n2", base: 3, state: [F, B1, A1] }))
      .expect(and {
        replicas.get("n2").log.length() == 4,
        replicas.get("n2").disk.length() == 4,
        replicas.get("n2").commit == 3,
        replicas.get("n2").base == 0,
        safety,
      })

  /// n1 commits `a` before its own disk holds it: it keeps the entries
  /// until its disk does.
  run aReplicaCompactsOnlyWhatItsDiskHoldsTest =
    commitBeforeTheLeadersSyncTest.then(compact("n1", 3)).fail()

  /// A crash keeps the snapshot, committed.
  run aCrashKeepsTheSnapshotTest =
    n1Compacts
      .then(crash("n1"))
      .expect(replicas.get("n1").commit == 3 and replicas.get("n1").base == 3 and safety)

  /// n1 and n2 keep their logs loose, and their disks hold what comes before
  /// `a`: n2 acknowledges `a` from memory, and n1 counts its own log, so n1
  /// commits `a` with no disk holding it.
  run looseCommitTest =
    electN1
      .then(loosen("n1"))
      .then(loosen("n2"))
      .then(sendAppend("n1", "n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n1"))
      .then(sync("n2"))
      .then(propose("n1", "a"))
      .then(sendAppend("n1", "n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1, A1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(ack("n2"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))
      .then(advanceCommit("n1", 3))
      .expect(decided.get(3)._1 == A1 and replicas.get("n2").disk == [F, B1] and safety)

  /// A loose replica acknowledges the members the shard was founded with,
  /// and what follows them, only once its disk holds them: others act on a
  /// change of members, so no power loss may take it back.
  run aLooseReplicaAcknowledgesNoUnsyncedChangeTest =
    electN1
      .then(loosen("n1"))
      .then(loosen("n2"))
      .then(propose("n1", "a"))
      .then(sendAppend("n1", "n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1, A1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .expect(held(replicas.get("n2")) == 0)
      .then(sync("n2"))
      .then(ack("n2"))
      .expect(messages.contains(Ack({ term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false })))

  /// A loose replica that crashes may have lost what it acknowledged: it
  /// forgot, even if, as n2 here, it synced it all.
  run aLooseCrashForgetsTest =
    looseCommitTest
      .then(sync("n2"))
      .then(crash("n2"))
      .expect(replicas.get("n2").recall == Forgetful and safety)

  /// What it does not sync, it loses.
  run aLooseCrashLosesTheUnsyncedTest =
    looseCommitTest
      .then(crash("n2"))
      .expect(replicas.get("n2").recall == Forgetful and replicas.get("n2").log == [F, B1] and safety)

  /// The state of n1, which applied `a`, reached its disk, and its log did
  /// not: n1 goes on after `a`, and keeps it.
  run aStateAheadOfItsLogTakesItsPlaceTest =
    looseCommitTest
      .then(crashApplied("n1", 3))
      .expect(and {
        replicas.get("n1").recall == Forgetful,
        replicas.get("n1").disk == [F, B1, A1],
        replicas.get("n1").base == 3,
        safety,
      })

  /// n2 forgot and stopped waiting for a leader.
  run n2Forgot =
    aLooseCrashForgetsTest
      .then(pass)
      .then(pass)
      .then(timeout("n2"))

  /// A replica that forgot votes for nobody: it could otherwise elect a
  /// leader that lacks what it acknowledged.
  run aForgetfulReplicaVotesForNobodyTest =
    n2Forgot
      .then(receiveVoteRequest("n2", { term: 2, from: "n3", lastTerm: 1, lastIndex: 3, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .expect(messages.contains(Vote({ term: 2, from: "n2", to: "n3", verdict: Refused, damaged: false, asked: 0 })))

  /// Nor would it.
  run aForgetfulReplicaWouldVoteForNobodyTest =
    n2Forgot
      .then(receivePreVote("n2", { term: 2, from: "n3", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 0 }))
      .expect(messages.contains(PreVoted({ term: 2, from: "n2", to: "n3", verdict: Refused, forgot: true, damaged: false, incarnation: 2, asked: 0 })))

  /// Nor does it stand on grants alone: n1 neither granted nor forgot.
  run aForgetfulReplicaStandsOnNoGrantTest =
    n2Forgot
      .expect(replicas.get("n2").role == PreCandidate)
      .then(receivePreVoted("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 2 }))
      .expect(replicas.get("n2").role == PreCandidate)

  /// n2 forgot `a`, which n1 counted it for: an append n1 sent before it
  /// heard from n2's new incarnation leaves n2 forgetful, and n1 may
  /// commit `b` on the acknowledgement n2 sent before it crashed.
  run aStaleAppendLeavesItForgetfulTest =
    looseCommitTest
      .then(propose("n1", "b"))
      .then(sendAppend("n1", "n2", 3))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 3, prevTerm: 1, entries: [{ term: 1, payload: Command("b") }], commit: 3, stamp: 0, incarnation: 0, whole: true }))
      .then(ack("n2"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 4, stamp: 0, incarnation: 0, empty: false }))
      .then(crash("n2"))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1, A1], commit: 0, stamp: 0, incarnation: 0, whole: true }))
      .then(advanceCommit("n1", 4))
      .expect(replicas.get("n2").recall == Forgetful and safety)

  /// Once n1 heard from n2's new incarnation, what n2 told before counts
  /// for nothing.
  run aNewIncarnationReplacesWhatTheOldToldTest =
    aStaleAppendLeavesItForgetfulTest
      .then(ack("n2"))
      .expect(messages.contains(Ack({ term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 2, empty: false })))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 2, empty: false }))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 4, stamp: 0, incarnation: 0, empty: false }))
      .expect(replicas.get("n1").matched.get("n2") == 3)

  /// An append that stops short of what n1 counted n2 for tells n2 nothing
  /// of the rest: n2 still forgets.
  run anAppendThatStopsShortLeavesItForgetfulTest =
    aNewIncarnationReplacesWhatTheOldToldTest
      .then(sendPiece("n1", "n2", 2, 3))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [A1], commit: 4, stamp: 0, incarnation: 2, whole: false }))
      .expect(messages.contains(Append({ term: 1, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [A1], commit: 4, stamp: 0, incarnation: 2, whole: false })))
      .expect(replicas.get("n2").recall == Forgetful and replicas.get("n2").log.length() == 3 and safety)

  /// An append n1 sends once it heard from n2's new incarnation brings n2
  /// all n1 counted it for: n2 no longer forgets.
  run aForgetfulReplicaCatchesUpTest =
    aNewIncarnationReplacesWhatTheOldToldTest
      .then(sendAppend("n1", "n2", 3))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 3, prevTerm: 1, entries: [{ term: 1, payload: Command("b") }], commit: 4, stamp: 0, incarnation: 2, whole: true }))
      .expect(replicas.get("n2").recall == Whole and replicas.get("n2").log.length() == 4 and safety)

  /// A loose replica keeps its log on disk again only once its disk
  /// holds it all.
  run aReplicaTightensOnceSyncedTest =
    looseCommitTest
      .then(tighten("n2"))
      .fail()

  /// The disk of n2 lost `a`, which n1 committed with it: n2 votes for
  /// nobody but a revival, and says that it lost something.
  run aDamagedReplicaVotesForNobodyTest =
    electAndCommitTest
      .then(damage("n2", 2))
      .expect(replicas.get("n2").recall == Damaged and replicas.get("n2").log == [F, B1] and safety)
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(receivePreVote("n2", { term: 2, from: "n3", lastTerm: 1, lastIndex: 2, founding: false, incarnation: 0 }))
      .expect(messages.contains(PreVoted({ term: 2, from: "n2", to: "n3", verdict: Refused, forgot: true, damaged: true, incarnation: 2, asked: 0 })))
      .then(receiveVoteRequest("n2", { term: 2, from: "n3", lastTerm: 1, lastIndex: 2, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .expect(messages.contains(Vote({ term: 2, from: "n2", to: "n3", verdict: Refused, damaged: false, asked: 0 })))
      .then(receiveVoteRequest("n2", { term: 2, from: "n3", lastTerm: 1, lastIndex: 2, revive: true, handed: false, met: Set(("n2", 2)), incarnation: 0 }))
      .expect(messages.contains(Vote({ term: 2, from: "n2", to: "n3", verdict: Granted, damaged: true, asked: 0 })))

  /// n1 brings the damaged n2 up to its log: n2 is whole once its disk
  /// holds it.
  run aDamagedReplicaIsWholeOnceSyncedTest =
    electAndCommitTest
      .then(damage("n2", 2))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 0, stamp: 0, incarnation: 2, empty: false }))
      .then(sendAppend("n1", "n2", 2))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [A1], commit: 3, stamp: 0, incarnation: 2, whole: true }))
      .expect(replicas.get("n2").recall == Damaged and replicas.get("n2").log.length() == 3)
      .then(sync("n2"))
      .expect(replicas.get("n2").recall == Whole and safety)

  /// An append that names n2's incarnation, and one after it that does
  /// not: n2 is whole once its disk holds what the first brought.
  run aDamagedReplicaIsWholeOnlyByWhatNamedItTest =
    electAndCommitTest
      .then(damage("n2", 2))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [A1], commit: 3, stamp: 0, incarnation: 0, whole: true }))
      .then(sync("n2"))
      .expect(replicas.get("n2").recall == Damaged and safety)
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 3, prevTerm: 1, entries: [], commit: 3, stamp: 0, incarnation: 2, whole: true }))
      .expect(replicas.get("n2").recall == Whole and safety)

  /// The disks of n1 and n2 lost `a`, and n3 never held it. Every voter
  /// answers, but a quorum lost something: nobody stands.
  run aQuorumOfDamagedDisksRevivesNothingTest =
    electAndCommitTest
      .then(damage("n1", 2))
      .then(damage("n2", 2))
      .then(pass)
      .then(pass)
      .then(timeout("n1"))
      .then(receivePreVoted("n1", { term: 2, from: "n2", to: "n1", verdict: Refused, forgot: true, damaged: true, incarnation: 2, asked: 2 }))
      .then(receivePreVoted("n1", { term: 2, from: "n3", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 2 }))
      .expect(replicas.get("n1").role == PreCandidate and safety)

  /// n2, which committed `a` with n1, lost its whole disk: it votes for
  /// nobody, and n1 counts nothing it holds.
  run anEmptyReplicaCountsForNothingTest =
    electAndCommitTest
      .then(wipe("n2", 0))
      .expect(replicas.get("n2").recall == Empty and replicas.get("n2").log == [] and safety)
      .then(timeout("n3"))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1, A1], commit: 3, stamp: 0, incarnation: 0, whole: true }))
      .then(sync("n2"))
      .then(ack("n2"))
      .expect(messages.contains(Ack({ term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 10, empty: true })))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 10, empty: true }))
      .expect(replicas.get("n1").matched.get("n2") == 0 and replicas.get("n1").stamps.get("n2") == -1)

  /// A leader names an incarnation n2 may have been in before its disk lost
  /// everything: n2 goes on in one that no leader heard of, and is empty.
  run anEmptyReplicaTakesNoIncarnationNamedTest =
    electAndCommitTest
      .then(wipe("n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1, A1], commit: 3, stamp: 0, incarnation: 12, whole: true }))
      .then(sync("n2"))
      .expect(replicas.get("n2").incarnation == 13 and replicas.get("n2").recall == Empty and safety)

  /// n1 names n2's incarnation only once its disk and n3's hold the entry it
  /// appended when it heard of that, and n2 is whole then.
  run anEmptyReplicaIsWholeOnceVouchedForTest =
    anEmptyReplicaCountsForNothingTest
      .expect(replicas.get("n1").log == [F, B1, A1, B1])
      .then(sendAppend("n1", "n2", 3))
      .expect(messages.contains(Append({ term: 1, from: "n1", to: "n2", prev: 3, prevTerm: 1, entries: [B1], commit: 3, stamp: 0, incarnation: -1, whole: true })))
      .then(receiveAck("n1", { term: 1, from: "n3", to: "n1", index: 4, stamp: 0, incarnation: 0, empty: false }))
      .then(sendAppend("n1", "n2", 3))
      .expect(not(messages.exists(m => match m { | Append(a) => a.incarnation == 10 | _ => false })))
      .then(sync("n1"))
      .then(sendAppend("n1", "n2", 3))
      .expect(messages.contains(Append({ term: 1, from: "n1", to: "n2", prev: 3, prevTerm: 1, entries: [B1], commit: 3, stamp: 0, incarnation: 10, whole: true })))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 3, prevTerm: 1, entries: [B1], commit: 3, stamp: 0, incarnation: 10, whole: true }))
      .expect(replicas.get("n2").recall == Empty)
      .then(sync("n2"))
      .expect(replicas.get("n2").recall == Whole and safety)

  /// n1 founds the shard: the empty n2 votes for it and is whole, and n1
  /// sends its log once its disk holds its own first entry.
  run aShardIsFoundedOnEmptyReplicasTest =
    init
      .then(found("n1"))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: true, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(("n2", 0)), incarnation: 0 }))
      .expect(replicas.get("n2").recall == Whole)
      .then(receiveVote("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, damaged: false, asked: 0 }))
      .expect(replicas.get("n1").role == Leader and replicas.get("n1").recall == Founding and safety)
      .then(sync("n1"))
      .expect(replicas.get("n1").recall == Whole)
      .then(sendAppend("n1", "n2", 0))

  /// The elected founder sends nothing before its disk holds its own first
  /// entry: it could found the shard again otherwise.
  run aFounderSendsNothingBeforeItSyncsTest =
    init
      .then(found("n1"))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: true, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(("n2", 0)), incarnation: 0 }))
      .then(receiveVote("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, damaged: false, asked: 0 }))
      .then(sendAppend("n1", "n2", 0))
      .fail()

  /// n2 voted for the founder n1, which stops before its disk holds the first
  /// entry: nobody holds anything again.
  run theFounderStops =
    init
      .then(found("n1"))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: true, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(("n2", 0)), incarnation: 0 }))
      .then(crash("n1"))
      .expect(unfounded and replicas.get("n2").recall == Whole)

  /// The founder that stopped founds the shard again.
  run aFounderThatStoppedFoundsAgainTest =
    theFounderStops.then(found("n1"))

  /// n2, which voted for it, does not: it is whole.
  run aVoterOfTheFounderFoundsNothingTest =
    theFounderStops.then(found("n2")).fail()

  /// Replicas that each start from the seed of a split are whole, and an
  /// empty one votes for none of them: n1 and n2 elect n1.
  run aSplitStartsWholeReplicasTest =
    init
      .then(sprout("n1"))
      .then(sprout("n2"))
      .then(timeout("n1"))
      .then(timeout("n3"))
      .then(receivePreVote("n3", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .expect(messages.contains(PreVoted({ term: 1, from: "n3", to: "n1", verdict: Refused, forgot: true, damaged: true, incarnation: 0, asked: 0 })))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .expect(replicas.get("n1").role == Candidate and safety)

  /// n2 started from its seed and lost its disk: it starts from no seed
  /// again.
  run aWipedReplicaStartsFromNoSeedTest =
    init.then(sprout("n1")).then(sprout("n2")).then(wipe("n2", 0)).then(sprout("n2")).fail()

  /// n2 told the founder n1 that it would vote for it, and lost its disk
  /// before the request came: it does not read it as whole.
  run anOldRequestToFoundMakesNoReplicaWholeTest =
    init
      .then(found("n1"))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: true, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(("n2", 0)), incarnation: 0 }))
      .then(wipe("n2", 0))
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(("n2", 0)), incarnation: 0 }))
      .expect(replicas.get("n2").recall == Empty and replicas.get("n2").voted == Nobody and safety)

  /// The founder n1 follows n2, whom the others elected: it is as empty as
  /// any other then.
  run aFounderThatFollowsIsEmptyTest =
    init
      .then(seed("n1"))
      .then(receiveSnapshot("n1", { term: 1, from: "n2", to: "n1", base: 1, state: [F] }))
      .expect(replicas.get("n1").recall == Empty and safety)

  /// n2 takes `a` and says so, but its disk holds only what it held before:
  /// a later leader cuts `a`, and what its disk holds makes it whole of
  /// nothing.
  run aCutLogHealsNothingTest =
    electAndCommitTest
      .then(damage("n2", 2))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [A1], commit: 2, stamp: 0, incarnation: 2, whole: true }))
      .expect(replicas.get("n2").healing == 3)
      .then(receiveAppend("n2", { term: 2, from: "n3", to: "n2", prev: 2, prevTerm: 1, entries: [{ term: 2, payload: Blank }, { term: 2, payload: Command("b") }], commit: 2, stamp: 0, incarnation: 0, whole: true }))
      .then(sync("n2"))
      .expect(replicas.get("n2").recall == Damaged)

  /// Every voter crashed while loose, n1 after it synced `a`: they all
  /// forgot.
  run allForget =
    looseCommitTest
      .then(loosen("n3"))
      .then(sync("n1"))
      .then(crash("n1"))
      .then(crash("n2"))
      .then(crash("n3"))
      .then(pass)
      .then(pass)
      .then(timeout("n1"))
      .then(receivePreVote("n2", { term: 2, from: "n1", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 2 }))
      .then(receivePreVoted("n1", { term: 2, from: "n2", to: "n1", verdict: Refused, forgot: true, damaged: false, incarnation: 2, asked: 2 }))

  /// n1, the most up to date, stands once every voter said it forgot,
  /// and every voter's vote revives the shard under it.
  run aShardEveryVoterForgotRevivesTest =
    allForget
      .then(receivePreVote("n3", { term: 2, from: "n1", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 2 }))
      .then(receivePreVoted("n1", { term: 2, from: "n3", to: "n1", verdict: Refused, forgot: true, damaged: false, incarnation: 2, asked: 2 }))
      .then(receiveVoteRequest("n2", { term: 2, from: "n1", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Set(("n2", 2), ("n3", 2)), incarnation: 2 }))
      .then(receiveVoteRequest("n3", { term: 2, from: "n1", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Set(("n2", 2), ("n3", 2)), incarnation: 2 }))
      .then(receiveVote("n1", { term: 2, from: "n2", to: "n1", verdict: Granted, damaged: false, asked: 2 }))
      // A quorum does not revive it.
      .expect(replicas.get("n1").role == Candidate)
      .then(receiveVote("n1", { term: 2, from: "n3", to: "n1", verdict: Granted, damaged: false, asked: 2 }))
      .expect(and {
        replicas.get("n1").role == Leader,
        replicas.get("n1").recall == Whole,
        decided.get(3)._1 == A1,
        safety,
      })

  /// Every voter forgot, and n2 holds the members of the shard in memory
  /// only as they elect it: it forgets until its disk holds them, as a crash
  /// would take them back.
  run aRevivedLeaderThatForgotIsWholeOnceItsDiskHoldsAChangeTest =
    electN1
      .then(loosen("n1"))
      .then(loosen("n2"))
      .then(loosen("n3"))
      .then(sync("n1"))
      .then(crash("n2"))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(crash("n1"))
      .then(crash("n3"))
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(receivePreVote("n1", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, founding: false, incarnation: 2 }))
      .then(receivePreVote("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, founding: false, incarnation: 2 }))
      .then(receivePreVoted("n2", { term: 2, from: "n1", to: "n2", verdict: Refused, forgot: true, damaged: false, incarnation: 2, asked: 2 }))
      .then(receivePreVoted("n2", { term: 2, from: "n3", to: "n2", verdict: Refused, forgot: true, damaged: false, incarnation: 2, asked: 2 }))
      .then(receiveVoteRequest("n1", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, revive: true, handed: false, met: Set(("n1", 2), ("n3", 2)), incarnation: 2 }))
      .then(receiveVoteRequest("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, revive: true, handed: false, met: Set(("n1", 2), ("n3", 2)), incarnation: 2 }))
      .then(receiveVote("n2", { term: 2, from: "n1", to: "n2", verdict: Granted, damaged: false, asked: 2 }))
      .then(receiveVote("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, damaged: false, asked: 2 }))
      .expect(replicas.get("n2").role == Leader and replicas.get("n2").recall == Forgetful)
      .then(sync("n2"))
      .expect(replicas.get("n2").recall == Whole and safety)

  /// Two voters that forgot are not every voter: n1 does not stand.
  run aRevivalTakesEveryVoterTest =
    allForget
      .expect(replicas.get("n1").role == PreCandidate)

  /// n1 and n2 crashed while loose, n2 after it synced `a`: n2 stands for
  /// a revival once n1 forgot too and n3, which never forgot, would vote
  /// for it, and keeps `a`.
  run aRevivalTakesForgetfulAndWholeVotersTest =
    aLooseCrashForgetsTest
      .then(crash("n1"))
      .then(pass)
      .then(pass)
      .then(timeout("n3"))
      .then(timeout("n2"))
      .then(receivePreVote("n1", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 2 }))
      .then(receivePreVoted("n2", { term: 2, from: "n1", to: "n2", verdict: Refused, forgot: true, damaged: false, incarnation: 2, asked: 2 }))
      .then(receivePreVote("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 2 }))
      .then(receivePreVoted("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 2 }))
      .expect(replicas.get("n2").role == Candidate and replicas.get("n2").reviving)
      .then(receiveVoteRequest("n1", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Set(("n1", 2), ("n3", 0)), incarnation: 2 }))
      .then(receiveVoteRequest("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Set(("n1", 2), ("n3", 0)), incarnation: 2 }))
      .then(receiveVote("n2", { term: 2, from: "n1", to: "n2", verdict: Granted, damaged: false, asked: 2 }))
      .then(receiveVote("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, damaged: false, asked: 2 }))
      .expect(and {
        replicas.get("n2").role == Leader,
        decided.get(3)._1 == A1,
        safety,
      })

  /// n3's disk lost all it held, its vote among it, and n3 votes for n2's
  /// revival. That makes n2 the leader, but not n3 whole: it still does not
  /// know what it voted for before.
  run aRevivalMakesNoEmptyVoterWholeTest =
    aLooseCrashForgetsTest
      .then(crash("n1"))
      .then(wipe("n3", 0))
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(receivePreVote("n1", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 2 }))
      .then(receivePreVoted("n2", { term: 2, from: "n1", to: "n2", verdict: Refused, forgot: true, damaged: false, incarnation: 2, asked: 2 }))
      .then(receivePreVote("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 2 }))
      .then(receivePreVoted("n2", { term: 2, from: "n3", to: "n2", verdict: Refused, forgot: true, damaged: true, incarnation: 10, asked: 2 }))
      .expect(replicas.get("n2").role == Candidate and replicas.get("n2").reviving)
      .then(receiveVoteRequest("n1", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Set(("n1", 2), ("n3", 10)), incarnation: 2 }))
      .then(receiveVoteRequest("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Set(("n1", 2), ("n3", 10)), incarnation: 2 }))
      .expect(replicas.get("n3").voted == "n2" and replicas.get("n3").recall == Empty)
      .then(receiveVote("n2", { term: 2, from: "n1", to: "n2", verdict: Granted, damaged: false, asked: 2 }))
      .then(receiveVote("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, damaged: true, asked: 2 }))
      .expect(replicas.get("n2").role == Leader and safety)

  pure val Handed: { term: int, from: str, to: str } = { term: 1, from: "n1", to: "n2" }

  /// n1, which holds a lease, hands its lead to n2, whose disk holds all
  /// of n1's log, and steps down: n2 stands in term 2 at once, and n3,
  /// which waits for a leader, votes for it.
  run handedToN2 =
    electAndCommitTest
      .expect(holdsLease("n1"))
      .then(handOver("n1", "n2"))
      .expect(replicas.get("n1").role == Follower and not(holdsLease("n1")))
      .then(receiveHandover("n2", Handed))
      .expect(replicas.get("n2").role == Candidate and replicas.get("n2").term == 2)

  /// n3 waits for a leader and votes for n2 alone: the leader of term 1
  /// handed n2 its lead.
  run aHandoverElectsTheVoterWhileTheOthersWaitTest =
    handedToN2
      .expect(replicas.get("n3").waits)
      .then(receiveVoteRequest("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, revive: false, handed: true, met: Set(), incarnation: 0 }))
      .then(receiveVote("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, damaged: false, asked: 0 }))
      .expect(and {
        replicas.get("n2").role == Leader,
        decided.get(3)._1 == A1,
        safety,
      })

  /// The leader hands its lead only to a voter whose disk holds its whole
  /// log: n2 has not acknowledged `b`.
  run aHandoverWaitsForTheVoterToHoldTheLogTest =
    electAndCommitTest
      .then(propose("n1", "b"))
      .then(handOver("n1", "n2"))
      .fail()

  /// The leader hands its lead only once an entry of its term is
  /// committed: n2's disk holds n1's log, which n1 has not committed.
  run aHandoverWaitsForTheLeaderToSettleTest =
    n2TakesA
      .then(sync("n2"))
      .then(ack("n2"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))
      .expect(replicas.get("n1").matched.get("n2") == 3)
      .then(handOver("n1", "n2"))
      .fail()

  /// The leader that handed its lead takes no write.
  run aLeaderThatHandedTakesNoWriteTest =
    electAndCommitTest
      .then(handOver("n1", "n2"))
      .then(propose("n1", "b"))
      .fail()

  /// Only the leader n2 follows makes it stand: n3 does not lead.
  run onlyTheLeaderMakesAFollowerStandTest =
    electAndCommitTest
      .then(handOver("n1", "n2"))
      .then(receiveHandover("n2", { term: 1, from: "n3", to: "n2" }))
      .fail()

  /// n1 founds the shard, and n3 votes for it in term 2; both lose their
  /// disks before n1 hears of it. n2 founds the shard then, and commits `a`
  /// with n3. What n3 told n1 before counts for nothing: n1 would stand on
  /// it, and lead without `a`.
  run aWipedFounderCountsNoVoteOfBeforeTest =
    init
      .then(found("n1"))
      .then(timeout("n1"))
      .then(timeout("n3"))
      .then(receivePreVote("n3", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: true, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n3", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n3", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(("n3", 0)), incarnation: 0 }))
      .then(timeout("n1"))
      .then(receivePreVote("n3", { term: 2, from: "n1", lastTerm: 0, lastIndex: 1, founding: true, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 2, from: "n3", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n3", { term: 2, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(("n3", 0)), incarnation: 0 }))
      .expect(replicas.get("n3").voted == "n1" and replicas.get("n3").term == 2 and elected == Set())
      .then(wipe("n1", 0))
      .then(wipe("n3", 0))
      .then(found("n2"))
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(receivePreVote("n3", { term: 1, from: "n2", lastTerm: 0, lastIndex: 1, founding: true, incarnation: 0 }))
      .then(receivePreVoted("n2", { term: 1, from: "n3", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 10, asked: 0 }))
      .then(receiveVoteRequest("n3", { term: 1, from: "n2", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(("n3", 10)), incarnation: 0 }))
      .then(receiveVote("n2", { term: 1, from: "n3", to: "n2", verdict: Granted, damaged: false, asked: 0 }))
      .then(sync("n2"))
      .then(sendAppend("n2", "n1", 0))
      .then(receiveAppend("n1", { term: 1, from: "n2", to: "n1", prev: 0, prevTerm: 0, entries: [F, B1], commit: 0, stamp: 2, incarnation: -1, whole: true }))
      .then(sync("n1"))
      .then(ack("n1"))
      .then(receiveAck("n2", { term: 1, from: "n1", to: "n2", index: 2, stamp: 2, incarnation: 10, empty: true }))
      .then(sync("n2"))
      .then(pass)
      .then(sendAppend("n2", "n3", 0))
      .then(receiveAppend("n3", { term: 1, from: "n2", to: "n3", prev: 0, prevTerm: 0, entries: [F, B1, B1], commit: 0, stamp: 3, incarnation: -1, whole: true }))
      .then(sync("n3"))
      .then(ack("n3"))
      .then(receiveAck("n2", { term: 1, from: "n3", to: "n2", index: 3, stamp: 3, incarnation: 10, empty: false }))
      .then(sendAppend("n2", "n1", 2))
      .then(receiveAppend("n1", { term: 1, from: "n2", to: "n1", prev: 2, prevTerm: 1, entries: [B1], commit: 0, stamp: 3, incarnation: 10, whole: true }))
      .then(sync("n1"))
      .expect(replicas.get("n1").recall == Whole and safety)
      .then(propose("n2", "a"))
      .then(sync("n2"))
      .then(sendAppend("n2", "n3", 3))
      .then(receiveAppend("n3", { term: 1, from: "n2", to: "n3", prev: 3, prevTerm: 1, entries: [A1], commit: 0, stamp: 3, incarnation: 10, whole: true }))
      .then(sync("n3"))
      .then(ack("n3"))
      .then(receiveAck("n2", { term: 1, from: "n3", to: "n2", index: 4, stamp: 3, incarnation: 10, empty: false }))
      .then(advanceCommit("n2", 4))
      .expect(decided.get(4)._1 == A1 and safety)
      .then(pass)
      .then(pass)
      .then(timeout("n1"))
      .then(receivePreVoted("n1", { term: 2, from: "n3", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .fail()

  /// n1 and n2 commit `a`, and n2's disk loses all it held. n1 tells n2 its
  /// log again, which n2 holds in memory, and every voter's vote makes n2
  /// the leader.
  run n2RevivesInMemory =
    begin("n1")
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVote("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, damaged: false, asked: 0 }))
      .then(sendAppend("n1", "n3", 0))
      .then(receiveAppend("n3", { term: 1, from: "n1", to: "n3", prev: 0, prevTerm: 0, entries: [F, B1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n3"))
      .then(propose("n1", "a"))
      .then(sync("n1"))
      .then(sendAppend("n1", "n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1, A1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n2"))
      .then(ack("n2"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))
      .then(advanceCommit("n1", 3))
      .then(damage("n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1, A1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .expect(replicas.get("n2").recall == Damaged and replicas.get("n2").disk == [] and replicas.get("n2").log.length() == 3)
      .then(crash("n1"))
      .then(pass)
      .then(pass)
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(receivePreVote("n1", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 2 }))
      .then(receivePreVote("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 2 }))
      .then(receivePreVoted("n2", { term: 2, from: "n1", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 2 }))
      .then(receivePreVoted("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 2 }))
      .then(receiveVoteRequest("n1", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Set(("n1", 0), ("n3", 0)), incarnation: 2 }))
      .then(receiveVoteRequest("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Set(("n1", 0), ("n3", 0)), incarnation: 2 }))
      .then(receiveVote("n2", { term: 2, from: "n1", to: "n2", verdict: Granted, damaged: false, asked: 2 }))
      .then(receiveVote("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, damaged: false, asked: 2 }))
      .expect(replicas.get("n2").role == Leader and replicas.get("n2").recall == Damaged and replicas.get("n2").disk == [])

  /// n2 is not whole before its disk holds that log: it crashes, and votes
  /// for n3, which lacks `a`, no more than before.
  run aRevivalIsNoDiskTest =
    n2RevivesInMemory
      .then(crash("n2"))
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(receivePreVote("n2", { term: 3, from: "n3", lastTerm: 1, lastIndex: 2, founding: false, incarnation: 0 }))
      .then(receiveVoteRequest("n2", { term: 3, from: "n3", lastTerm: 1, lastIndex: 2, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .expect(messages.contains(Vote({ term: 3, from: "n2", to: "n3", verdict: Refused, damaged: false, asked: 0 })))

  /// Once its disk holds the log, and so all it may have acknowledged, it
  /// is whole.
  run aRevivedLeaderIsWholeOnceSyncedTest =
    n2RevivesInMemory
      .then(sync("n2"))
      .expect(replicas.get("n2").role == Leader and replicas.get("n2").recall == Whole and safety)

  /// n2's disk loses all n2 kept but the log, its vote among it, and every
  /// voter's vote makes it the leader. It may have voted for a candidate of
  /// a later term before. So it counts itself for nothing, and is not whole,
  /// before n1 and n3 hold an entry of its own.
  run n2LeadsEmpty =
    electAndCommitTest
      .then(sendAppend("n1", "n3", 0))
      .then(receiveAppend("n3", { term: 1, from: "n1", to: "n3", prev: 0, prevTerm: 0, entries: [F, B1, A1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n3"))
      .then(wipe("n2", 3))
      .then(crash("n1"))
      .then(pass)
      .then(pass)
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(receivePreVoted("n2", { term: 2, from: "n1", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 10 }))
      .then(receivePreVoted("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 10 }))
      .then(receiveVoteRequest("n1", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Set(("n1", 0), ("n3", 0)), incarnation: 10 }))
      .then(receiveVoteRequest("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Set(("n1", 0), ("n3", 0)), incarnation: 10 }))
      .then(receiveVote("n2", { term: 2, from: "n1", to: "n2", verdict: Granted, damaged: false, asked: 10 }))
      .then(receiveVote("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, damaged: false, asked: 10 }))
      .expect(replicas.get("n2").role == Leader and replicas.get("n2").recall == Empty)

  /// n2 is whole once n1 and n3 hold an entry of its own.
  run anEmptyLeaderIsWholeOnceVouchedForTest =
    n2LeadsEmpty
      .then(sync("n2"))
      .then(receiveAck("n2", { term: 2, from: "n1", to: "n2", index: 4, stamp: 2, incarnation: 0, empty: false }))
      .expect(replicas.get("n2").role == Leader and replicas.get("n2").recall == Empty)
      .expect(not(commits("n2", replicas.get("n2"), 4)) and not(holdsLease("n2")))
      .then(receiveAck("n2", { term: 2, from: "n3", to: "n2", index: 4, stamp: 2, incarnation: 0, empty: false }))
      .expect(replicas.get("n2").recall == Whole and commits("n2", replicas.get("n2"), 4))

  /// n1 and n3 hold an entry of n2's own, which n2 commits by them before
  /// its own disk holds it: it holds no lease until then.
  run anEmptyLeaderHoldsNoLeaseTest =
    n2LeadsEmpty
      .then(sendAppend("n2", "n1", 3))
      .then(receiveAppend("n1", { term: 2, from: "n2", to: "n1", prev: 3, prevTerm: 1, entries: [{ term: 2, payload: Blank }], commit: 0, stamp: 2, incarnation: -1, whole: true }))
      .then(sync("n1"))
      .then(sendAppend("n2", "n3", 3))
      .then(receiveAppend("n3", { term: 2, from: "n2", to: "n3", prev: 3, prevTerm: 1, entries: [{ term: 2, payload: Blank }], commit: 0, stamp: 2, incarnation: -1, whole: true }))
      .then(sync("n3"))
      .then(receiveAck("n2", { term: 2, from: "n1", to: "n2", index: 4, stamp: 2, incarnation: 0, empty: false }))
      .then(receiveAck("n2", { term: 2, from: "n3", to: "n2", index: 4, stamp: 2, incarnation: 0, empty: false }))
      .then(advanceCommit("n2", 4))
      .expect(replicas.get("n2").recall == Empty and not(holdsLease("n2")))
      .then(sync("n2"))
      .expect(replicas.get("n2").recall == Whole and holdsLease("n2") and safety)

  pure val B2: Entry = { term: 2, payload: Blank }
  pure val B3: Entry = { term: 3, payload: Blank }

  /// n1 leads term 1, and n2 leads term 2. n1 then commits an entry of
  /// term 1 as the leader of term 3.
  run aLogOfAnEarlierTerm =
    electN1
      .then(sync("n1"))
      .then(sendAppend("n1", "n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n2"))
      .then(propose("n1", "a"))
      .then(sync("n1"))
      .then(crash("n1"))
      .then(pass).then(pass).then(pass)
      // n2 leads term 2 with the vote of n3.
      .then(timeout("n2")).then(timeout("n3"))
      .then(receivePreVote("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVote("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, damaged: false, asked: 0 }))
      .then(sendAppend("n2", "n1", 2))
      // n1 leads term 3 with the vote of n3, and commits with it.
      .then(timeout("n1"))
      .then(receivePreVote("n3", { term: 2, from: "n1", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 2, from: "n3", to: "n1", verdict: Refused, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(timeout("n1"))
      .then(receivePreVote("n3", { term: 3, from: "n1", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 3, from: "n3", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n3", { term: 3, from: "n1", lastTerm: 1, lastIndex: 3, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVote("n1", { term: 3, from: "n3", to: "n1", verdict: Granted, damaged: false, asked: 0 }))
      .then(sync("n1"))
      .then(sendAppend("n1", "n3", 0))
      .then(receiveAppend("n3", { term: 3, from: "n1", to: "n3", prev: 0, prevTerm: 0, entries: [F, B1, A1, B3], commit: 0, stamp: 3, incarnation: -1, whole: true }))
      .then(sync("n3"))
      .then(ack("n3"))
      .then(receiveAck("n1", { term: 3, from: "n3", to: "n1", index: 4, stamp: 3, incarnation: 0, empty: false }))
      .then(advanceCommit("n1", 4))

  /// The snapshot of n1 ends in an earlier term than the log of n2.
  run aSnapshotOfAnEarlierTerm = aLogOfAnEarlierTerm.then(compact("n1", 3))

  /// n2 applies what n1 committed up to `a`, and its state reaches its disk
  /// before its log does, which ends in a later term there. It may have
  /// acknowledged that log, so it keeps in mind where it ended.
  run aStateLeavesWhereTheLogEndedTest =
    aLogOfAnEarlierTerm
      .then(sync("n2"))
      .then(sendAppend("n1", "n2", 2))
      .then(receiveAppend("n2", { term: 3, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [A1, B3], commit: 4, stamp: 3, incarnation: -1, whole: true }))
      .then(crashApplied("n2", 3))
      .expect(replicas.get("n2").disk == [F, B1, A1] and replicas.get("n2").ended == { term: 2, index: 3 })
      .expect(not(eligible("n2", replicas.get("n2"))) and safety)

  /// The snapshot takes the place of a log of n2 that ends in a later term.
  /// n2 may have acknowledged that log, so it keeps in mind where it ended.
  run aSnapshotLeavesWhereTheLogEndedTest =
    aSnapshotOfAnEarlierTerm
      .then(sync("n2"))
      .then(receiveSnapshot("n2", { term: 3, from: "n1", to: "n2", base: 3, state: [F, B1, A1] }))
      .expect(replicas.get("n2").log == [F, B1, A1] and replicas.get("n2").ended == { term: 2, index: 3 })
      .expect(not(eligible("n2", replicas.get("n2"))) and safety)

  /// n2's log ends in term 2. The leader of term 3 sends the entry of term 1
  /// that takes its place, and nothing of its own yet: n2 does not take it, as
  /// its log would end in term 1.
  run aPieceCutsNoLogTest =
    aSnapshotOfAnEarlierTerm
      .then(receiveAppend("n2", { term: 3, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [A1], commit: 4, stamp: 3, incarnation: -1, whole: false }))
      .fail()

  /// With the entry of term 3 after it, it does.
  run anEntryOfTheLeadersTermCutsTheLogTest =
    aSnapshotOfAnEarlierTerm
      .then(receiveAppend("n2", { term: 3, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [A1, B3], commit: 4, stamp: 3, incarnation: -1, whole: true }))
      .expect(replicas.get("n2").log == [F, B1, A1, B3] and safety)

  /// The disk of n1 loses its term, and a late append of the leader of
  /// term 2 is not to put another entry in the place of the committed one.
  run aLateAppendCutsNothingCommittedTest =
    aSnapshotOfAnEarlierTerm
      .then(wipe("n1", 3))
      .expect(safety and replicas.get("n1").commit == 3)
      .then(receiveAppend("n1", { term: 2, from: "n2", to: "n1", prev: 2, prevTerm: 1, entries: [B2], commit: 0, stamp: 3, incarnation: -1, whole: true }))
      .fail()
}

/// Four replicas, three of them voters at first: membership changes.
module m4 {
  import raft(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Initial = Set("n1", "n2", "n3"),
    Values = Set("a"),
    MaxTerm = 3,
    MaxLog = 6,
    Patience = 2,
  ).*

  pure val Old: Set[str] = Set("n1", "n2", "n3")
  pure val New: Set[str] = Set("n2", "n3", "n4")
  pure val F: Entry = First
  pure val B1: Entry = { term: 1, payload: Blank }
  /// The joint entry from `Old` to `New`.
  pure val J1: Entry = { term: 1, payload: Change({ old: Old, new: New, learners: Set() }) }
  /// The entry of `New` alone.
  pure val N1: Entry = { term: 1, payload: Change({ old: New, new: New, learners: Set() }) }

  /// A replica as `init` makes it.
  pure val Fresh: Replica = { ...Unused, recall: Whole }

  pure val Led: str -> Replica = Map(
    "n1" -> { ...Fresh, term: 1, voted: "n1", votedIn: 0, disk: [F, B1], log: [F, B1], role: Leader, leader: "n1", waits: false, granted: Set("n1", "n2"), matched: Fresh.matched.set("n2", 2), incarnations: Fresh.incarnations.set("n2", 0), stamps: Fresh.stamps.set("n2", 0), commit: 2 },
    "n2" -> { ...Fresh, term: 1, voted: "n1", votedIn: 0, disk: [F, B1], log: [F, B1], leader: "n1", deadline: 2, stamp: 0, verified: 2 },
    "n3" -> Fresh,
    "n4" -> Fresh,
  )

  /// Where `blankCommitted` ends, with the messages it sent lost: n1 leads
  /// term 1 and has committed its blank entry with n2. Random runs from
  /// `init` seldom get this far and further still to a committed change
  /// of members; random runs from here do, and every one of them is the
  /// end of a run from `init`.
  action ledInit: bool = all {
    replicas' = Led,
    messages' = Set(),
    elected' = Set((1, "n1")),
    decided' = Map(1 -> (F, 1), 2 -> (B1, 1)),
    broken' = false,
    now' = 0,
    loosened' = false,
    planted' = Set(),
  }

  /// `ledInit` is where `blankCommitted` ends, but for the messages.
  run ledInitIsReachableTest =
    blankCommitted.expect(and {
      replicas == Led,
      elected == Set((1, "n1")),
      decided == Map(1 -> (F, 1), 2 -> (B1, 1)),
    })

  /// n1 founds the shard and leads term 1 with n2's vote.
  run n1Leads =
    begin("n1")
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVote("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, damaged: false, asked: 0 }))

  /// n1 commits its blank entry with n2.
  run blankCommitted =
    n1Leads
      .then(sendAppend("n1", "n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n2"))
      .then(ack("n2"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 2, stamp: 0, incarnation: 0, empty: false }))
      .then(sync("n1"))
      .then(advanceCommit("n1", 2))

  /// n1 starts the change from `Old` to `New`.
  run joined = blankCommitted.then(change("n1", New, Set()))

  /// n2 is loose and forgot, and takes all that n1 counted it for, a change
  /// at the end: it forgets until its disk holds that, as a crash would take
  /// it back.
  run aForgetfulReplicaIsWholeOnceItsDiskHoldsAChangeTest =
    blankCommitted
      .then(loosen("n2"))
      .then(crash("n2"))
      .then(sendAppend("n1", "n2", 2))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [], commit: 2, stamp: 0, incarnation: 0, whole: true }))
      .then(ack("n2"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 2, stamp: 0, incarnation: 2, empty: false }))
      .then(change("n1", New, Set()))
      .then(sendAppend("n1", "n2", 2))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [J1], commit: 2, stamp: 0, incarnation: 2, whole: true }))
      .expect(replicas.get("n2").recall == Forgetful)
      .then(sync("n2"))
      .expect(replicas.get("n2").recall == Whole and safety)

  /// n4 and n2 hold the joint entry on disk, n1 only in memory: a
  /// majority of `New`, not of `Old`.
  run jointHeldByNew =
    joined
      .then(sendAppend("n1", "n4", 0))
      .then(receiveAppend("n4", { term: 1, from: "n1", to: "n4", prev: 0, prevTerm: 0, entries: [F, B1, J1], commit: 2, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n4"))
      .then(ack("n4"))
      .then(receiveAck("n1", { term: 1, from: "n4", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))
      .then(sendAppend("n1", "n2", 2))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [J1], commit: 2, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n2"))
      .then(ack("n2"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))

  /// A replica that is no voter does not stand: it only stops waiting,
  /// and would vote for a voter its log names, n1 here.
  run aLearnerDoesNotStandTest =
    begin("n1")
      .then(timeout("n4"))
      .expect(replicas.get("n4").role == Follower and replicas.get("n4").term == 0 and messages == Set())
      .then(receivePreVote("n4", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .expect(messages.contains(PreVoted({ term: 1, from: "n4", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 })))

  /// A new leader changes nothing before it commits an entry of its
  /// term: n2 learned from n1 that the founding entry and n1's blank one
  /// are committed, and leads term 2 with n3's vote.
  run aChangeWaitsForACommitInTheLeadersTermTest =
    blankCommitted
      .then(sendAppend("n1", "n2", 2))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [], commit: 2, stamp: 0, incarnation: -1, whole: true }))
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(receivePreVote("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVote("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, damaged: false, asked: 0 }))
      .expect(replicas.get("n2").role == Leader and replicas.get("n2").commit == 2)
      .then(change("n2", New, Set()))
      .fail()

  /// A change of voters goes through a joint entry.
  run aChangeGoesThroughAJointEntryTest =
    joined.expect(replicas.get("n1").log == [F, B1, J1])

  /// A change of learners alone needs no joint entry, but the next change
  /// waits for it to commit.
  run aChangeWaitsForTheLastOneTest =
    blankCommitted
      .then(change("n1", Old, Set("n4")))
      .expect(replicas.get("n1").log[2] == { term: 1, payload: Change({ old: Old, new: Old, learners: Set("n4") }) })
      .then(change("n1", New, Set()))
      .fail()

  /// n1 knows nothing of n4. (The simulator reads a `val` inside a `run`
  /// once, in the first state that asks for it, so this one is outside.)
  val n4IsUnknown: bool = {
    val s = replicas.get("n1")
    s.matched.get("n4") == 0 and s.incarnations.get("n4") == -1 and s.stamps.get("n4") == -1
  }

  /// n1 forgets what it knew of the learner n4 once it leaves n4 out, reads
  /// no acknowledgement of n4's from then on, and starts afresh with n4
  /// when it joins again.
  run aMemberThatComesBackIsNewToTheLeaderTest = {
    val held = { term: 1, from: "n4", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }
    blankCommitted
      .then(change("n1", Old, Set("n4")))
      .then(receiveAck("n1", held))
      .expect(replicas.get("n1").matched.get("n4") == 3)
      .then(sync("n1"))
      .then(receiveAck("n1", { ...held, from: "n2" }))
      .then(advanceCommit("n1", 3))
      .then(change("n1", Old, Set()))
      .expect(n4IsUnknown)
      .then(receiveAck("n1", held))
      .expect(n4IsUnknown)
      .then(sync("n1"))
      .then(receiveAck("n1", { ...held, from: "n2", index: 4 }))
      .then(advanceCommit("n1", 4))
      .then(change("n1", Old, Set("n4")))
      .expect(n4IsUnknown and replicas.get("n1").matched.get("n2") == 4)
  }

  /// A majority of `New` alone does not commit the joint entry.
  run aJointEntryNeedsAMajorityOfBothTest =
    jointHeldByNew.then(advanceCommit("n1", 3)).fail()

  /// The leader leaves the joint members only once their entry commits.
  run aLeaderLeavesOnceTheJointEntryCommitsTest =
    joined.then(leave("n1")).fail()

  /// n1 appends the entry of `New`, which leaves it out, and crashes with
  /// it on disk and its commit forgotten: it may still stand, for it voted
  /// under the joint entry before.
  run aReplicaLeftOutByAChangeNotKnownCommittedStandsTest =
    jointHeldByNew
      .then(sync("n1"))
      .then(advanceCommit("n1", 3))
      .then(leave("n1"))
      .then(sync("n1"))
      .then(crash("n1"))
      .then(pass)
      .then(pass)
      .then(timeout("n1"))
      .expect(replicas.get("n1").role == PreCandidate)

  /// Where the change of members ends: the joint entry commits once n1's disk holds it
  /// too, n1 appends the entry of `New`, which n2 and n4 commit without
  /// it, and n1, left out, steps down.
  run leaderLeftOut =
    jointHeldByNew
      .then(sync("n1"))
      .then(advanceCommit("n1", 3))
      .then(leave("n1"))
      .then(sendAppend("n1", "n2", 3))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 3, prevTerm: 1, entries: [N1], commit: 3, stamp: 0, incarnation: -1, whole: true }))
      .then(sendAppend("n1", "n4", 3))
      .then(receiveAppend("n4", { term: 1, from: "n1", to: "n4", prev: 3, prevTerm: 1, entries: [N1], commit: 3, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n2"))
      .then(sync("n4"))
      .then(ack("n2"))
      .then(ack("n4"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 4, stamp: 0, incarnation: 0, empty: false }))
      .then(receiveAck("n1", { term: 1, from: "n4", to: "n1", index: 4, stamp: 0, incarnation: 0, empty: false }))
      .then(advanceCommit("n1", 4))
      .then(retire("n1"))

  run aChangeCommitsAndTheLeaderLeftOutStepsDownTest =
    leaderLeftOut
      .expect(and {
        replicas.get("n1").role == Follower,
        committedMembers == { old: New, new: New, learners: Set() },
        safety,
      })
      .then(timeout("n1"))
      .expect(replicas.get("n1").role == Follower and replicas.get("n1").term == 1)

  /// n1 puts a snapshot in place of what came before the change that left it
  /// out, and none in place of that: should it come back, it must tell.
  run aReplicaLeftOutKeepsTheChangeTest =
    leaderLeftOut
      .then(sync("n1"))
      .then(compact("n1", 3))
      .then(compact("n1", 4))
      .fail()

  /// Members that leave out n2 and n3, two of the three voters before.
  pure val Two: Set[str] = Set("n1", "n4")
  pure val J2: Entry = { term: 1, payload: Change({ old: Old, new: Two, learners: Set() }) }
  pure val N2: Entry = { term: 1, payload: Change({ old: Two, new: Two, learners: Set() }) }

  /// n1, n3 and n4 commit the joint entry of `Old` and `Two`: n1 appends
  /// the entry of `Two`. n2 heard of neither.
  run leftToTwo =
    blankCommitted
      .then(change("n1", Two, Set()))
      .then(sync("n1"))
      .then(sendAppend("n1", "n3", 0))
      .then(receiveAppend("n3", { term: 1, from: "n1", to: "n3", prev: 0, prevTerm: 0, entries: [F, B1, J2], commit: 2, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n3"))
      .then(ack("n3"))
      .then(receiveAck("n1", { term: 1, from: "n3", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))
      .then(sendAppend("n1", "n4", 0))
      .then(receiveAppend("n4", { term: 1, from: "n1", to: "n4", prev: 0, prevTerm: 0, entries: [F, B1, J2], commit: 2, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n4"))
      .then(ack("n4"))
      .then(receiveAck("n1", { term: 1, from: "n4", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))
      .then(inquire("n3"))
      .then(advanceCommit("n1", 3))
      .then(leave("n1"))

  /// n1 and n4 commit the entry of `Two`.
  run twoCommitted =
    leftToTwo
      .then(sync("n1"))
      .then(sendAppend("n1", "n4", 3))
      .then(receiveAppend("n4", { term: 1, from: "n1", to: "n4", prev: 3, prevTerm: 1, entries: [N2], commit: 3, stamp: 0, incarnation: 0, whole: true }))
      .then(sync("n4"))
      .then(ack("n4"))
      .then(receiveAck("n1", { term: 1, from: "n4", to: "n1", index: 4, stamp: 0, incarnation: 0, empty: false }))
      .then(advanceCommit("n1", 4))

  /// Where `twoCommitted` ends, with the messages it sent lost: random
  /// runs from `ledInit` seldom get as far as a dismissal.
  pure val Left: str -> Replica = Map(
    "n1" -> { ...Led.get("n1"), disk: [F, B1, J2, N2], log: [F, B1, J2, N2], matched: Fresh.matched.set("n4", 4), incarnations: Fresh.incarnations.set("n4", 0), stamps: Fresh.stamps.set("n4", 0), commit: 4 },
    "n2" -> Led.get("n2"),
    "n3" -> { ...Fresh, term: 1, disk: [F, B1, J2], log: [F, B1, J2], leader: "n1", deadline: 2, stamp: 0, verified: 3, commit: 2 },
    "n4" -> { ...Fresh, term: 1, disk: [F, B1, J2, N2], log: [F, B1, J2, N2], leader: "n1", deadline: 2, stamp: 0, verified: 4, commit: 3 },
  )

  action leftInit: bool = all {
    replicas' = Left,
    messages' = Set(),
    elected' = Set((1, "n1")),
    decided' = Map(1 -> (F, 1), 2 -> (B1, 1), 3 -> (J2, 1), 4 -> (N2, 1)),
    broken' = false,
    now' = 0,
    loosened' = false,
    planted' = Set(),
  }

  /// `leftInit` is where `twoCommitted` ends, but for the messages.
  run leftInitIsReachableTest =
    twoCommitted.expect(and {
      replicas == Left,
      elected == Set((1, "n1")),
      decided == Map(1 -> (F, 1), 2 -> (B1, 1), 3 -> (J2, 1), 4 -> (N2, 1)),
    })

  /// n4 started again from its snapshot, and keeps no terms of the entries
  /// before its end: the first of them, older than the leader's term, does
  /// not tell it what it holds, and the entry after the snapshot does.
  run aPieceBeforeTheSnapshotsEndTellsNothingTest =
    twoCommitted
      .then(compact("n4", 3))
      .then(crash("n4"))
      .then(receiveAppend("n4", { term: 1, from: "n1", to: "n4", prev: 0, prevTerm: 0, entries: [F], commit: 1, stamp: 0, incarnation: -1, whole: false }))
      .expect(replicas.get("n4").role == Follower and replicas.get("n4").leader == "n1" and replicas.get("n4").verified == 0)
      .then(receiveAppend("n4", { term: 1, from: "n1", to: "n4", prev: 3, prevTerm: 1, entries: [N2], commit: 4, stamp: 0, incarnation: -1, whole: true }))
      .expect(replicas.get("n4").verified == 4 and safety)

  pure val Dismissal: { term: int, from: str, to: str, incarnation: int, left: int } = { term: 1, from: "n1", to: "n3", incarnation: 1, left: 4 }

  /// n1 dismisses n3, which has yet to hear.
  run n3Dismissed = twoCommitted.then(receiveInquiry("n1", { from: "n3", incarnation: 0 }))

  /// n3 dropped its log.
  run n3Dropped = n3Dismissed.then(receiveDismiss("n3", Dismissal))

  /// A leader dismisses nobody before the members that leave it out are
  /// committed.
  run aDismissalWaitsForTheChangeToCommitTest =
    leftToTwo.then(receiveInquiry("n1", { from: "n3", incarnation: 0 })).fail()

  /// No leader dismisses a member.
  run aMemberIsNotDismissedTest =
    twoCommitted.then(receiveInquiry("n1", { from: "n4", incarnation: 0 })).fail()

  /// n3 drops its log and keeps where it ended, over a crash too.
  run aDismissedReplicaDropsItsLogTest =
    n3Dropped
      .then(crash("n3"))
      .expect({
        val s = replicas.get("n3")
        and {
          s.log == [],
          s.disk == [],
          s.ended == { term: 1, index: 3 },
          s.left == 4,
          s.term == 1,
          s.incarnation == 1,
          safety,
        }
      })

  /// n2 still takes `Old` for the members, and n3 with it would make a
  /// majority of them. n3 dropped its log, and refuses n2 as it would have
  /// with it: n2 lacks what is committed.
  run aDroppedLogStillRefusesALateCandidateTest =
    n3Dropped
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(receivePreVote("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, founding: false, incarnation: 0 }))
      .expect(messages.contains(PreVoted({ term: 1, from: "n3", to: "n2", verdict: Refused, forgot: false, damaged: false, incarnation: 1, asked: 0 })))
      .then(receiveVoteRequest("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .expect(messages.contains(Vote({ term: 2, from: "n3", to: "n2", verdict: Refused, damaged: false, asked: 0 })))

  /// An append of before reaches n3 after it dropped its log. n3 holds less
  /// than it did, and does not stand on its own vote.
  run aReplicaThatDroppedItsLogDoesNotStandOnLessTest =
    n3Dropped
      .then(receiveAppend("n3", { term: 1, from: "n1", to: "n3", prev: 0, prevTerm: 0, entries: [F, B1], commit: 2, stamp: 0, incarnation: -1, whole: true }))
      .then(pass)
      .then(pass)
      .then(timeout("n3"))
      .expect(replicas.get("n3").role == Follower)

  /// n3 joins again: what it acknowledged before it dropped its log counts
  /// for nothing.
  run anAcknowledgementOfADroppedLogCountsForNothingTest =
    n3Dropped
      .then(change("n1", Two, Set("n3")))
      .then(receiveAck("n1", { term: 1, from: "n3", to: "n1", index: 3, stamp: 0, incarnation: 0, empty: false }))
      .expect(replicas.get("n1").matched.get("n3") == 0)

  /// n1 remembers the incarnation it named over other changes.
  run aLeaderRemembersWhomItDismissedTest =
    n3Dismissed
      .then(change("n1", Two, Set("n2")))
      .expect(replicas.get("n1").incarnations.get("n3") == 1)

  /// n1 takes n3 back, as a learner.
  pure val Again: Entry = { term: 1, payload: Change({ old: Two, new: Two, learners: Set("n3") }) }
  /// n1's whole log then, for n3.
  pure val Entire: { term: int, from: str, to: str, prev: int, prevTerm: int, entries: List[Entry], commit: int, stamp: int, incarnation: int, whole: bool } =
    { term: 1, from: "n1", to: "n3", prev: 0, prevTerm: 0, entries: [F, B1, J2, N2, Again], commit: 4, stamp: 0, incarnation: -1, whole: true }

  /// n3 never heard that it was left out, and what brings it back reaches
  /// it: it drops its log, which its old snapshot goes with. The same change
  /// comes with the leader's whole log, and n3 keeps that.
  run aReplicaBackDropsItsOldLogOnceTest =
    twoCommitted
      .then(change("n1", Two, Set("n3")))
      .then(sendAppend("n1", "n3", 3))
      .then(receiveAppend("n3", { ...Entire, prev: 3, prevTerm: 1, entries: [N2, Again] }))
      .expect({
        val s = replicas.get("n3")
        s.log == [] and s.disk == [] and s.ended == { term: 1, index: 3 } and s.incarnation == 2 and s.left == 4
      })
      .then(sendAppend("n1", "n3", 0))
      .then(receiveAppend("n3", Entire))
      .expect(replicas.get("n3").log == Entire.entries and safety)

  /// n3 heard, and drops nothing for the change it was told of.
  run aDismissedReplicaTakesTheWholeLogTest =
    n3Dropped
      .then(change("n1", Two, Set("n3")))
      .then(sendAppend("n1", "n3", 0))
      .then(receiveAppend("n3", { ...Entire, incarnation: 1 }))
      .expect(replicas.get("n3").log == Entire.entries and replicas.get("n3").incarnation == 1)

  /// n3 did not hear its dismissal before it joined again: what brought it
  /// back dropped its log, and the dismissal drops nothing it took since.
  run aLateDismissalDropsNothingTest =
    n3Dismissed
      .then(change("n1", Two, Set("n3")))
      .then(sendAppend("n1", "n3", 3))
      .then(receiveAppend("n3", { ...Entire, prev: 3, prevTerm: 1, entries: [N2, Again], incarnation: 1 }))
      .expect(replicas.get("n3").incarnation == 2)
      .then(receiveDismiss("n3", Dismissal))
      .fail()

  /// n3 dropped its log and took a late append from before. Dismissed again,
  /// it did not hear so before n1 took it back: it answers in the incarnation
  /// that n1 named, and that dismissal drops nothing.
  run aReplicaAnswersInTheIncarnationNamedTest =
    n3Dropped
      .then(receiveAppend("n3", { ...Entire, entries: [F, B1, J2], commit: 2 }))
      .then(inquire("n3"))
      .then(receiveInquiry("n1", { from: "n3", incarnation: 1 }))
      .then(change("n1", Two, Set("n3")))
      .then(sendAppend("n1", "n3", 0))
      .then(receiveAppend("n3", { ...Entire, incarnation: 2 }))
      .expect(replicas.get("n3").log == Entire.entries)
      .then(receiveDismiss("n3", { ...Dismissal, incarnation: 2 }))
      .fail()

  /// A dismissal of a leader before the latest n3 heard of drops nothing.
  run aDismissalOfAnEarlierTermDropsNothingTest =
    n3Dismissed
      .then(pass)
      .then(pass)
      .then(timeout("n3"))
      .then(receiveVoteRequest("n3", { term: 2, from: "n4", lastTerm: 1, lastIndex: 4, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .expect(replicas.get("n3").term == 2)
      .then(receiveDismiss("n3", Dismissal))
      .fail()
}

/// A shard of two: each quorum is both, so one whole voter holds all that
/// was committed.
module n2 {
  import raft(
    Replicas = Set("n1", "n2"),
    Initial = Set("n1", "n2"),
    Values = Set("a", "b"),
    MaxTerm = 4,
    MaxLog = 4,
    Patience = 2,
  ).*

  /// n2 lost its disk, and n1 crashed: n1 leads again once n2 answers, and
  /// makes n2 whole.
  run oneOfTwoLosesItsDiskTest =
    begin("n1")
      .then(sync("n1"))
      .then(wipe("n2", 0))
      .then(timeout("n1"))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Refused, forgot: true, damaged: true, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: true, handed: false, met: Set(("n2", 10)), incarnation: 0 }))
      .then(receiveVote("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, damaged: true, asked: 0 }))
      .expect(replicas.get("n1").role == Leader and safety)
      .then(sendAppend("n1", "n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [First, { term: 1, payload: Blank }], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n2"))
      .then(ack("n2"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 2, stamp: 0, incarnation: 10, empty: true }))
      .then(sync("n1"))
      .then(sendAppend("n1", "n2", 2))
      .expect(messages.contains(Append({ term: 1, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [{ term: 1, payload: Blank }], commit: 0, stamp: 0, incarnation: 10, whole: true })))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [{ term: 1, payload: Blank }], commit: 0, stamp: 0, incarnation: 10, whole: true }))
      .then(sync("n2"))
      .expect(replicas.get("n2").recall == Whole and safety)

  /// n1 stands in term 1, loses its disk, and stands in term 1 again. n2
  /// votes for it as it asked first, which counts for nothing any more, and
  /// so not as it asks again: one candidate could lead a term twice.
  run aCandidateThatLostItsDiskIsAnotherTest =
    begin("n1")
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(sync("n1"))
      .then(wipe("n1", 1))
      .then(pass)
      .then(pass)
      .then(timeout("n1"))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 10 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 10 }))
      .expect(replicas.get("n1").role == Candidate and replicas.get("n1").term == 1)
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: true, handed: false, met: Set(("n2", 0)), incarnation: 10 }))
      .expect(messages.contains(Vote({ term: 1, from: "n2", to: "n1", verdict: Refused, damaged: false, asked: 10 })))
      .then(receiveVote("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, damaged: false, asked: 0 }))
      .expect(replicas.get("n1").role == Candidate)
}

/// A shard of four, half of which may answer a revival while the other half
/// goes on.
module n4 {
  import raft(
    Replicas = Set("n1", "n2", "n3", "n4"),
    Initial = Set("n1", "n2", "n3", "n4"),
    Values = Set("x", "y"),
    MaxTerm = 4,
    MaxLog = 6,
    Patience = 2,
  ).*

  pure val F: Entry = First
  pure val B1: Entry = { term: 1, payload: Blank }
  pure val X1: Entry = { term: 1, payload: Command("x") }
  pure val B2: Entry = { term: 2, payload: Blank }
  pure val Y2: Entry = { term: 2, payload: Command("y") }
  /// Those that answered n2, each in its incarnation then.
  pure val Met: Set[(str, int)] = Set(("n1", 2), ("n3", 0), ("n4", 2))

  /// n2 stands for a revival in term 3, as n1 and n4 lost entries. n3 votes
  /// for it, and loses its disk. n1, whole again by then, leads term 2 yet
  /// and commits `y` with n3 and n4. Then n1 and n4 lose entries again, `y`
  /// among them. The old request asks for a revival over what they had when
  /// they answered: they refuse, as n3, which holds `y`, would now.
  run aRevivalAskedForBeforeAWriteDoesNotLoseItTest =
    begin("n4")
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(timeout("n4"))
      .then(receivePreVote("n1", { term: 1, from: "n4", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .then(receivePreVote("n2", { term: 1, from: "n4", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n4", { term: 1, from: "n1", to: "n4", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receivePreVoted("n4", { term: 1, from: "n2", to: "n4", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n1", { term: 1, from: "n4", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVoteRequest("n2", { term: 1, from: "n4", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVote("n4", { term: 1, from: "n1", to: "n4", verdict: Granted, damaged: false, asked: 0 }))
      .then(receiveVote("n4", { term: 1, from: "n2", to: "n4", verdict: Granted, damaged: false, asked: 0 }))
      .then(sendAppend("n4", "n1", 0))
      .then(receiveAppend("n1", { term: 1, from: "n4", to: "n1", prev: 0, prevTerm: 0, entries: [F, B1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n1"))
      .then(sendAppend("n4", "n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n4", to: "n2", prev: 0, prevTerm: 0, entries: [F, B1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n2"))
      .then(sendAppend("n4", "n3", 0))
      .then(receiveAppend("n3", { term: 1, from: "n4", to: "n3", prev: 0, prevTerm: 0, entries: [F, B1], commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n3"))
      .then(pass)
      .then(pass)
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(receivePreVote("n1", { term: 2, from: "n3", lastTerm: 1, lastIndex: 2, founding: false, incarnation: 0 }))
      .then(receivePreVote("n2", { term: 2, from: "n3", lastTerm: 1, lastIndex: 2, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n3", { term: 2, from: "n1", to: "n3", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receivePreVoted("n3", { term: 2, from: "n2", to: "n3", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(propose("n4", "x"))
      .then(sync("n4"))
      .then(sendAppend("n4", "n1", 2))
      .then(receiveAppend("n1", { term: 1, from: "n4", to: "n1", prev: 2, prevTerm: 1, entries: [X1], commit: 0, stamp: 2, incarnation: -1, whole: true }))
      .then(sync("n1"))
      .then(ack("n1"))
      .then(receiveAck("n4", { term: 1, from: "n1", to: "n4", index: 3, stamp: 2, incarnation: 0, empty: false }))
      .then(sendAppend("n4", "n2", 2))
      .then(receiveAppend("n2", { term: 1, from: "n4", to: "n2", prev: 2, prevTerm: 1, entries: [X1], commit: 0, stamp: 2, incarnation: -1, whole: true }))
      .then(sync("n2"))
      .then(ack("n2"))
      .then(receiveAck("n4", { term: 1, from: "n2", to: "n4", index: 3, stamp: 2, incarnation: 0, empty: false }))
      .then(advanceCommit("n4", 3))
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(receiveVoteRequest("n2", { term: 2, from: "n3", lastTerm: 1, lastIndex: 2, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(damage("n1", 1))
      .then(timeout("n2"))
      .then(receivePreVote("n1", { term: 3, from: "n2", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n2", { term: 3, from: "n1", to: "n2", verdict: Refused, forgot: true, damaged: true, incarnation: 2, asked: 0 }))
      .then(receivePreVote("n3", { term: 3, from: "n2", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n2", { term: 3, from: "n3", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(sendAppend("n4", "n1", 0))
      .then(receiveAppend("n1", { term: 1, from: "n4", to: "n1", prev: 0, prevTerm: 0, entries: [F, B1, X1], commit: 3, stamp: 4, incarnation: 0, whole: true }))
      .then(sync("n1"))
      .then(ack("n1"))
      .then(receiveAck("n4", { term: 1, from: "n1", to: "n4", index: 3, stamp: 4, incarnation: 2, empty: false }))
      .then(sendAppend("n4", "n1", 3))
      .then(receiveAppend("n1", { term: 1, from: "n4", to: "n1", prev: 3, prevTerm: 1, entries: [], commit: 3, stamp: 4, incarnation: 2, whole: true }))
      .then(handOver("n4", "n1"))
      .then(receiveHandover("n1", { term: 1, from: "n4", to: "n1" }))
      .then(receiveVoteRequest("n4", { term: 2, from: "n1", lastTerm: 1, lastIndex: 3, revive: false, handed: true, met: Set(), incarnation: 2 }))
      .then(receiveVoteRequest("n2", { term: 2, from: "n1", lastTerm: 1, lastIndex: 3, revive: false, handed: true, met: Set(), incarnation: 2 }))
      .then(receiveVote("n1", { term: 2, from: "n4", to: "n1", verdict: Granted, damaged: false, asked: 2 }))
      .then(receiveVote("n1", { term: 2, from: "n2", to: "n1", verdict: Granted, damaged: false, asked: 2 }))
      .expect(replicas.get("n1").role == Leader and safety)
      .then(damage("n4", 2))
      .then(receivePreVote("n4", { term: 3, from: "n2", lastTerm: 1, lastIndex: 3, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n2", { term: 3, from: "n4", to: "n2", verdict: Refused, forgot: true, damaged: true, incarnation: 2, asked: 0 }))
      .expect(replicas.get("n2").role == Candidate and replicas.get("n2").reviving)
      .then(receiveVoteRequest("n3", { term: 3, from: "n2", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Met, incarnation: 0 }))
      .then(receiveVote("n2", { term: 3, from: "n3", to: "n2", verdict: Granted, damaged: false, asked: 0 }))
      .then(wipe("n3", 0))
      .then(sync("n1"))
      .then(sendAppend("n1", "n3", 0))
      .then(receiveAppend("n3", { term: 2, from: "n1", to: "n3", prev: 0, prevTerm: 0, entries: [F, B1, X1, B2], commit: 3, stamp: 4, incarnation: -1, whole: true }))
      .then(sync("n3"))
      .then(ack("n3"))
      .then(receiveAck("n1", { term: 2, from: "n3", to: "n1", index: 4, stamp: 4, incarnation: 10, empty: true }))
      .then(sync("n1"))
      .then(pass)
      .then(sendAppend("n1", "n4", 0))
      .then(receiveAppend("n4", { term: 2, from: "n1", to: "n4", prev: 0, prevTerm: 0, entries: [F, B1, X1, B2, B2], commit: 3, stamp: 5, incarnation: -1, whole: true }))
      .then(sync("n4"))
      .then(ack("n4"))
      .then(receiveAck("n1", { term: 2, from: "n4", to: "n1", index: 5, stamp: 5, incarnation: 2, empty: false }))
      .then(sendAppend("n1", "n4", 5))
      .then(receiveAppend("n4", { term: 2, from: "n1", to: "n4", prev: 5, prevTerm: 2, entries: [], commit: 3, stamp: 5, incarnation: 2, whole: true }))
      .then(propose("n1", "y"))
      .then(sync("n1"))
      .then(sendAppend("n1", "n3", 4))
      .then(receiveAppend("n3", { term: 2, from: "n1", to: "n3", prev: 4, prevTerm: 2, entries: [B2, Y2], commit: 3, stamp: 5, incarnation: 10, whole: true }))
      .then(sync("n3"))
      .expect(replicas.get("n3").recall == Whole and replicas.get("n4").recall == Whole)
      .then(ack("n3"))
      .then(receiveAck("n1", { term: 2, from: "n3", to: "n1", index: 6, stamp: 5, incarnation: 10, empty: false }))
      .then(sendAppend("n1", "n4", 5))
      .then(receiveAppend("n4", { term: 2, from: "n1", to: "n4", prev: 5, prevTerm: 2, entries: [Y2], commit: 3, stamp: 5, incarnation: 2, whole: true }))
      .then(sync("n4"))
      .then(ack("n4"))
      .then(receiveAck("n1", { term: 2, from: "n4", to: "n1", index: 6, stamp: 5, incarnation: 2, empty: false }))
      .then(advanceCommit("n1", 6))
      .expect(decided.get(6)._1 == Y2 and safety)
      .then(damage("n1", 3))
      .then(damage("n4", 3))
      .then(receiveVoteRequest("n1", { term: 3, from: "n2", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Met, incarnation: 0 }))
      .then(receiveVoteRequest("n4", { term: 3, from: "n2", lastTerm: 1, lastIndex: 3, revive: true, handed: false, met: Met, incarnation: 0 }))
      .expect(Set("n1", "n4").forall(r => messages.contains(Vote({ term: 3, from: r, to: "n2", verdict: Refused, damaged: false, asked: 0 }))))
      .expect(safety)
}

/// A shard of five: two candidates may each have a vote of another voter
/// than the leader heard from.
module n5 {
  import raft(
    Replicas = Set("n1", "n2", "n3", "n4", "n5"),
    Initial = Set("n1", "n2", "n3", "n4", "n5"),
    Values = Set("a"),
    MaxTerm = 3,
    MaxLog = 4,
    Patience = 2,
  ).*

  pure val B1: Entry = { term: 1, payload: Blank }
  pure val Blanked: List[Entry] = [First, B1]

  /// A replica as `init` makes it.
  pure val Fresh: Replica = { ...Unused, recall: Whole }

  /// n1 leads term 1 and n2 holds its log. n2 stood in term 2 since, with
  /// n3's vote, and n3's disk lost everything.
  pure val Lost: str -> Replica = Map(
    "n1" -> { ...Fresh, term: 1, voted: "n1", votedIn: 0, disk: Blanked, log: Blanked, role: Leader, leader: "n1", waits: false, granted: Set("n1", "n2", "n3") },
    "n2" -> { ...Fresh, term: 2, voted: "n2", votedIn: 0, disk: Blanked, log: Blanked, role: Candidate, waits: false, deadline: 2, granted: Set("n2", "n3") },
    "n3" -> { ...Unused, deadline: 4, incarnation: 10 },
    "n4" -> Fresh,
    "n5" -> { ...Fresh, waits: false },
  )

  /// Where `lostVote` ends, with every message lost but n2's request for
  /// votes. Random runs from `init` as good as never get here.
  action lostInit: bool = all {
    replicas' = Lost,
    messages' = Set(RequestVote(Requested)),
    elected' = Set((1, "n1")),
    decided' = Map(),
    broken' = false,
    now' = 2,
    loosened' = false,
    planted' = Set(),
  }

  /// `lostInit` is where `lostVote` ends, but for the messages.
  run lostInitIsReachableTest =
    lostVote.expect(replicas == Lost and elected == Set((1, "n1")) and decided == Map() and now == 2)

  pure val Requested: { term: int, from: str, lastTerm: int, lastIndex: int, revive: bool, handed: bool, incarnation: int, met: Set[(str, int)] } =
    { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, revive: false, handed: false, incarnation: 0, met: Set() }

  /// n1 founds the shard and leads term 1 with the votes of n2 and n3, and
  /// n2 takes its log.
  run n1Leads =
    begin("n1")
      .then(sync("n1"))
      .then(timeout("n1"))
      .then(timeout("n2"))
      .then(timeout("n3"))
      .then(timeout("n5"))
      .then(receivePreVote("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .then(receivePreVote("n3", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receivePreVoted("n1", { term: 1, from: "n3", to: "n1", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVoteRequest("n3", { term: 1, from: "n1", lastTerm: 0, lastIndex: 1, revive: false, handed: false, met: Set(), incarnation: 0 }))
      .then(receiveVote("n1", { term: 1, from: "n2", to: "n1", verdict: Granted, damaged: false, asked: 0 }))
      .then(receiveVote("n1", { term: 1, from: "n3", to: "n1", verdict: Granted, damaged: false, asked: 0 }))
      .then(sync("n1"))
      .then(sendAppend("n1", "n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: Blanked, commit: 0, stamp: 0, incarnation: -1, whole: true }))
      .then(sync("n2"))

  /// n2 stands in term 2, and n3 votes for it, then loses its disk.
  run lostVote =
    n1Leads
      .then(pass)
      .then(pass)
      .then(timeout("n2"))
      .then(receivePreVote("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, founding: false, incarnation: 0 }))
      .then(receivePreVote("n5", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2, founding: false, incarnation: 0 }))
      .then(receivePreVoted("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receivePreVoted("n2", { term: 2, from: "n5", to: "n2", verdict: Granted, forgot: false, damaged: false, incarnation: 0, asked: 0 }))
      .then(receiveVoteRequest("n3", Requested))
      .then(receiveVote("n2", { term: 2, from: "n3", to: "n2", verdict: Granted, damaged: false, asked: 0 }))
      .then(wipe("n3", 0))

  /// n4 and n5 hold what n1's log held before n1 heard that n3 is empty,
  /// and answered since: n1 does not make n3 whole for that, as either may
  /// yet vote for n2, which would lead with n3's lost vote.
  run aLostVoteIsNotForgottenOverAnAnswerTest =
    lostVote
      .then(sendAppend("n1", "n3", 0))
      .then(receiveAppend("n3", { term: 1, from: "n1", to: "n3", prev: 0, prevTerm: 0, entries: Blanked, commit: 0, stamp: 2, incarnation: -1, whole: true }))
      .then(sync("n3"))
      .then(ack("n3"))
      .then(receiveAck("n1", { term: 1, from: "n3", to: "n1", index: 2, stamp: 2, incarnation: 10, empty: true }))
      .then(pass)
      .then(receiveAck("n1", { term: 1, from: "n4", to: "n1", index: 2, stamp: 3, incarnation: 0, empty: false }))
      .then(receiveAck("n1", { term: 1, from: "n5", to: "n1", index: 2, stamp: 3, incarnation: 0, empty: false }))
      .then(sync("n1"))
      .then(sendAppend("n1", "n3", 2))
      .expect(messages.contains(Append({ term: 1, from: "n1", to: "n3", prev: 2, prevTerm: 1, entries: [B1], commit: 0, stamp: 3, incarnation: -1, whole: true })))
      .then(receiveAck("n1", { term: 1, from: "n4", to: "n1", index: 3, stamp: 3, incarnation: 0, empty: false }))
      .then(sendAppend("n1", "n3", 2))
      .expect(not(messages.exists(m => match m { | Append(a) => a.incarnation == 10 | _ => false })))
      .then(receiveAck("n1", { term: 1, from: "n5", to: "n1", index: 3, stamp: 3, incarnation: 0, empty: false }))
      .then(sendAppend("n1", "n3", 2))
      .expect(messages.contains(Append({ term: 1, from: "n1", to: "n3", prev: 2, prevTerm: 1, entries: [B1], commit: 0, stamp: 3, incarnation: 10, whole: true })))
}
