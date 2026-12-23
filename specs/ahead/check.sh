#!/usr/bin/env bash
# The checks of ahead.qnt, calls of apps across shards that trust no
# coordinator. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=ahead.qnt
# Each call is prepared and decided once on each shard, so a long run shows
# no more than a short one, and the evaluator takes far longer over it.
steps=$((steps < 12 ? steps : 12))
samples=$((samples / 10))

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of c2"
  quint test "${backend[@]}" --main c2 "$spec"

  mutants=(
    "a shard that takes the claim's word for its own count|s/val bears = claimed\(claim, s\) == counts.get\(s\)/val bears = true/"
    "a claim that leaves out a shard|s/val whole = claim.both/val whole = true/"
    "a proof of a part prepared for another claim|s/ and h.standing.claim == claim\)/)/"
    "a primary that speaks for a part of any claim|s/val alike = h.claim == claim/val alike = true/"
    "a write to a count a call holds|s/not\(isLocked\(s\)\),\n    counts.get\(s\) < Most/counts.get(s) < Most/"
    "a call on a count another holds|s/      not\(isLocked\(s\)\),\n      stands/      stands/"
  )
  check_mutants "$spec" c2
fi

if runs simulate; then
  simulate "$spec" c2

  # Witnesses: each state worth checking is reached at random.
  for witness in noneCommitted noneSplit; do
    step "simulation of c2 reaches: not $witness"
    if quint run "${backend[@]}" --main c2 --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of c2: safety in every run of $depth steps"
  quint verify --main c2 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
