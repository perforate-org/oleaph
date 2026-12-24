#!/usr/bin/env bash
# The checks of tables.qnt, how a label of a graph comes to be a table, holds
# and goes. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=tables.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --main many "$spec"

  mutants=(
    "a writer that does not look at the mark|s/      marks.get\(p\) <= by,\n//"
    "a writer that raises no mark|s/marks' = marks.set\(p, by\)/marks' = marks/"
    "a writer that keeps to no table|s/      allows\(catalogs\[by\], is.get\(v\), turned\),\n//"
    "a label given while its table goes|s/ and \(phase != Leaving or was != Other\)//"
    "a partition looked at before it is marked|s/      marks.get\(p\) >= task.begun,\n//"
    "a broken row not found|s/        else here.forall\(v => is.get\(v\) != Broken\)/        else true/"
    "a row left not found|s/here.forall\(v => is.get\(v\) == Other\)\n/true\n/"
    "a table settled before each row keeps to it|s/        tasks.get\(c\).made == Vertices,\n//"
    "a table gone before all was looked at|s/        said == Absent,\n        isAt\(c\),\n        tasks.get\(c\).seen == Partitions,/        said == Absent,\n        isAt\(c\),/"
    "what was seen of an earlier table counted|s/begun > 0 and isSince\(begun\)/begun > 0/"
  )
  check_mutants "$spec" many
fi

if runs simulate; then
  simulate "$spec" many

  # Witnesses: each state worth checking is reached at random.
  for witness in isSettled isGone; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main few --invariant "$witness" \
      --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main many --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
