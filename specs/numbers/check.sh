#!/usr/bin/env bash
# The checks of numbers.qnt, the numbers of vertices added across shards.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=numbers.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --main three "$spec"

  mutants=(
    "a number not looked at again|s/    told.get\(t\) == upcoming,\n//"
    "a number not kept from ghosts|s/(nodes.put\(upcoming, Kept\(t\)\),\n    upcoming' = upcoming) \+ 1/\$1/"
    "a number given again|s/(else Gone\),\n    upcoming' = )upcoming/\$1if (fate.get(t) == \"aborted\") taken.get(t) else upcoming/"
    "an aborted vertex added|s/if \(fate.get\(t\) == .committed.\) Vertex/if (fate.get(t) != \"open\") Vertex/"
  )
  check_mutants "$spec" three
fi

if runs simulate; then
  simulate "$spec" three

  # Witnesses: each state worth checking is reached at random.
  for witness in bothAdded addedPastOneGone; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main three --invariant "$witness" \
      --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main three --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
