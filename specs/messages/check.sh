#!/usr/bin/env bash
# The checks of messages.qnt, the messages one app sends another through
# its shard's outbox, delivered exactly once. Run through specs/check.sh,
# which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=messages.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a message delivered twice, one delivered
  # late, one that ran delivered again after its moment, one forgotten,
  # and one stamped by a sending shard whose clock is ahead.
  step "scenarios of m2"
  quint test "${backend[@]}" --main m2 "$spec"

  mutants=(
    "forgetting a message at its moment|s/not\(receiving > taken.get\(id\) \+ Memory\)/not(receiving > taken.get(id))/"
    "no record of the messages taken|s/if \(remembered.keys\(\).contains\(delivery.id\)\) all/if (false) all/"
    "taking a message after its moment|s/\} else if \(receiving > delivery.until\) all/} else if (false) all/"
    "telling a forgotten message late|s/\| Forgotten => Unknown/| Forgotten => Late/"
  )
  check_mutants "$spec" m2
fi

if runs simulate; then
  simulate "$spec" m2

  # Witnesses: each state worth checking is reached at random.
  for witness in repliedOnce toldLate answeredAgain; do
    step "simulation of m2 reaches: not $witness"
    if quint run "${backend[@]}" --main m2 --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of m2: safety in every run of $depth steps"
  quint verify --main m2 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
