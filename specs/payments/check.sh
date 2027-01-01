#!/usr/bin/env bash
# The checks of payments.qnt, the keys held for a call that awaits the answer to a payment.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=payments.qnt

if runs mutants; then
  # The scenarios leave next to nothing to chance.
  scenario_samples=20
  step "typecheck"
  quint typecheck "$spec"

  for main in claims crossed troubled unclaimed; do
    step "scenarios of $main"
    quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$main" "$spec"
  done

  mutants=(
    "nobody waits|s/val inTheWay = before\(call\).filter\(other => not\(passes\(call, other\)\)\)/val inTheWay: Set[str] = Set()/"
    "one that reads alone waits|s/holds\(call\) or wants.writes == Set\(\)/holds(call)/"
    "a write of what was read does not wait|s/has.reads.union\(has.writes\)/has.writes/"
    "the payment goes before what is on its way|s/others.intersect\(flying\) == Set\(\)/true/"
    "one that holds waits for one that waits|s/def passes\(call: str, other: str\): bool = .*/def passes(call: str, other: str): bool = false/"
    "one that holds waits to write|s/val atLast = .*/val atLast = not(pays(call)) and wants.writes == Set()/"
  )
  check_mutants "$spec" claims crossed troubled unclaimed
fi

if runs simulate; then
  simulate "$spec" claims crossed troubled unclaimed

  # Witnesses: each state worth checking is reached at random.
  for witnessed in "claims allDone" "crossed oneGoesOn" "troubled onePaysForNothing" \
    "unclaimed onePaysForNothing"; do
    read -r main witness <<< "$witnessed"
    step "simulation of $main reaches: not $witness"
    if quint run "${backend[@]}" --main "$main" --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of claims: safety in every run of $depth steps"
  quint verify --main claims --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
