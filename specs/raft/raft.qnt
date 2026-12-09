// -*- mode: Bluespec; -*-

/// The CFT consensus that replaces openraft in `oleaph-raft`: Raft, with a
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
/// - The network is a pool of every message ever sent. Any replica may
///   read any of them, at any time, in any order, or never: delays,
///   reordering, duplication and loss.
/// - A leader sends any suffix of its log, from any index (`sendAppend`),
///   which covers every choice of the code's next index. Refusals are
///   left out: they only tell a leader to send from further back, which it
///   may do anyway.
module raft {
  // ------------------------------------------------------------------
  // Parameters
  // ------------------------------------------------------------------

  /// The voters.
  const Replicas: Set[str]
  /// The values clients propose.
  const Values: Set[str]
  /// The last term a replica may start.
  const MaxTerm: int
  /// The longest log a leader grows.
  const MaxLog: int

  /// How many voters make a quorum: a majority.
  pure val Quorum: int = Replicas.size() / 2 + 1
  /// No replica, for a vote not cast or a leader not known.
  pure val Nobody: str = ""
  /// The value of the entry a new leader appends first (`Payload::Blank`),
  /// so that it commits an entry of its own term and every earlier one
  /// with it.
  pure val Blank: str = ""

  // ------------------------------------------------------------------
  // Types
  // ------------------------------------------------------------------

  type Role = Follower | Candidate | Leader
  type Verdict = Granted | Refused
  type Entry = { term: int, value: str }

  type Replica = {
    // On disk.
    term: int,
    voted: str,
    disk: List[Entry],
    // In memory.
    log: List[Entry],
    role: Role,
    // The leader of `term`, once heard from.
    leader: str,
    // As a candidate, the voters that granted their vote.
    granted: Set[str],
    // As a follower, how much of `log` it has from the leader of `term`.
    verified: int,
    // As a leader, how much of each follower's log it knows its disk
    // holds.
    matched: str -> int,
    // How much of `log` it knows is committed.
    commit: int,
  }

  type Message =
    | RequestVote({ term: int, from: str, lastTerm: int, lastIndex: int })
    | Vote({ term: int, from: str, to: str, verdict: Verdict })
    | Append({ term: int, from: str, to: str, prev: int, prevTerm: int, entries: List[Entry], commit: int })
    | Ack({ term: int, from: str, to: str, index: int })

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

  /// How long a prefix `a` and `b` share.
  pure def common(a: List[Entry], b: List[Entry]): int =
    a.foldl((0, true), (acc, e) =>
      if (acc._2 and acc._1 < b.length() and b[acc._1] == e) (acc._1 + 1, true) else (acc._1, false)
    )._1

  /// How much of `s.log` its disk holds.
  pure def durable(s: Replica): int = common(s.log, s.disk)

  /// What a follower may acknowledge: as much as it has from the leader of
  /// its term and its disk holds.
  pure def acknowledged(s: Replica): int = min(s.verified, durable(s))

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
      { ...s, term: term, voted: Nobody, role: Follower, leader: Nobody, granted: Set(), verified: 0 }
    else
      s

  /// A replica after a crash: its disk and nothing else.
  pure def restarted(s: Replica): Replica = {
    ...s,
    log: s.disk,
    role: Follower,
    leader: Nobody,
    granted: Set(),
    verified: 0,
    matched: Replicas.mapBy(_ => 0),
    commit: 0,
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

  /// `r` stops waiting for a leader and stands in the next term.
  action timeout(r: str): bool = {
    val s = replicas.get(r)
    all {
      s.role != Leader,
      s.term < MaxTerm,
      replicas' = replicas.set(r, {
        ...s,
        term: s.term + 1,
        voted: r,
        role: Candidate,
        leader: Nobody,
        granted: Set(r),
        verified: 0,
      }),
      messages' = messages.union(Set(RequestVote({
        term: s.term + 1, from: r, lastTerm: lastTerm(s.log), lastIndex: s.log.length(),
      }))),
      elected' = elected,
      decided' = decided,
      broken' = broken,
    }
  }

  /// `r` answers a request for its vote. It grants it once a term, and
  /// only to a candidate whose log is at least as up to date as its own.
  action receiveVoteRequest(r: str, m: { term: int, from: str, lastTerm: int, lastIndex: int }): bool = {
    val s = heard(replicas.get(r), m.term)
    val upToDate = m.lastTerm > lastTerm(s.log) or (m.lastTerm == lastTerm(s.log) and m.lastIndex >= s.log.length())
    val grant = and {
      m.term == s.term,
      s.voted == Nobody or s.voted == m.from,
      upToDate,
    }
    all {
      r != m.from,
      replicas' = replicas.set(r, if (grant) { ...s, voted: m.from } else s),
      messages' = messages.union(Set(Vote({ term: s.term, from: r, to: m.from, verdict: if (grant) Granted else Refused }))),
      elected' = elected,
      decided' = decided,
      broken' = broken,
    }
  }

  /// `r` counts a vote; a quorum of them makes it the leader of its term,
  /// which appends a blank entry.
  action receiveVote(r: str, m: { term: int, from: str, to: str, verdict: Verdict }): bool = {
    val s = heard(replicas.get(r), m.term)
    val counted = if (s.role == Candidate and m.term == s.term and m.verdict == Granted) s.granted.union(Set(m.from)) else s.granted
    val wins = s.role == Candidate and counted.size() >= Quorum
    all {
      m.to == r,
      replicas' = replicas.set(r, if (wins)
        {
          ...s,
          granted: counted,
          role: Leader,
          leader: r,
          matched: Replicas.mapBy(_ => 0),
          log: s.log.append({ term: s.term, value: Blank }),
        }
      else
        { ...s, granted: counted }),
      messages' = messages,
      elected' = if (wins) elected.union(Set((s.term, r))) else elected,
      decided' = decided,
      broken' = broken,
    }
  }

  /// The leader `r` appends a client's value to its log, in memory only.
  /// `MaxLog` bounds what clients add; blank entries come on top.
  action propose(r: str, v: str): bool = {
    val s = replicas.get(r)
    all {
      s.role == Leader,
      s.log.length() < MaxLog,
      replicas' = replicas.set(r, { ...s, log: s.log.append({ term: s.term, value: v }) }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
    }
  }

  /// The leader `r` sends `to` its log after the first `prev` entries,
  /// synced or not.
  action sendAppend(r: str, peer: str, prev: int): bool = {
    val s = replicas.get(r)
    all {
      s.role == Leader,
      r != peer,
      prev <= s.log.length(),
      messages' = messages.union(Set(Append({
        term: s.term,
        from: r,
        to: peer,
        prev: prev,
        prevTerm: termAt(s.log, prev),
        entries: s.log.slice(prev, s.log.length()),
        commit: s.commit,
      }))),
      replicas' = replicas,
      elected' = elected,
      decided' = decided,
      broken' = broken,
    }
  }

  /// `r` takes entries from the leader of its term, if its log holds the
  /// entry they follow, in memory only.
  action receiveAppend(r: str, m: { term: int, from: str, to: str, prev: int, prevTerm: int, entries: List[Entry], commit: int }): bool = {
    val s = heard(replicas.get(r), m.term)
    val last = m.prev + m.entries.length()
    all {
      m.to == r,
      m.term == s.term,
      m.prev <= s.log.length(),
      termAt(s.log, m.prev) == m.prevTerm,
      replicas' = replicas.set(r, {
        ...s,
        role: Follower,
        leader: m.from,
        granted: Set(),
        log: merged(s.log, m.prev, m.entries),
        verified: max(s.verified, last),
        commit: max(s.commit, min(m.commit, last)),
      }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
    }
  }

  /// `r` writes its log to disk.
  action sync(r: str): bool = {
    val s = replicas.get(r)
    all {
      s.disk != s.log,
      replicas' = replicas.set(r, { ...s, disk: s.log }),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
    }
  }

  /// The follower `r` tells its leader how much of the leader's log its
  /// disk holds.
  action ack(r: str): bool = {
    val s = replicas.get(r)
    all {
      s.role == Follower,
      s.leader != Nobody,
      acknowledged(s) > 0,
      messages' = messages.union(Set(Ack({ term: s.term, from: r, to: s.leader, index: acknowledged(s) }))),
      replicas' = replicas,
      elected' = elected,
      decided' = decided,
      broken' = broken,
    }
  }

  /// The leader `r` learns how much of its log a follower's disk holds.
  action receiveAck(r: str, m: { term: int, from: str, to: str, index: int }): bool = {
    val s = heard(replicas.get(r), m.term)
    all {
      m.to == r,
      replicas' = replicas.set(r, if (s.role == Leader and m.term == s.term)
        { ...s, matched: s.matched.set(m.from, max(s.matched.get(m.from), m.index)) }
      else
        s),
      messages' = messages,
      elected' = elected,
      decided' = decided,
      broken' = broken,
    }
  }

  /// The leader `r` commits its log up to `n`: an entry of its own term
  /// that a quorum's disks hold, its own disk counted as far as it goes.
  action advanceCommit(r: str, n: int): bool = {
    val s = replicas.get(r)
    val holders = Replicas.filter(p => if (p == r) durable(s) >= n else s.matched.get(p) >= n)
    val after = decide(s.log, n, s.term)
    all {
      s.role == Leader,
      n > s.commit,
      n <= s.log.length(),
      s.log[n - 1].term == s.term,
      holders.size() >= Quorum,
      replicas' = replicas.set(r, { ...s, commit: n }),
      messages' = messages,
      elected' = elected,
      decided' = after._2,
      broken' = after._3,
    }
  }

  /// `r` stops and comes back with what its disk holds.
  action crash(r: str): bool = all {
    replicas' = replicas.set(r, restarted(replicas.get(r))),
    messages' = messages,
    elected' = elected,
    decided' = decided,
    broken' = broken,
  }

  action init: bool = all {
    replicas' = Replicas.mapBy(_ => {
      term: 0,
      voted: Nobody,
      disk: [],
      log: [],
      role: Follower,
      leader: Nobody,
      granted: Set(),
      verified: 0,
      matched: Replicas.mapBy(_ => 0),
      commit: 0,
    }),
    messages' = Set(),
    elected' = Set(),
    decided' = Map(),
    broken' = false,
  }

  /// One message, read by the replica it is for; a request for votes, by
  /// any replica but the candidate. The kinds take turns, so that a pool
  /// full of one kind does not starve the others in random runs.
  action deliver: bool = {
    val requests = messages.filter(m => match m { | RequestVote(_) => true | _ => false })
    val votes = messages.filter(m => match m { | Vote(_) => true | _ => false })
    val appends = messages.filter(m => match m { | Append(_) => true | _ => false })
    val acks = messages.filter(m => match m { | Ack(_) => true | _ => false })
    nondet kind = Set(requests, votes, appends, acks).filter(k => k != Set()).oneOf()
    nondet m = kind.oneOf()
    nondet voter = Replicas.oneOf()
    match m {
      | RequestVote(q) => receiveVoteRequest(voter, q)
      | Vote(q) => receiveVote(q.to, q)
      | Append(q) => receiveAppend(q.to, q)
      | Ack(q) => receiveAck(q.to, q)
    }
  }

  action step: bool = {
    nondet r = Replicas.oneOf()
    nondet peer = Replicas.oneOf()
    nondet v = Values.oneOf()
    nondet prev = 0.to(MaxLog).oneOf()
    nondet n = 1.to(MaxLog).oneOf()
    any {
      timeout(r),
      propose(r, v),
      sendAppend(r, peer, prev),
      sync(r),
      ack(r),
      advanceCommit(r, n),
      crash(r),
      deliver,
    }
  }

  /// `step`, weighted for random runs: a replica stands for election only
  /// while it knows no leader of its term, a crash or an election is a
  /// rare step, and a leader sends from an index its log has. Random runs
  /// of `step` mostly spend the terms on elections that nobody wins or on
  /// leaders that crash before they send anything; these reach commits,
  /// and commits in later terms, often. Every run of `progress` is a run
  /// of `step`.
  action progress: bool = {
    nondet r = Replicas.oneOf()
    nondet peer = Replicas.exclude(Set(r)).oneOf()
    nondet v = Values.oneOf()
    nondet prev = 0.to(replicas.get(r).log.length()).oneOf()
    nondet n = 1.to(MaxLog).oneOf()
    nondet rare = 0.to(5).oneOf()
    any {
      all { rare == 0, replicas.get(r).leader == Nobody, timeout(r) },
      all { rare == 0, crash(r) },
      propose(r, v),
      sendAppend(r, peer, prev),
      sync(r),
      ack(r),
      advanceCommit(r, n),
      deliver,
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

  /// A quorum's disks hold every committed entry: no crash loses one.
  val durability: bool =
    decided.keys().forall(i =>
      Replicas.filter(r => {
        val d = replicas.get(r).disk
        i <= d.length() and d[i - 1] == decided.get(i)._1
      }).size() >= Quorum
    )

  val safety: bool = and {
    electionSafety,
    logMatching,
    stateMachineSafety,
    leaderCompleteness,
    durability,
  }

  // Witnesses: states worth reaching, which `quint run` shows reachable by
  // finding a run that breaks them.

  val committedSomething: bool = decided.keys().size() == 0
  val committedInALaterTerm: bool = not(decided.keys().exists(i => decided.get(i)._2 >= 2))
}

/// Three voters.
module n3 {
  import raft(
    Replicas = Set("n1", "n2", "n3"),
    Values = Set("a", "b"),
    MaxTerm = 3,
    MaxLog = 3,
  ).*

  /// n1 asks for the votes of term 1 and n2 grants its own.
  run electN1 =
    init
      .then(timeout("n1"))
      .then(receiveVoteRequest("n2", { term: 1, from: "n1", lastTerm: 0, lastIndex: 0 }))
      .then(receiveVote("n1", { term: 1, from: "n2", to: "n1", verdict: Granted }))

  pure val B1: Entry = { term: 1, value: Blank }
  pure val A1: Entry = { term: 1, value: "a" }

  /// The elected n1 appends `a` after its blank entry and sends both to
  /// n2.
  run n2TakesA =
    electN1
      .then(propose("n1", "a"))
      .then(sendAppend("n1", "n2", 0))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [B1, A1], commit: 0 }))

  /// Both disks hold `a`, and n1 commits it.
  run electAndCommitTest =
    n2TakesA
      .then(sync("n2"))
      .then(ack("n2"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 2 }))
      .then(sync("n1"))
      .then(advanceCommit("n1", 2))
      .expect(decided.get(2)._1 == A1 and decided.get(1)._1 == B1 and safety)

  /// The leader's disk need not be among the quorum: n2's and n3's disks
  /// hold `a`, n1's does not yet, and n1 commits it.
  run commitBeforeTheLeadersSyncTest =
    n2TakesA
      .then(sendAppend("n1", "n3", 0))
      .then(receiveAppend("n3", { term: 1, from: "n1", to: "n3", prev: 0, prevTerm: 0, entries: [B1, A1], commit: 0 }))
      .then(sync("n2"))
      .then(sync("n3"))
      .then(ack("n2"))
      .then(ack("n3"))
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 2 }))
      .then(receiveAck("n1", { term: 1, from: "n3", to: "n1", index: 2 }))
      .then(advanceCommit("n1", 2))
      .expect(replicas.get("n1").disk == [] and safety)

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
      .then(receiveAck("n1", { term: 1, from: "n2", to: "n1", index: 2 }))
      .then(advanceCommit("n1", 2))
      .fail()

  /// A crash loses what the disk does not hold.
  run aCrashLosesTheUnsyncedTest =
    n2TakesA
      .then(crash("n2"))
      .expect(replicas.get("n2").log == [] and replicas.get("n2").term == 1 and safety)

  /// A stale message does not cut what a later one appended: n2 holds
  /// the blank entry, `a` and `b`, and takes the message that sent the
  /// first two once more.
  run aStaleAppendCutsNothingTest =
    n2TakesA
      .then(propose("n1", "b"))
      .then(sendAppend("n1", "n2", 2))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 2, prevTerm: 1, entries: [{ term: 1, value: "b" }], commit: 0 }))
      .then(receiveAppend("n2", { term: 1, from: "n1", to: "n2", prev: 0, prevTerm: 0, entries: [B1, A1], commit: 0 }))
      .expect(replicas.get("n2").log.length() == 3)

  /// n2 voted for n1 in term 1 and grants n3 nothing in it.
  run oneVoteATermTest =
    electN1
      .then(receiveVoteRequest("n2", { term: 1, from: "n3", lastTerm: 0, lastIndex: 0 }))
      .expect(messages.contains(Vote({ term: 1, from: "n2", to: "n3", verdict: Refused })))

  /// n1 commits `a` with n2; n3, whose log is empty, stands in term 2 and
  /// n2 refuses it its vote.
  run anOutOfDateCandidateGetsNoVoteTest =
    electAndCommitTest
      .then(timeout("n3"))
      .then(timeout("n3"))
      .then(receiveVoteRequest("n2", { term: 2, from: "n3", lastTerm: 0, lastIndex: 0 }))
      .expect(messages.contains(Vote({ term: 2, from: "n2", to: "n3", verdict: Refused })))

  /// n1 appends `a` in term 1 and syncs it, n2 syncs it too, then n2 leads
  /// term 2 (n3 votes). Entries of an earlier term on a quorum's disks are
  /// not committed by counting: the leader of term 2 commits only up to
  /// one of its own, and the earlier ones with it.
  run anOldEntryIsNotCommittedByCountingTest =
    n2TakesA
      .then(sync("n1"))
      .then(sync("n2"))
      .then(timeout("n2"))
      .then(receiveVoteRequest("n3", { term: 2, from: "n2", lastTerm: 1, lastIndex: 2 }))
      .then(receiveVote("n2", { term: 2, from: "n3", to: "n2", verdict: Granted }))
      .then(sendAppend("n2", "n3", 0))
      .then(receiveAppend("n3", { term: 2, from: "n2", to: "n3", prev: 0, prevTerm: 0, entries: [B1, A1, { term: 2, value: Blank }], commit: 0 }))
      .then(sync("n3"))
      .then(ack("n3"))
      .then(receiveAck("n2", { term: 2, from: "n3", to: "n2", index: 3 }))
      .then(advanceCommit("n2", 2))
      .fail()

  /// n2 voted for n1 in term 1 and crashed: it still grants n3 nothing in
  /// term 1.
  run aCrashKeepsTheVoteTest =
    electN1
      .then(crash("n2"))
      .then(receiveVoteRequest("n2", { term: 1, from: "n3", lastTerm: 0, lastIndex: 0 }))
      .expect(messages.contains(Vote({ term: 1, from: "n2", to: "n3", verdict: Refused })))
}
