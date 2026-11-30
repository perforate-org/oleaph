#!/usr/bin/env bash
# The checks of bft.qnt, the consensus of crates/bft. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=bft.qnt

if runs run; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: decisions, decisions after timeouts, certified
  # forks, in n4f2, with more faults than tolerated, a decided fork, and in
  # n4f1lag, two correct leaders of a view, whose schedules differ, and in
  # n4f1first, a faulty first leader that strips a timeout certificate.
  for main in n4f0 n4f1 n4f2 n4f1lag n4f1first; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  # No mutant drops `b.justify >= tc.high.view` from `justified`: a replica
  # observes the certificate a timeout certificate carries before it votes,
  # so its lock rule refuses the same blocks, and no scenario can tell. Nor
  # does one drop `not(ended(s))` from what `observe` decides: a block after
  # the end is decided only by a certificate of its child's child, which
  # needs votes cast after the end, and within MaxView no replica still in
  # the epoch is left to cast them.
  mutants=(
    "no lock rule|s/    b\.justify >= s\.lock\.view,/    true,/"
    "votes twice in a view|s/    s\.voted < b\.view,/    true,/"
    "votes for a block from the future|s/    b\.time <= s\.clock \+ Drift,/    true,/"
    "quorum of 2f|s/Quorum: int = Replicas\.size\(\) - F/Quorum: int = Replicas.size() - F - 1/"
    "one-chain commit|s/\.union\(Set\(child\.parent\)\)/.union(Set(child.parent, q.block))/"
    "crash forgets the vote|s/      entered: NoTC,\n    \}\n    \/\/ It may/      entered: NoTC,\n      voted: 0,\n    }\n    \/\/ It may/"
    "crash forgets the proposal|s/      entered: NoTC,\n    \}\n    \/\/ It may/      entered: NoTC,\n      proposed: 0,\n    }\n    \/\/ It may/"
    "skip carries no certificate|s/leadIn\(r, observe\(replicas\.get\(r\), tc\.high\), now\)/(replicas.get(r), now)/"
    "decides past the change|s/chain\.filter\(b => Changes\.forall\(c => not\(blocks\.get\(b\)\.ancestors\.contains\(c\)\)\)\)/chain/"
    "votes after the end|s/    not\(ended\(s\)\),\n    b\.view == s\.view,/    b.view == s.view,/"
    "proposes after the end|s/    not\(ended\(s\)\),\n    LeaderOf/    LeaderOf/"
    "votes for any proposer|s/      leaderOf\(r, b\.view\) == b\.proposer,/      true,/"
    "hands on before the end|s/      ended\(theirs\),\n//"
    "justified without the timeout certificate|s/      \| NoTC => false/      | NoTC => true/"
  )
  check_mutants "$spec" n4f0 n4f1 n4f2 n4f1lag n4f1first

  for main in n4f0 n4f1 n4f1lag n4f1first; do
    step "simulation of $main: safety"
    quint run "${backend[@]}" --main "$main" --invariant safety \
      --max-samples "$samples" --max-steps "$steps" "$spec"
  done

  # Trace validation: runs of the model, replayed step by step against the
  # code (crates/bft/src/core/trace.rs), which must do what the model did.
  mkdir "$scratch/traces"
  for main in n4f0 n4f1; do
    quint run "${backend[@]}" --main "$main" --invariant safety --mbt \
      --max-samples "$traces" --n-traces "$traces" --max-steps "$steps" \
      --out-itf "$scratch/traces/$main-{seq}.itf.json" "$spec" > /dev/null
  done
  # Random runs seldom end the epoch: since replicas' clocks tick, not one
  # in some hundred thousand does, and a search for one took past CI's
  # limit. So the run that ends it is the fixed one in traces/, a run that
  # breaks `not(endedEverywhere)`: every correct replica ends the epoch,
  # some of them steps before the others. A change to the model that it no
  # longer follows needs a new one, which specs/README.md says how to make.
  cp traces/n4f1-ended.itf.json "$scratch/traces/"
  step "trace validation: $traces runs of n4f0 and of n4f1, and the fixed one that ends the epoch, replayed against crates/bft"
  OLEAPH_BFT_TRACES="$scratch/traces" cargo test --locked -q -p oleaph-bft --lib core::trace
fi

if runs verify; then
  # n4f1c0 is n4f1 without the change, which no run this short reaches.
  step "model checking of n4f1c0: safety in every run of $depth steps"
  quint verify --main n4f1c0 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
