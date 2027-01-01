#!/usr/bin/env bash
# The checks of beacon.qnt, the random values of a `bft` shard. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=beacon.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of n4f1"
  quint test "${backend[@]}" --main n4f1 --max-samples 500 "$spec"

  mutants=(
    "a dealing that too few hold|s/size\(\) >= 2 \* F \+ 1/size() >= F + 1/"
    "a batch of one dealing less|s/if \(coming.size\(\) >= F \+ 1\)/if (coming.size() >= F)/"
    "a place that two blocks take|s/if \(takes\) reading.taken \+ 1/if (false) reading.taken + 1/"
    "a share shown before its block has its place|s/view\(member, ledger\).values.indices\(\).exists\(.*\),/true,/"
    "a share that is not checked against the root|s/.filter\(s => not\(s.forged\)\)//"
    "a secret that is not dealt again to check it|s/if \(isCrooked\(dealing\)\) Nothing/if (isCrooked(dealing)) Made(some)/"
    "a ledger that goes on with another's dealings|s/slice\(0, count\).append\(Cut\)/slice(0, count)/"
  )
  scenario_samples=100
  check_mutants "$spec" n4f1
fi

if runs simulate; then
  # A run reads its ledgers again at every step: a few hundred take a minute.
  samples=$((samples / 5))
  simulate "$spec" n4f1
  # And from where a batch is ready, which random runs seldom come to.
  step "simulation of n4f1 from a batch: safety"
  quint run "${backend[@]}" --main n4f1 --init dealt --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$spec"

  step "simulation reaches: a value is opened"
  reaches opened 0x25178c1be26a3 2000 --main n4f1 --init dealt --max-steps 40 "$spec"
  step "simulation reaches: one that a liar's crooked dealing is part of"
  reaches lied 0x17ebf66be82749 2000 --main n4f1 --init dealt --max-steps 40 "$spec"
fi
