#!/usr/bin/env bash
# The checks of locks.qnt, the locks that applications agree on. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=locks.qnt
# The scenarios leave nothing to choose.
scenario_samples=1

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of four"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main four "$spec"

  mutants=(
    "taken though somebody else changed who has it|s/val isSame = sure.change == change/val isSame = true/"
    "committed without the lock|s/val holds = me\(who\).in\(held\)/val holds = true/"
    "those who are gone keep their keys|s/held.exclude\(sure.gone\).union/held.union/"
    "a term that begins as one learns of it|s/until: old.said \+ Term/until: now + Term/"
    "a holder that comes back|s/val isStill = isFirst or isThere\(me\(who\)\)/val isStill = true/"
    "one who shares it lets in who does not|s/not\(one.who.in\(Sharing\) and other/not(one.who.in(Sharing) or other/"
  )
  check_mutants "$spec" four
fi

if runs simulate; then
  simulate "$spec" four

  # Witnesses: each state worth checking is reached at random.
  for witness in nobodyHadIt nobodyWasPutAside nobodyShared; do
    step "simulation of four reaches: not $witness"
    if quint run "${backend[@]}" --main four --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of four: safety in every run of $depth steps"
  quint verify --main four --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
