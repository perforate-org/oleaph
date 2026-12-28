#!/usr/bin/env bash
# The checks of consent.qnt, that a change of a BFT shard's committee
# completes. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=consent.qnt
instances=(n4f1 seldom n7f2)
# As many rounds as a change may take, and some: `soon` says nothing before.
steps="${QUINT_STEPS:-120}"
# The scenarios leave nothing to chance.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  for main in n4f1 seldom; do
    quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$main" "$spec"
  done

  mutants=(
    "a member offers its own orders alone|s/p\.by == m or p\.since \+ Hand <= round/p.by == m/"
    "only the last change a member endorsed is on record|s/Kept = 2/Kept = 1/g"
    "offers again only once the last sank|s/round >= own\.offered \+ Every/round >= own.offered + Depth/"
    "other commands leave no room for the offers|s/Window - Reserve else Window/Window else Window/"
  )
  check_mutants "$spec" n4f1 seldom
fi

# Nothing for the model checker: `safety` says something only after some
# hundred steps, and it cannot follow this model for three.
if runs simulate; then
  simulate "$spec" "${instances[@]}"
fi
