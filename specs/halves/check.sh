#!/usr/bin/env bash
# The checks of halves.qnt, the split of a graph, written afresh.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=halves.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --main small "$spec"

  mutants=(
    "a partition's count that starts again|s/seated\(g, Here\(v\), at\), v.part, v.count \+ 1/seated(g, Here(v), at), v.part, 1/"
    "a marker that is not copied where its vertices are gone|s/\| Marker\(part\) => marked\(fresh, part, old.counts.get\(part\)\)/| Marker(part) => fresh/"
    "a vertex copied without its partition's marker|s/\| Here\(v\) => marked\((seated\(fresh, node, lowest\(fresh\)\)), v.part, old.counts.get\(v.part\)\)/| Here(v) => \1/"
    "a half with the other's partitions|s/part => part >= at/part => part >= 1/"
    "a half without the ghosts of the other|s/if \(needed\(n\)\) Ghost/if (not(needed(n))) Ghost/"
    "the other half's numbers given|s/else Others\),/else Free),/"
    "a vertex added to the old graph alone|s/fresh: joining\(c.fresh, lowest\(c.fresh\)\)/fresh: c.fresh/"
    "a vertex added that is to be copied still|s/reached: c.reached.union\(Numbers.filter\(.*\)\),/reached: c.reached,/"
    "an edge added to the old graph alone|s/linked\(knowing\(knowing\(c.fresh, a\), b\), a, b, more\)/c.fresh/"
    "an edge added with one end copied|s/Set\(a, b\).forall\(v => c.reached/Set(a).forall(v => c.reached/"
    "a node removed from the old graph alone|s/if \(standing\(c.fresh, v\)\) left\(c.fresh, numberOf\(c.fresh, v\)\) else c.fresh/c.fresh/"
    "edges copied by their first end alone|s/ or \(e._2 == n and got.contains\(e._1\)\)//"
    "properties left under a number given up|s/beside: g.beside.keys\(\).exclude\(Set\(n\)\).mapBy\(m => g.beside.get\(m\)\)/beside: g.beside/"
  )
  check_mutants "$spec" small
fi

if runs simulate; then
  simulate "$spec" small

  # Witnesses: each state worth checking is reached at random.
  for witness in inner between; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main small --invariant "$witness" \
      --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  # Which vertices and edges are there is any set of them, which Apalache
  # takes more memory for than a machine has. TLC looks at each state there
  # is, a few hundred thousand, and so at runs of any length.
  step "model checking: safety in every run"
  quint verify --backend tlc --main tiny --invariant safety --verbosity 1 "$spec"
fi
