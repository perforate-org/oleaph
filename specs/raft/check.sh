#!/usr/bin/env bash
# The checks of raft.qnt, the CFT consensus of crates/replication/cft,
# which crates/replication/raft runs shards on. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=raft.qnt
# Each takes minutes: CI gives it a job of its own (specs/parts.sh).
own_jobs="mutants simulate"
# The mutants take half an hour on a slow CI runner, which is all a job has.
mutants_shards=3

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a commit, a commit before the leader's own
  # sync, a crash that loses what it had not synced, and a leader of a
  # later term that holds an earlier term's entry.
  step "scenarios of n3"
  quint test "${backend[@]}" --main n3 "$spec"
  # n3's also show a follower catch up from a snapshot, which keeps
  # the entries after it when it comes late. m4's show a change of
  # members commit, and its leader, left out, step down.
  step "scenarios of m4"
  quint test "${backend[@]}" --main m4 "$spec"
  # n2's show two voters come back after one lost its disk.
  step "scenarios of n2"
  quint test "${backend[@]}" --main n2 "$spec"
  # n4's and n5's show what a voter that lost its disk forgot not lose a
  # write: random runs seldom find those (one in thousands at best).
  step "scenarios of n4"
  quint test "${backend[@]}" --main n4 "$spec"
  step "scenarios of n5"
  quint test "${backend[@]}" --main n5 "$spec"

  mutants=(
    "the leader counts its log in memory|s/if \(p == r\) counted\(s\) >= n/if (p == r) s.log.length() >= n/"
    "a follower acknowledges what its disk lacks|s/pure def acknowledged\(s: Replica\): int = min\(s\.verified, held\(s\)\)/pure def acknowledged(s: Replica): int = s.verified/"
    "a change counts from memory|s/if \(s\.loose\) firm\(s\) else/if (s.loose) s.log.length() else/"
    "a crash while loose forgets nothing|s/recall: if \(s\.loose and s\.recall == Whole\) Forgetful else s\.recall,/recall: s.recall,/"
    "a replica that forgot votes|s/      if \(m\.revive\) named else s\.recall == Whole or invited,\n//"
    "a replica that forgot would vote|s/      s\.recall == Whole or \(m\.founding and s\.recall == Empty\),\n//"
    "a revival takes a quorum|s/if \(s\.reviving\) revives\(s, counted, hurt\) else //"
    "a revival counts no voter that forgot|s/revives\(s, granted\.union\(forgot\), hurt\)/revives(s, granted, hurt)/"
    "a revival counts no grant|s/revives\(s, granted\.union\(forgot\), hurt\)/revives(s, forgot, hurt)/"
    "any append ends forgetting|s/val known = m\.incarnation == s\.incarnation/val known = true/"
    "an append up to the commit ends forgetting|s/val known = m\.incarnation == s\.incarnation/val known = m.commit <= last/"
    "an append that stops short ends forgetting|s/ and m\.whole$//m"
    "a new incarnation keeps what the old told|s/if \(m\.incarnation > known\) \(if \(m\.empty\) 0 else m\.index\)\n      else if \(m\.empty\) s\.matched\.get\(m\.from\)\n      else if \(m\.incarnation == known\)/if (m.empty) s.matched.get(m.from)\n      else if (m.incarnation >= known)/"
    "an old incarnation tells|s/      else s\.matched\.get\(m\.from\)\n/      else max(s.matched.get(m.from), m.index)\n/"
    "tightens before it syncs|s/      s\.disk == s\.log,\n      replicas' = replicas\.set\(r, \{ \.\.\.s, loose: false \}\),/      replicas' = replicas.set(r, { ...s, loose: false }),/"
    "a leader remembers a member it left out|s/if \(followed\(m\)\.contains\(p\)\) s\.matched\.get\(p\) else 0/s.matched.get(p)/"
    "a replica that is no member tells|s/ and followed\(membersOf\(s\.log\)\)\.contains\(m\.from\)\)/)/"
    "commits an earlier term's entry by counting|s/    s\.log\[n - 1\]\.term == s\.term,\n//"
    "votes for an out-of-date log|s/      upToDate\(s, m\.lastTerm, m\.lastIndex\),\n      if \(m\.revive\)/      if (m.revive)/"
    "would vote for an out-of-date log|s/val behind = upToDate\(s, m\.lastTerm, m\.lastIndex\) and /val behind = /"
    "a follower that waits reads a request for votes|s/      not\(replicas\.get\(r\)\.role == Follower and replicas\.get\(r\)\.waits\) or \(m\.revive and not\(stands\(replicas\.get\(r\)\)\)\) or m\.handed,\n//"
    "a follower that waits would vote|s/      s\.role != Leader and not\(s\.role == Follower and s\.waits\),/      s.role != Leader,/"
    "a later term stops a follower waiting|s/waits: s\.role == Follower and s\.waits,/waits: false,/"
    "a crash stops a follower waiting|s/    leader: Nobody,\n    waits: true,\n    deadline: t \+ Patience,/    leader: Nobody,\n    waits: false,\n    deadline: t + Patience,/"
    "a crash forgets how long to wait|s/    deadline: t \+ Patience,/    deadline: t,/"
    "a waiting follower stands before its deadline|s/      not\(s\.role == Follower and s\.waits\) or now >= s\.deadline,\n//"
    "an append does not renew the wait|s/        deadline: now \+ Patience,\n        stamp: max/        stamp: max/"
    "a lease outlasts the patience|s/s\.stamps\.get\(p\) \+ Patience > now/s.stamps.get(p) + Patience + 1 > now/"
    "a lease needs no entry of the leader's term|s/      termAt\(s\.log, s\.commit\) == s\.term,\n      quorum\(membersOf\(s\.log\), fresh\),/      quorum(membersOf(s.log), fresh),/"
    "a follower echoes the time, not the stamp it took|s/index: acknowledged\(s\), stamp: s\.stamp/index: acknowledged(s), stamp: now/"
    "a replica that may not stand never stops waiting|s/\{ \.\.\.s, leader: Nobody, waits: false, stamp: -1 \}/{ ...s, leader: Nobody, stamp: -1 }/"
    "stands without asking|s/    val alone = normal or revives\(s, Set\(r\), hurt\)/    val alone = true/"
    "a candidate counts pre-votes|s/        s\.role == PreCandidate,\n        m\.term == s\.term \+ 1,/        m.term == s.term + 1,/"
    "a refusal of a later term is not taken|s/        replicas' = replicas\.set\(r, heard\(s, m\.term\)\),/        replicas' = replicas,/"
    "a refusal carries the asked term|s/else \{ term: s\.term, from: r, to: m\.from, verdict: Refused/else { term: m.term, from: r, to: m.from, verdict: Refused/"
    "votes twice in a term|s/      s\.voted == Nobody or \(s\.voted == m\.from and s\.votedIn == m\.incarnation\),/      true,/"
    "votes again for a candidate that lost its disk|s/ and s\.votedIn == m\.incarnation\)/)/"
    "a vote asked for before the disk was lost counts|s/val counts = s\.role == Candidate and m\.term == s\.term and m\.asked == s\.incarnation/val counts = s.role == Candidate and m.term == s.term/"
    "a pre-vote asked for before the disk was lost counts|s/        m\.asked == s\.incarnation,\n//"
    "an old request to revive counts|s/if \(m\.revive\) named else/if (m.revive) true else/"
    "a stale message cuts the log|s/    else if \(prev \+ n <= log\.length\(\)\)\n      log\n    else\n/    else\n/"
    "a quorum of one|s/2 \* group\.intersect\(holders\)\.size\(\) > group\.size\(\)/group.intersect(holders).size() > 0/"
    "a joint decision takes the new voters alone|s/majority\(m\.old, holders\) and //"
    "changes before the last change commits|s/    lastChange\(s\.log\) <= s\.commit,\n//"
    "changes before it commits in its term|s/    termAt\(s\.log, s\.commit\) == s\.term,\n  \}/  }/"
    "skips the joint entry|s/val target = if \(new == m\.new\)/val target = if (true)/"
    "only the last change's voters stand|s/    lastChange\(s\.log\) > s\.commit and voters/    false and voters/"
    "a learner stands|s/    val may = eligible\(r, s\)/    val may = true/"
    "a leader left out keeps leading|s/      replicas' = replicas\.set\(r, \{ \.\.\.s, role: Follower, leader: Nobody \}\),/      replicas' = replicas,/"
    "a snapshot holds an uncommitted entry|s/      n <= s\.commit,\n/      n <= s.log.length(),\n/"
    "compacts what its disk lacks|s/      n <= durable\(s\),\n//"
    "a snapshot received is not on disk|s/log: m\.state, disk: m\.state, healing/log: m.state, healing/"
    "a late snapshot cuts the entries after it|s/      else if \(holds\)/      else if (false)/"
    "a leader sends entries from inside its snapshot|s/      s\.base <= prev,\n//"
    "a crash forgets that the snapshot is committed|s/    commit: s\.base,\n  \}/    commit: 0,\n  }/"
    "a replica nobody founded stands|s/  pure val Start: Members = \{ old: Set\(\), new: Set\(\), learners: Set\(\) \}/  pure val Start: Members = { old: Initial, new: Initial, learners: Set() }/"
    "founds a shard that is under way|s/  val unfounded: bool = and \{/  val unfounded: bool = or {\n    true,/"
    "a voter of the founder founds the shard|s/    Set\(Empty, Founding\)\.contains\(replicas\.get\(r\)\.recall\),\n//"
    "a seed is not in its snapshot|s/disk: \[First\], base: 1 \}, now\), recall: Founding/disk: [First], base: 0 }, now), recall: Founding/"
    "hands its lead to a voter that lacks its log|s/      s\.matched\.get\(peer\) >= s\.log\.length\(\),\n//"
    "hands its lead before it settles|s/      settled\(s\),\n      not\(joint\(m\)\),\n      peer != r,/      not(joint(m)),\n      peer != r,/"
    "a leader that hands its lead keeps leading|s/      replicas' = replicas\.set\(r, \{ \.\.\.s, role: Follower, leader: Nobody \}\),\n      messages' = messages\.union\(Set\(Handover/      replicas' = replicas,\n      messages' = messages.union(Set(Handover/"
    "a follower stands for any handover|s/      s\.leader == m\.from,\n//"
    "a waiting follower ignores the replica handed the lead|s/ or m\.handed,/,/"
    "a replica that dropped its log votes as if it never had one|s/    covers\(endTerm, endIndex, s\.ended\.term, s\.ended\.index\),\n//"
    "a replica that dropped its log stands on less|s/and \{\n    regained\(s\),/and {/"
    "a state takes the place of its log, which forgets where it ended|s/base: n, ended: ended \}/base: n }/"
    "a replica drops its log and forgets where it ended|s/    ended: ending\(s\),/    ended: s.ended,/"
    "a snapshot in place of a log forgets where that ended|s/healing: 0, ended: ending\(s\) \}/healing: 0 }/"
    "a replica that comes back goes on with its old log|s/if \(back > s\.left\)/if (false)/"
    "a replica that comes back forgets what for|s/    left: left,/    left: s.left,/"
    "a snapshot in place of the change that left it out|s/      absences\(r, s\.log\.slice\(0, n\), s\.base\)\.gone == 0,\n//"
    "a dismissal that names no change|s/drops\(s, renamed\(s, m\.incarnation\), m\.left\)/drops(s, renamed(s, m.incarnation), s.left)/"
    "dismisses before the change commits|s/      settled\(s\),\n      m\.from != r,/      m.from != r,/"
    "dismisses a member|s/      not\(followed\(membersOf\(s\.log\)\)\.contains\(m\.from\)\),\n      replicas'/      replicas'/"
    "counts what a dismissed replica told before|s/\{ \.\.\.s, incarnations: s\.incarnations\.set\(m\.from, named\) \}/s/"
    "a leader forgets whom it dismissed|s/followed\(m\)\.contains\(p\) or not\(followed\(membersOf\(s\.log\)\)\.contains\(p\)\)/followed(m).contains(p)/"
    "a member stays in the incarnation it was dismissed from|s/        incarnation: renamed\(s, m\.incarnation\),\n//"
    "a late dismissal drops the log|s/      m\.term == s\.term,\n      m\.incarnation > s\.incarnation,/      m.term == s.term,/"
    "a dismissal of an earlier term drops the log|s/      m\.term == s\.term,\n      m\.incarnation > s\.incarnation,/      m.incarnation > s.incarnation,/"
    "a replica whose disk lost entries does not know|s/recall: if \(s\.recall == Empty or s\.recall == Founding\) Empty else Damaged,/recall: s.recall,/"
    "a replica does not say that its disk lost something|s/damaged: lost\(s\), incarnation/damaged: false, incarnation/"
    "a vote does not say that the disk lost something|s/damaged: grant and lost\(s\) and not\(invited\)/damaged: false/"
    "a quorum whose disks lost something revives a shard|s/    blocks\(membersOf\(s\.log\), answered\.exclude\(hurt\)\),\n//"
    "a replica is whole before its disk holds the log|s/healing > 0 and holds >= healing/healing > 0/"
    "a replica that forgot remembers by a change in memory|s/held\(\{ \.\.\.s, log: log \}\)/log.length()/"
    "a leader that forgot remembers by a change in memory|s/ and s\.loose and firm\(s\) == s\.log\.length\(\)/ and s.loose/"
    "a sync makes any replica whole|s/if \(s\.healing > 0 or \(s\.recall == Founding/if (s.healing >= 0 or (s.recall == Founding/"
    "a cut log heals as far as before|s/val asked = if \(common\(s\.log, log\) >= s\.healing\) s\.healing else 0/val asked = s.healing/"
    "an empty replica's log counts|s/if \(m\.empty\) 0 else m\.index/m.index/"
    "an empty replica's echo counts|s/if \(m\.empty\) \(if \(m\.incarnation > known\) -1 else s\.stamps\.get\(m\.from\)\) else max/max/"
    "vouches for an empty replica at once|s/if \(since < 0 or backed\(r, s, peer, since\)\)/if (true)/"
    "vouches one entry early|s/\(if \(p == r\) counted\(s\) else s\.matched\.get\(p\)\) >= since/(if (p == r) counted(s) else s.matched.get(p)) >= since - 1/"
    "a revival makes its leader whole|s/recall: if \(memory\) Whole else s\.recall,/recall: if (s.reviving) Whole else s.recall,/"
    "a damaged leader is never whole|s/healing: if \(s\.recall == Damaged or .*? else 0,/healing: 0,/"
    "an empty leader is never whole|s/    if \(not\(s\.role == Leader and s\.recall == Empty/    if (true or not(s.role == Leader and s.recall == Empty/"
    "nobody has to vouch for an empty leader|s/ and backed\(r, s, r, first\)//"
    "an empty leader counts its own log|s/if \(s\.recall == Empty or s\.recall == Founding\) 0 else held\(s\)/held(s)/"
    "an empty leader holds a lease|s/      s\.recall != Empty,\n//"
    "a leader appends nothing for an empty replica|s/val emptied = m\.empty and m\.incarnation > known/val emptied = false/"
    "a replica goes on by itself in an incarnation that a leader may have named|s/pure def unnamed\(s: Replica\): int = s\.incarnation \+ 2/pure def unnamed(s: Replica): int = s.incarnation + 1/"
    "a founder sends its log before its disk holds it|s/      s\.recall != Founding,\n//"
    "a founder never becomes whole|s/ or \(s\.recall == Founding and lastTerm\(s\.log\) > 0\)//"
    "a founder that follows another still founds|s/if \(s\.recall == Founding\) Empty else s\.recall$/s.recall/m"
    "an old request to found makes a wiped replica whole|s/s\.recall == Empty and not\(m\.revive\) and named/s.recall == Empty and not(m.revive) and m.met.exists(p => p._1 == r)/"
    "a revival makes an empty voter whole|s/s\.recall == Empty and not\(m\.revive\) and named/s.recall == Empty and named/"
    "an empty replica takes the incarnation named|s/    else if \(s\.recall == Empty or s\.recall == Founding\) named \+ 1\n//"
    "a wiped replica starts from its seed again|s/      not\(planted\.contains\(r\)\),\n//"
    "a late append cuts what is committed|s/      common\(s\.log, log\) >= s\.commit,\n//"
    "an append leaves the log ending in an earlier term|s/      common\(s\.log, log\) == s\.log\.length\(\) or lastTerm\(log\) == m\.term,\n//"
    "a machine applied what did not commit|s/      n <= s\.commit,\n      behind implies/      n <= s.log.length(),\n      behind implies/"
    "a log goes on from before what the state holds|s/val behind = durable\(s\) < n/val behind = false/"
    "a crash forgets the vote|s/    log: s\.disk,\n    role: Follower,/    log: s.disk,\n    voted: Nobody,\n    role: Follower,/"
  )
  check_mutants "$spec" n3 m4 n2 n4 n5
fi

# A run of the simulations takes over an hour on a CI runner's four cores, and
# half as long again on a slow one: CI splits them into this many jobs
# (specs/parts.sh), each of which has half an hour.
simulate_shards=16
if runs simulate; then
  # Random runs of `step` seldom commit anything (see `progress`), so the
  # simulations take `progress`, whose runs are runs of `step`.
  # m4's runs start at `ledInit`, with a leader that has committed an entry
  # of its term, and take twice the steps: from `init`, random runs seldom
  # get as far as a committed change of voters. Those of `left` start at
  # `leftInit`, where a change left two replicas out, one of which never
  # heard of it: at random, a replica seldom drops its log otherwise.
  n3=(--main n3 --max-steps "$steps")
  m4=(--main m4 --init ledInit --max-steps "$((steps * 2))")
  left=(--main m4 --init leftInit --max-steps "$((steps * 2))")
  # A follower that takes the leader's snapshot takes a leader that
  # compacted while it lagged: twice the steps.
  n3long=(--main n3 --max-steps "$((steps * 2))")
  # A second leader that commits takes a pre-vote, an election and its
  # entry on most disks: four times the steps, after the first one's.
  m4long=(--main m4 --init ledInit --max-steps "$((steps * 4))")
  # One simulation, "safety INSTANCE" for `safety` in a share of the
  # runs, or "witness NAME INSTANCE SEED" for a witness (see `reaches`),
  # which a simulation that never breaks it never reached the states it
  # names.
  # (Plain arrays and `case`: macOS's bash 3.2 has no name references.)
  simulation() {
    local kind name instance seed
    read -r kind name instance seed <<< "$1"
    local -a options
    case "${instance:-$name}" in
      n3) options=("${n3[@]}") ;;
      m4) options=("${m4[@]}") ;;
      left) options=("${left[@]}") ;;
      n3long) options=("${n3long[@]}") ;;
      m4long) options=("${m4long[@]}") ;;
    esac
    if [ "$kind" = safety ]; then
      step "simulation of $name: safety, $share runs"
      quint run "${backend[@]}" "${options[@]}" --step progress --invariant safety \
        --max-samples "$share" "$spec"
    else
      step "simulation reaches the states $name rules out"
      # A witness stops at the first run that reaches them, so three times
      # the runs cost nothing when it is reached early.
      reaches "$name" "$seed" "$((samples * 3))" "${options[@]}" --step progress "$spec"
    fi
  }
  # Each instance's runs for `safety` in a share per core of each job, side by
  # side with the witnesses, the longest first: one simulation of m4 alone took
  # longer than CI waits for the whole job.
  cores="$(getconf _NPROCESSORS_ONLN 2> /dev/null || echo 2)"
  shares="$((cores * simulate_shards))"
  share="$(((samples + shares - 1) / shares))"
  simulations=()
  for instance in n3 m4 left; do
    for ((index = 0; index < shares; index++)); do
      simulations+=("safety $instance")
    done
  done
  simulations+=(
    "witness installedSnapshot n3long 0x97e9d81d31b9f"
    "witness refilledADisk n3long 0x153f70fb9a17e"
    "witness committedInALaterTerm m4long 0x1f94fee0b28ba0"
    "witness heldLease n3long 0x557833647778e"
    "witness committedSomething n3 0x987"
    "witness changedVoters m4 0x13f739713ea456"
    "witness ledByHandover m4 0x11bf59a8d8d26e"
    "witness tookBackAVoter m4 0x139573f0065b41"
    "witness droppedAndCameBack left 0x14d6da0758b30e"
    "witness cameBackUntold left 0x9901cc9ff5f31"
  )
  kept=()
  for position in "${!simulations[@]}"; do
    if mine "$position"; then
      kept+=("${simulations[position]}")
    fi
  done
  side_by_side simulation "${kept[@]}"
fi

if runs replay; then
  # Trace validation: runs of the model, replayed step by step against the
  # code (crates/replication/cft/src/core/trace.rs), which must do what the model did.
  # The fixed runs in traces/ break a witness: in m4-later-term.itf.json
  # (`committedInALaterTerm`) a leader commits an earlier term's entry
  # with one of its own, in m4-changed-voters.itf.json (`changedVoters`)
  # a change of voters commits, in n3-installed-snapshot.itf.json
  # (`installedSnapshot`) a follower takes the leader's snapshot in place
  # of its log, in m4-handed.itf.json (`ledByHandover`) a leader hands its
  # lead to a voter, which the others elect, in m4-took-back.itf.json
  # (`tookBackAVoter`) a leader takes back a voter it left out, in
  # m4-dropped.itf.json (`droppedAndCameBack`) a replica left out drops
  # its log and takes part again, in m4-untold.itf.json (`cameBackUntold`)
  # one does so that nobody told it was left out, and in
  # n3-refilled.itf.json (`refilledADisk`) one whose disk lost everything
  # takes the log again. A change to the model that they no longer follow
  # needs new ones, made the same way: `quint run --mbt --out-itf` with the
  # witness as the invariant, and the options above. In m4-ahead.itf.json a
  # state on disk takes the place of a log that lacks what it holds
  # (`crashApplied`), which no witness tells from a snapshot: it came of
  # `progress` with that step in place of others that are as seldom. In
  # m4-awaits-disk.itf.json a loose replica that forgot takes a change,
  # which counts only from its disk, and remembers once that holds it: it
  # came of `progress` with little else than the steps to that.
  # m4-before-start.itf.json came the same way, of the steps that
  # `aPieceBeforeTheSnapshotsEndTellsNothingTest` takes: n4 starts again from
  # its snapshot, and the first append it takes ends before that.
  record_step=progress record_traces "$spec" n3
  record_step=progress record_init=ledInit record_traces "$spec" m4
  record_step=progress record_init=leftInit record_name=m4-left record_traces "$spec" m4
  cp traces/*.itf.json "$replayed/"
  step "trace validation: $traces runs of $trace_steps steps of n3, of m4 and of m4-left, and the fixed ones, replayed against crates/replication/cft"
  OLEAPH_CFT_TRACES="$replayed" cargo test --locked -q -p oleaph-cft --lib core::trace
fi

if runs verify; then
  step "model checking of n3: safety in every run of $depth steps"
  quint verify --main n3 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
