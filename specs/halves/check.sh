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
    "a vertex sought through one split only|s/routes.keys\(\).contains\(at\)/at == name and routes.keys().contains(at)/"
    "one that moved sought where it was added|s/if \(strays.keys\(\).contains\(v\)\) strays.get\(v\) else //"
    "a count that starts again|s/counts.setBy\(name, c => c \+ 1\)/counts.set(name, 0)/"
    "a half without the ghosts of the other|s/if \(needed\(n\)\) Ghost/if (not(needed(n))) Ghost/"
    "the other half's numbers given|s/else Others\),/else Free),/"
    "a node added to the old graph alone|s/if \(n < c.upto\) seated\(c.fresh, node, lowest\(c.fresh\)\) else c.fresh/c.fresh/"
    "an edge added to the old graph alone|s/if \(reached\(c.old, c.upto, a, b\)\) linked\(c.fresh, a, b, more\) else c.fresh/c.fresh/"
    "an edge added with one end copied|s/numberOf\(old, a\) < upto and numberOf\(old, b\) < upto/numberOf(old, a) < upto/"
    "a node removed from the old graph alone|s/if \(standing\(c.fresh, v\)\) left\(c.fresh, numberOf\(c.fresh, v\)\) else c.fresh/c.fresh/"
    "edges copied by their first end alone|s/ or \(e._2 == upto and e._1 <= upto\)//"
    "properties left under a number given up|s/beside: g.beside.keys\(\).exclude\(Set\(n\)\).mapBy\(m => g.beside.get\(m\)\)/beside: g.beside/"
  )
  check_mutants "$spec" small
fi

if runs simulate; then
  simulate "$spec" small

  # Witnesses: each state worth checking is reached at random.
  for witness in strayed between; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main small --invariant "$witness" \
      --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  # A third step takes 9 GB and more than ten minutes: which vertices go to
  # which half is any set of them.
  steps_checked=$((depth < 2 ? depth : 2))
  step "model checking: safety in every run of $steps_checked steps"
  quint verify --main tiny --invariant safety --max-steps "$steps_checked" --verbosity 1 "$spec"
fi
