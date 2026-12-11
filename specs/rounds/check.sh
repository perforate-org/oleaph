#!/usr/bin/env bash
# The checks of rounds.qnt, the BFT consensus in rounds of ranked
# proposers that replaces bft.qnt's. Run through specs/check.sh, which runs
# every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=rounds.qnt
# A round takes some ten steps of the correct replicas, between the faulty
# ones' and the crashes: forty steps seldom finalize past the first.
steps="${QUINT_STEPS:-100}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a block finalized past a silent top rank, a
  # round that notarizes two blocks and a later one that finalizes one of
  # them, a disqualified rank, and in n4f2, with more faults than
  # tolerated, a round that finalizes one block and notarizes another.
  for main in n4f1 n4f2; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "quorum of 2f|s/Quorum: int = Replicas\.size\(\) - F/Quorum: int = Replicas.size() - F - 1/"
    "two shares for a rank|s/      s\.noted\.forall\(c => not\(blocks\.get\(c\)\.round == block\.round and blocks\.get\(c\)\.rank == block\.rank\)\),\n//"
    "no disqualification|s/      not\(disqualified\(s, block\.round, block\.rank\)\),\n//"
    "shares above a lower rank|s/\(lower\.round == block\.round and lower\.rank < block\.rank\) implies/false implies/"
    "finalizes after two shares|s/notedIn\(s, s\.round\)\.subseteq\(Set\(b\)\)/notedIn(s, s.round).contains(b)/"
    "crash forgets the shares|s/\{ \.\.\.replicas\.get\(r\), seen: Set\(\) \}/{ ...replicas.get(r), seen: Set(), noted: Set() }/"
    "crash forgets the proposal|s/\{ \.\.\.replicas\.get\(r\), seen: Set\(\) \}/{ ...replicas.get(r), seen: Set(), proposed: Set() }/"
    "shares in a round it left|s/      block\.round == s\.round,\n      s\.seen\.contains\(b\)/      block.round <= s.round,\n      s.seen.contains(b)/"
    "extends an unnotarized block|s/      notarized\(block\.parent\),\n//"
    "extends an older round|s/      parent\.round \+ 1 == block\.round,/      parent.round < block.round,/"
  )
  check_mutants "$spec" n4f1
fi

if runs simulate; then
  simulate "$spec" n4f0 n4f1
fi

if runs verify; then
  step "model checking of n4f1: safety in every run of $depth steps"
  quint verify --main n4f1 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
