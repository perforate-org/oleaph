#!/usr/bin/env bash
# The checks of tables.qnt, how a label of a graph comes to be a table, holds
# and goes. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=tables.qnt
# Each takes minutes: CI gives it a job of its own (specs/parts.sh).
own_jobs="mutants"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --main many "$spec"

  mutants=(
    "a writer that does not look at the mark|s/      marks.get\(p\) <= by,\n//"
    "a first writer that knows an old catalog|s/      open.contains\(p\) or by == catalog,\n//"
    "a partition that is changed and not found|s/      open' = open.union\(Set\(p\)\),/      open' = open,/"
    "a writer that raises no mark|s/marks' = marks.set\(p, by\)/marks' = marks/"
    "a writer that keeps to no table|s/      allows\(catalogs\[by\], seenBy\(by, v\), turned\),\n//"
    "a label given while its table goes|s/ and \(phase != Leaving or was != Other\)//"
    "a partition looked at before it is marked|s/      marks.get\(p\) >= task.begun,\n//"
    "a broken row not found|s/      catalogs\[task.begun\] == Leaving or here.forall\(v => is.get\(v\) != Broken\),\n//"
    "a number clear with rows left|s/    Vertices.forall\(v => not\(rests.get\(v\).contains\(gone\)\)\),\n//"
    "rows of a table that went, seen|s/if \(isGoing\) Vertices.mapBy\(_ => Other\) else is,/is,/"
    "the number of a table that there is clear|s/    gone < number\(catalog\),\n//"
    "a table settled before each row keeps to it|s/          Vertices.filter\(v => tasks.get\(c\).seen.contains\(PartitionOf.get\(v\)\)\)\n            .subseteq\(tasks.get\(c\).made\),\n//"
    "a table settled before what was changed was looked for|s/    \| Unsought => false/    | Unsought => true/"
    "a table gone before all was looked at|s/          said == Absent,\n          isAt\(c\),\n          isAll\(tasks.get\(c\).found, tasks.get\(c\).seen\),/          said == Absent,\n          isAt\(c\),/"
    "a table made at once that marks nothing|s/if \(phase == Nameless\) marks\n.*/marks,/"
    "a table made at once of what is broken|s/          Vertices.forall\(v => is.get\(v\) != Broken\),\n//"
    "a table gone at once and its rows left|s/if \(said == Absent\) Other\n        else if/if/"
    "a table emptied that marks nothing|s/      marks' = Partitions.mapBy\(p => if \(open.contains\(p\)\) coming else marks.get\(p\)\),/      marks' = marks,/"
    "a table emptied and its rows left|s/      is' = Vertices.mapBy\(_ => Other\),/      is' = is,/"
    "a label given that has no name|s/    phase == Nameless implies turned == Other,\n    or \{\n      phase == Absent,/    or {\n      Set(Absent, Nameless).contains(phase),/"
    "what was seen of an earlier table counted|s/begun > 0 and isSince\(begun\)/begun > 0/"
    "a column that goes with its table|s/n <= version\n      and Set\(Declared/n == version\n      and Set(Declared/"
    "a value left where it was|s/if \(hasColumn\(version\)\) Set\(Column\)/if (hasColumn(version)) places.union(Set(Column))/"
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
