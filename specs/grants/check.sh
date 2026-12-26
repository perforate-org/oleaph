#!/usr/bin/env bash
# The checks of grants.qnt, who is told what as who may see it changes. Run
# through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=grants.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of two"
  quint test "${backend[@]}" --main two "$spec"

  mutants=(
    "an answer by the grants that were known|s/if \(held == a.by\)/if (held == a.by or a.by != Set())/"
    "the grants as they are, not as of the moment|s/allowed.get\(a.moment\)/allowed.get(now)/"
    "the graph as it is, not as of the moment|s/found: written.get\(at\)/found: written.get(now)/"
    "a moment that is told by the grants of then|s/if \(held != current\)/if (false)/"
    "a moment that is told by the grants of now|s/val held = allowed.get\(a.moment\)/val held = if (isGiven) allowed.get(a.since) else allowed.get(a.moment)/"
    "a query asked again that keeps what it found|s/by: held, found: Never/by: held/"
  )
  check_mutants "$spec" two
fi

if runs simulate; then
  simulate "$spec" two

  # Witnesses: each state worth checking is reached at random.
  for witness in toldNothing askedOnce toldTheNewest toldThePast; do
    step "simulation of two reaches: not $witness"
    if quint run "${backend[@]}" --main two --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of two: safety in every run of $depth steps"
  quint verify --main two --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
