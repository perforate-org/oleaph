#!/usr/bin/env bash
# The checks of indexes.qnt, how an index of a graph comes to be, is kept
# and goes. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=indexes.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  for main in many one; do
    step "scenarios: $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "a writer that does not look at the mark|s/      marks.get\(p\) <= by,\n//"
    "a writer that raises no mark|s/marks' = marks.set\(p, by\)/marks' = marks/"
    "a partition listed before it is marked|s/    marks.get\(p\) >= since\(catalog\),\n//"
    "an index ready before all are added|s/        ahead == Set\(\),\n//"
    "an index ready before all are listed|s/        listed == Partitions,\n//"
    "an index not kept while it is read|s/        areMarked,\n//"
    "entries cleared while some are added|s/    phase == Gone,\n    areMarked,/    phase == Gone,/"
    "a reader that trusts an old mark|s/    since\(known.get\(c\)\) <= marks.get\(p\),\n//"
    "a reader that does not mind a new mark|s/    marks.get\(p\) <= known.get\(c\),\n  \}\n\n  \/\/\/ What a query/  }\n\n  \/\/\/ What a query/"
    "an index made at once that marks one partition|s/if \(phase == Nameless\) marks.set\(p, coming\) else Partitions.mapBy\(_ => coming\)/marks.set(p, coming)/"
    "a value given that has no name|s/      catalogs\[by\] == Nameless implies x == 0,\n//"
    "two alike not found at once|s/      Unique implies Vertices.forall\(v => Vertices.forall\(w =>\n        \(v != w and has.get\(v\) != 0\) implies has.get\(v\) != has.get\(w\)\)\),\n//"
    "a value given twice|s/      isKept\(catalogs\[by\]\) implies not\(isTaken\(v, x\)\),\n//"
    "two alike not found|s/    not\(isTaken\(v, has.get\(v\)\)\),\n//"
  )
  check_mutants "$spec" many one
fi

if runs simulate; then
  simulate "$spec" many one

  # A state worth checking is reached at random. A scenario reaches the
  # other, which one run in some ten thousand comes to.
  step "simulation reaches: not isRead"
  if quint run "${backend[@]}" --main few --invariant isRead \
    --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
    echo "no run reached it"
    exit 1
  fi
fi

if runs verify; then
  for main in many one; do
    step "model checking $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
