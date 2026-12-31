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

  mutants=(
    "the leader counts its log in memory|s/if \(p == r\) held\(s\) >= n/if (p == r) s.log.length() >= n/"
    "a follower acknowledges what its disk lacks|s/pure def acknowledged\(s: Replica\): int = min\(s\.verified, held\(s\)\)/pure def acknowledged(s: Replica): int = s.verified/"
    "a crash while loose forgets nothing|s/    forgetful: s\.forgetful or s\.loose,/    forgetful: s.forgetful,/"
    "a replica that forgot votes|s/      not\(s\.forgetful\) or m\.revive,\n//"
    "a replica that forgot would vote|s/      not\(s\.forgetful\),\n      behind,/      behind,/"
    "a revival takes a quorum|s/if \(s\.reviving\) everyone\(s, counted\) else //"
    "a revival counts no voter that forgot|s/everyone\(s, granted\.union\(forgot\)\)/everyone(s, granted)/"
    "a revival counts no grant|s/everyone\(s, granted\.union\(forgot\)\)/everyone(s, forgot)/"
    "any append ends forgetting|s/forgetful: s\.forgetful and m\.incarnation != s\.incarnation,/forgetful: false,/"
    "an append up to the commit ends forgetting|s/forgetful: s\.forgetful and m\.incarnation != s\.incarnation,/forgetful: s.forgetful and m.commit > last,/"
    "a new incarnation keeps what the old told|s/if \(m\.incarnation > known\) m\.index\n      else if \(m\.incarnation == known\)/if (m.incarnation >= known)/"
    "an old incarnation tells|s/      else s\.matched\.get\(m\.from\)\n/      else max(s.matched.get(m.from), m.index)\n/"
    "tightens before it syncs|s/      s\.disk == s\.log,\n      replicas' = replicas\.set\(r, \{ \.\.\.s, loose: false \}\),/      replicas' = replicas.set(r, { ...s, loose: false }),/"
    "a leader remembers a member it left out|s/if \(followed\(m\)\.contains\(p\)\) s\.matched\.get\(p\) else 0/s.matched.get(p)/"
    "a replica that is no member tells|s/ and followed\(membersOf\(s\.log\)\)\.contains\(m\.from\)\)/)/"
    "commits an earlier term's entry by counting|s/    s\.log\[n - 1\]\.term == s\.term,\n//"
    "votes for an out-of-date log|s/      upToDate\(s, m\.lastTerm, m\.lastIndex\),\n      not\(s\.forgetful\) or m\.revive,/      true,\n      not(s.forgetful) or m.revive,/"
    "would vote for an out-of-date log|s/val behind = upToDate\(s, m\.lastTerm, m\.lastIndex\) and /val behind = /"
    "a follower that waits reads a request for votes|s/      not\(replicas\.get\(r\)\.role == Follower and replicas\.get\(r\)\.waits\) or \(m\.revive and replicas\.get\(r\)\.forgetful\) or m\.handed,\n//"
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
    "stands without asking|s/    val alone = normal or everyone\(s, Set\(r\)\)/    val alone = true/"
    "a candidate counts pre-votes|s/        s\.role == PreCandidate,\n        m\.term == s\.term \+ 1,/        m.term == s.term + 1,/"
    "a refusal of a later term is not taken|s/        replicas' = replicas\.set\(r, heard\(s, m\.term\)\),/        replicas' = replicas,/"
    "a refusal carries the asked term|s/\{ term: s\.term, from: r, to: m\.from, verdict: Refused, forgot: false \}/{ term: m.term, from: r, to: m.from, verdict: Refused, forgot: false }/"
    "votes twice in a term|s/      s\.voted == Nobody or s\.voted == m\.from,/      true,/"
    "a stale message cuts the log|s/    else if \(prev \+ n <= log\.length\(\)\)\n      log\n    else\n/    else\n/"
    "a quorum of one|s/2 \* group\.intersect\(holders\)\.size\(\) > group\.size\(\)/group.intersect(holders).size() > 0/"
    "a joint decision takes the new voters alone|s/majority\(m\.old, holders\) and //"
    "changes before the last change commits|s/    lastChange\(s\.log\) <= s\.commit,\n//"
    "changes before it commits in its term|s/    termAt\(s\.log, s\.commit\) == s\.term,\n  \}/  }/"
    "skips the joint entry|s/val target = if \(new == m\.new\)/val target = if (true)/"
    "only the last change's voters stand|s/    lastChange\(s\.log\) > s\.commit and voters/    false and voters/"
    "a learner stands|s/    val stands = eligible\(r, s\)/    val stands = true/"
    "a leader left out keeps leading|s/      replicas' = replicas\.set\(r, \{ \.\.\.s, role: Follower, leader: Nobody \}\),/      replicas' = replicas,/"
    "a snapshot holds an uncommitted entry|s/      n <= s\.commit,\n/      n <= s.log.length(),\n/"
    "compacts what its disk lacks|s/      n <= durable\(s\),\n//"
    "a snapshot received is not on disk|s/log: m\.state, disk: m\.state \}/log: m.state }/"
    "a late snapshot cuts the entries after it|s/      else if \(holds\)/      else if (false)/"
    "a leader sends entries from inside its snapshot|s/      s\.base <= prev,\n//"
    "a crash forgets that the snapshot is committed|s/    commit: s\.base,\n  \}/    commit: 0,\n  }/"
    "a replica nobody founded stands|s/  pure val Start: Members = \{ old: Set\(\), new: Set\(\), learners: Set\(\) \}/  pure val Start: Members = { old: Initial, new: Initial, learners: Set() }/"
    "founds a shard that is under way|s/  val unfounded: bool = Replicas\.forall\(q => replicas\.get\(q\)\.log == \[\] and replicas\.get\(q\)\.disk == \[\]\)/  val unfounded: bool = true/"
    "a seed is not in its snapshot|s/disk: \[Founding\], base: 1 \}/disk: [Founding], base: 0 }/"
    "hands its lead to a voter that lacks its log|s/      s\.matched\.get\(peer\) >= s\.log\.length\(\),\n//"
    "hands its lead before it settles|s/      settled\(s\),\n      not\(joint\(m\)\),\n      peer != r,/      not(joint(m)),\n      peer != r,/"
    "a leader that hands its lead keeps leading|s/      replicas' = replicas\.set\(r, \{ \.\.\.s, role: Follower, leader: Nobody \}\),\n      messages' = messages\.union\(Set\(Handover/      replicas' = replicas,\n      messages' = messages.union(Set(Handover/"
    "a follower stands for any handover|s/      s\.leader == m\.from,\n//"
    "a waiting follower ignores the replica handed the lead|s/ or m\.handed,/,/"
    "a replica that dropped its log votes as if it never had one|s/    covers\(endTerm, endIndex, s\.ended\.term, s\.ended\.index\),\n//"
    "a replica that dropped its log stands on less|s/and \{\n    regained\(s\),/and {/"
    "a replica drops its log and forgets where it ended|s/ended: if \(regained\(s\)\) \{ term: lastTerm\(s\.log\), index: s\.log\.length\(\) \} else s\.ended/ended: s.ended/"
    "a replica that comes back goes on with its old log|s/if \(back > s\.left\)/if (false)/"
    "a replica that comes back forgets what for|s/    left: left,/    left: s.left,/"
    "a snapshot in place of the change that left it out|s/      absences\(r, s\.log\.slice\(0, n\), s\.base\)\.gone == 0,\n//"
    "a dismissal that names no change|s/drops\(s, m\.incarnation, m\.left\)/drops(s, m.incarnation, s.left)/"
    "dismisses before the change commits|s/      settled\(s\),\n      m\.from != r,/      m.from != r,/"
    "dismisses a member|s/      not\(followed\(membersOf\(s\.log\)\)\.contains\(m\.from\)\),\n      replicas'/      replicas'/"
    "counts what a dismissed replica told before|s/\{ \.\.\.s, incarnations: s\.incarnations\.set\(m\.from, named\) \}/s/"
    "a leader forgets whom it dismissed|s/followed\(m\)\.contains\(p\) or not\(followed\(membersOf\(s\.log\)\)\.contains\(p\)\)/followed(m).contains(p)/"
    "a member stays in the incarnation it was dismissed from|s/        incarnation: max\(s\.incarnation, m\.incarnation\),\n//"
    "a late dismissal drops the log|s/      m\.term == s\.term,\n      m\.incarnation > s\.incarnation,/      m.term == s.term,/"
    "a dismissal of an earlier term drops the log|s/      m\.term == s\.term,\n      m\.incarnation > s\.incarnation,/      m.incarnation > s.incarnation,/"
    "a machine applied what did not commit|s/      n <= s\.commit,\n      n <= s\.disk\.length\(\),/      n <= s.disk.length(),/"
    "a machine that applied what its disk lost|s/      n <= s\.commit,\n      n <= s\.disk\.length\(\),/      n <= s.commit,/"
    "a crash forgets the vote|s/    log: s\.disk,\n    role: Follower,/    log: s.disk,\n    voted: Nobody,\n    role: Follower,/"
  )
  check_mutants "$spec" n3 m4
fi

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
  # A later term takes a pre-vote and an election, and a follower that
  # takes the leader's snapshot a leader that compacted while it lagged:
  # twice the steps.
  n3long=(--main n3 --max-steps "$((steps * 2))")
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
  # Each instance's runs for `safety` in a share per core, side by side
  # with the witnesses, the longest first: one simulation of m4 alone took
  # longer than CI waits for the whole job.
  cores="$(getconf _NPROCESSORS_ONLN 2> /dev/null || echo 2)"
  share="$(((samples + cores - 1) / cores))"
  simulations=()
  for instance in n3 m4 left; do
    for ((index = 0; index < cores; index++)); do
      simulations+=("safety $instance")
    done
  done
  side_by_side simulation "${simulations[@]}" \
    "witness installedSnapshot n3long 0x15" \
    "witness committedInALaterTerm n3long 0x1f91c0ff6b421d" \
    "witness heldLease n3long 0xcac1e9dea8de" \
    "witness committedSomething n3 0x987" \
    "witness changedVoters m4 0x9adbdaf31fcec" \
    "witness ledByHandover m4 0x1ef0750d1c978b" \
    "witness tookBackAVoter m4 0xe8feec9abe0bb" \
    "witness droppedAndCameBack left 0x14a499da7e5cc9" \
    "witness cameBackUntold left 0x127f1109b3a808"
fi

if runs replay; then
  # Trace validation: runs of the model, replayed step by step against the
  # code (crates/replication/cft/src/core/trace.rs), which must do what the model did.
  # The fixed runs in traces/ break a witness: in n3-later-term.itf.json
  # (`committedInALaterTerm`) a leader commits an earlier term's entry
  # with one of its own, in m4-changed-voters.itf.json (`changedVoters`)
  # a change of voters commits, in n3-installed-snapshot.itf.json
  # (`installedSnapshot`) a follower takes the leader's snapshot in place
  # of its log, in m4-handed.itf.json (`ledByHandover`) a leader hands its
  # lead to a voter, which the others elect, in m4-took-back.itf.json
  # (`tookBackAVoter`) a leader takes back a voter it left out, in
  # m4-dropped.itf.json (`droppedAndCameBack`) a replica left out drops
  # its log and takes part again, in m4-untold.itf.json (`cameBackUntold`)
  # one does so that nobody told it was left out. A change to the model
  # that they no longer follow needs new ones, made the same way: `quint run --mbt --out-itf`
  # with the witness as the invariant, and the options above.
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
