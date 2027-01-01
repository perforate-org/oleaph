#!/usr/bin/env bash
# The checks of notices.qnt, what the transactions on a BFT space tell those who
# listen. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=notices.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of two"
  quint test "${backend[@]}" --main two "$spec"

  mutants=(
    "decided where the data is|s/primary\(t: str\): str = Home/primary(t: str): str = if (Changes.get(t).contains(Home)) Home else Shards.exclude(Set(Home)).fold(Home, (_, s) => s)/"
    "told as it is prepared|s/(phase' = phase.set\(t, Prepared\),\n    )quiet/\$1told' = told.setBy(primary(t), those => those.append(t)), commits' = commits/"
    "believing one member|s/alike.size\(\) > Faults/alike.size() > 0/"
    "handing out again|s/copy.place > known.handed and //"
    "believing one that tells twice|s/known.waiting.union\(Set\(\(member, copy\)\)\)/known.waiting.union(Set((member + known.last.get(member) * 10, copy)))/; s/ and copy.place > known.last.get\(member\)//"
  )
  check_mutants "$spec" two
fi

if runs simulate; then
  simulate "$spec" two

  # Witnesses: each state worth checking is reached at random.
  for witness in nobodyHearsTwo nobodyMisses; do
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
