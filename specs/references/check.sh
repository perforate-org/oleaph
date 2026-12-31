#!/usr/bin/env bash
# The checks of references.qnt, how the rows of one table come to name only rows
# of another that are there. Run through specs/check.sh, which runs every spec's
# checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=references.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --main many "$spec"

  mutants=(
    "a writer that does not look at the mark|s/      marks.get\(p\) <= by,\n//"
    "one who takes away and does not look at the mark|s/      written.forall\(p => marks.get\(p\) <= by\),\n//"
    "a first writer that knows an old catalog|s/      open.contains\(p\) or by == catalog,\n//"
    "a partition that is changed and not found|s/      open' = open.union\(Set\(p\)\),/      open' = open,/g"
    "a look before it is known what is to be marked|s/    \| Unsought => false/    | Unsought => true/"
    "a name of what is not there|s/ or there.contains\(parent\),/ or true,/"
    "a row taken away that others name|s/      what == LetGo or who == Set\(\),\n//"
    "rows that keep the name of what goes|s/if \(who.contains\(v\)\) Nothing else names.get\(v\)/names.get(v)/"
    "a look before all partitions are marked|s/isAll\(task.found, Partitions.filter\(q => marks.get\(q\) >= task.begun\)\)/marks.get(p) >= task.begun/"
    "a row left not found|s/      here.forall\(v => there.contains\(names.get\(v\)\)\),\n//"
    "a reference settled before all was looked at|s/        isAt\(c\),\n        isAll\(tasks.get\(c\).found, tasks.get\(c\).seen\),/        isAt(c),/"
    "a reference that comes to bind all rows without a look|s/      phase == Unproven and said == Declared,/      phase == Unproven and Set(Declared, Settled).contains(said),/"
    "what was seen of an earlier one counted|s/begun > 0 and catalogs.indices\(\).forall\(n => n >= begun implies catalogs\[n\] == phase\)/begun > 0/"
  )
  check_mutants "$spec" many
fi

if runs simulate; then
  simulate "$spec" many
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main many --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
