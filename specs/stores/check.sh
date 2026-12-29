#!/usr/bin/env bash
# The checks of stores.qnt, the checkpoints of a shard's stores as one. Run
# through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=stores.qnt
# A scenario leaves nothing to chance, so each run of one is the same.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main two "$spec"

  mutants=(
    "the checkpoint before not kept|s/        prior: Set\(newest\),/        prior: Set(),/;s/            prior: Set\(newest\),/            prior: Set(),/"
    "the keys named before every store listed|s/          so._2 == Beside,\n//"
    "the newest checkpoint opened, whatever the keys name|s/\.filter\(c => c.number == root.names.get\(store\)\)/.filter(c => c.number == mine.newest.number)/"
    "what changed since set aside with the rest|s/holds: so._1.holds.get\(store\)/holds: held.get(store)/"
    "a merge that lists nothing kept|s/\.\.\.was, prior: was.prior/...was, prior: Set()/"
    "the log cut up to what is applied|s/    cut < root.upTo,\n    cut' = root.upTo,/    cut < applied,\n    cut' = applied,/"
    "a checkpoint let go of before the keys name the next|s/(left.exclude\(Set\(store\)\)\),\n        \}\n      \| _ => )all \{ false, stage' = stage \}/\1stage' = stage/"
  )
  check_mutants "$spec" two
fi

if runs simulate; then
  simulate "$spec" two

  # Witnesses: each state worth checking is reached at random.
  for witness in neverTookBack neverForward neverMergedKept; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main two --invariant "$witness" \
      --max-samples 20000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main two --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
