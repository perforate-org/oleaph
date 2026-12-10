#!/usr/bin/env bash
# The checks of early.qnt, the answers a CFT shard's leader gives a write
# as soon as its own log holds it. Run through specs/check.sh, which runs
# every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=early.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a write answered early, one that waits for
  # the leader's term to begin, for a lock or for a split, one an unlock
  # does not hold up, and one the next leader lost.
  step "scenarios of w2k1"
  quint test "${backend[@]}" --main w2k1 "$spec"

  mutants=(
    "an early answer before the leader's term began|s/    ledFrom <= checked,\n/    true,\n/"
    "an early answer past a fence|s/    not\(fence._1 == term and fence._2 > checked\),\n/    true,\n/"
    "a lock that is no fence|s/\| Lock\(_\) => true/| Lock(_) => false/"
    "a split that is no fence|s/\| Shrink\(_\) => true/| Shrink(_) => false/"
    "a read that does not wait for the writes answered early|s/    commit >= floor,\n/    true,\n/"
  )
  check_mutants "$spec" w2k1
fi

if runs simulate; then
  simulate "$spec" w2k1

  # Witnesses: each state worth checking is reached at random.
  for witness in answeredEarly readAfterEarly; do
    step "simulation of w2k1 reaches: not $witness"
    if quint run "${backend[@]}" --main w2k1 --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of w2k1: safety in every run of $depth steps"
  quint verify --main w2k1 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
