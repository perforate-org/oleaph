#!/usr/bin/env bash
# The checks of seeds.qnt, a new shard that answers before its seed is there.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=seeds.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --main small "$spec"

  mutants=(
    "a replica that opens on a split its disk may lose|s/n.replica != Runs,\n      n.disk >= Split,/n.replica != Runs,/"
    "a split that is not applied again as the node starts|s/if \(n.replica == Closed.*\) Split\n    else n.base/n.base/"
    "an image that takes the place of a split without its seed|s/n.applied < Split or seeded\(n\),/true,/"
    "a leader's image that does|s/n.log < at,\n      seeded\(n\),/n.log < at,/"
  )
  check_mutants "$spec" small
fi

if runs simulate; then
  simulate "$spec" small

  # Witnesses: each state worth checking is reached at random.
  for witness in early behind; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main small --invariant "$witness" \
      --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  # TLC looks at each state there is, and so at runs of any length.
  step "model checking: safety in every run"
  quint verify --backend tlc --main small --invariant safety --verbosity 1 "$spec"
fi
