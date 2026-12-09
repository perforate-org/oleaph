#!/usr/bin/env bash
# The checks of raft.qnt, the CFT consensus that replaces openraft in
# crates/replication/raft. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=raft.qnt

if runs run; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a commit, a commit before the leader's own
  # sync, a crash that loses what it had not synced, and a leader of a
  # later term that holds an earlier term's entry.
  step "scenarios of n3"
  quint test "${backend[@]}" --main n3 "$spec"

  mutants=(
    "the leader counts its log in memory|s/if \(p == r\) durable\(s\) >= n/if (p == r) s.log.length() >= n/"
    "a follower acknowledges what its disk lacks|s/pure def acknowledged\(s: Replica\): int = min\(s\.verified, durable\(s\)\)/pure def acknowledged(s: Replica): int = s.verified/"
    "commits an earlier term's entry by counting|s/      s\.log\[n - 1\]\.term == s\.term,\n//"
    "votes for an out-of-date log|s/      upToDate,\n    \}/      true,\n    }/"
    "votes twice in a term|s/      s\.voted == Nobody or s\.voted == m\.from,/      true,/"
    "a stale message cuts the log|s/    else if \(prev \+ n <= log\.length\(\)\)\n      log\n    else\n/    else\n/"
    "a quorum of half|s/Replicas\.size\(\) \/ 2 \+ 1/Replicas.size() \/ 2/"
    "a crash forgets the vote|s/    log: s\.disk,\n    role: Follower,/    log: s.disk,\n    voted: Nobody,\n    role: Follower,/"
  )
  check_mutants "$spec" n3

  # Random runs of `step` seldom commit anything (see `progress`), so the
  # simulations take `progress`, whose runs are runs of `step`.
  step "simulation of n3: safety"
  quint run "${backend[@]}" --main n3 --step progress --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$spec"
  # The witnesses: a simulation that never breaks them never reached the
  # states they name.
  for witness in committedSomething committedInALaterTerm; do
    step "simulation of n3 reaches the states $witness rules out"
    if quint run "${backend[@]}" --main n3 --step progress --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run broke $witness"
      exit 1
    fi
  done
fi

if runs replay; then
  # Trace validation: runs of the model, replayed step by step against the
  # code (crates/replication/cft/src/core/trace.rs), which must do what the model did.
  # The fixed run in traces/ breaks `committedInALaterTerm`: a leader
  # commits an earlier term's entry with one of its own. A change to the
  # model that it no longer follows needs a new one, made the same way.
  record_step=progress record_traces "$spec" n3
  cp traces/n3-later-term.itf.json "$replayed/"
  step "trace validation: $traces runs of $trace_steps steps of n3, and the fixed one, replayed against crates/replication/cft"
  OLEAPH_CFT_TRACES="$replayed" cargo test --locked -q -p oleaph-cft --lib core::trace
fi

if runs verify; then
  step "model checking of n3: safety in every run of $depth steps"
  quint verify --main n3 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
