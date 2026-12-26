#!/usr/bin/env bash
# The checks of audit.qnt, how a node finds out whether another keeps its
# part of a chunk. Run through specs/check.sh, which runs every spec's
# checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=audit.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that a node that does not mend its part fails,
  # and that the states which make `safety` worth checking are reachable: a
  # part mended as late as it may be, and one released between the catalog
  # and the question.
  for main in honest lax; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "a node fails the first time|s/Clear => Since\(at\)/Clear => Sure/"
    "a node fails however soon it is asked again|s/at - first >= Patience/true/"
    "a node has just as long as it may take|s/Patience = 4/Patience = 3/"
    "a part shown stays in doubt|s/if \(has\) Clear else round/if (false) Clear else round/"
    "a part that is not the node's stays in doubt|s/if \(charged\) doubt else Clear/doubt/"
    "a node never fails|s/>= Patience\) Sure/>= Patience) Since(first)/"
  )
  check_mutants "$spec" honest lax
fi

if runs simulate; then
  simulate "$spec" honest lax
fi

if runs verify; then
  for main in honest lax; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
