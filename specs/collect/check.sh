#!/usr/bin/env bash
# The checks of collect.qnt, forgetting the decisions on transactions
# across shards. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=collect.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of three"
  quint test "${backend[@]}" --main three "$spec"

  mutants=(
    "a fenced primary that does not answer|s/not\(held.forgot\)/not(held.fenced)/"
    "a primary that answers once it forgot|s/ or not\(held.forgot\)/ or true/"
    "a part prepared behind the fence|s/    not\(shards.get\(s\).fenced\),\n//"
    "a fence past a part prepared|s/    not\(shards.get\(s\).prepared\),\n//"
    "forgetting before every shard is fenced|s/    Shards.forall\(other => shards.get\(other\).fenced\),\n//"
    "a part prepared that a power loss takes|s/bind\((s, \{ [^}]*prepared: true)/loosen(\$1/"
    "a decision of the primary that a power loss takes|s/s != Primary and told/told/"
    "a fence that a power loss takes|s/bind\((s, \{ [^}]*fenced: true)/loosen(\$1/"
  )
  check_mutants "$spec" three
fi

if runs simulate; then
  simulate "$spec" three

  # Witnesses: each state worth checking is reached at random.
  for witness in heldPastTheFence heldAgain forgottenCommit; do
    step "simulation of three reaches: not $witness"
    if quint run "${backend[@]}" --main three --invariant "$witness" \
      --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of three: safety in every run of $depth steps"
  quint verify --main three --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
