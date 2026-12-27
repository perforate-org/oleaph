#!/usr/bin/env bash
# The checks of glance.qnt, plain reads beside transactions across shards
# whose clients are answered before every shard is told. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=glance.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a reader that meets a part of a transaction
  # that committed, of one still open, and of one forgotten.
  step "scenarios of g2"
  quint test "${backend[@]}" --main g2 "$spec"

  mutants=(
    "a leader keeps what is prepared to itself|s/beside: beside, left: beside/beside: Set(), left: Set()/"
    "a reader returns before it asked|s/Asking.contains\(r\) implies reader.left == Set\(\)/true/"
    "a reader takes the old value though it committed|s/val again = forgotten.contains\(t\) or committed\(t\)/val again = forgotten.contains(t)/"
    "a reader takes a forgotten one for open|s/val again = forgotten.contains\(t\) or committed\(t\)/val again = committed(t) and not(forgotten.contains(t))/"
    "a client looks before it told the shard|s/Waiting.contains\(r\) implies Own/true or Own/"
  )
  check_mutants "$spec" g2
fi

if runs simulate; then
  simulate "$spec" g2

  # Witnesses: each state worth checking is reached at random.
  for witness in neverMetCommitted neverMetOpen neverEarly; do
    step "simulation of g2 reaches: not $witness"
    if quint run "${backend[@]}" --main g2 --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of g2: safety in every run of $depth steps"
  quint verify --main g2 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
