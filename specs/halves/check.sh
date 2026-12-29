#!/usr/bin/env bash
# The checks of halves.qnt, the split of a graph and the numbers it frees.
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
    "a number given twice under one name|s/v != \{ born: name, number: n \} and //"
    "a number given while its past is read|s/ and past == Set\(\)//"
    "a vertex sought in one half alone|s/went.get\(p.graph\).get\(p.number\)/went.get(p.graph).get(0)/"
    "a vertex sought through one split only|s/went.keys\(\).contains\(p.graph\)/p.graph == at.graph and went.keys().contains(p.graph)/"
    "one that moved sought where it was added|s/if \(moved.keys\(\).contains\(v\)\) moved.get\(v\) else //"
    "a half without the ghosts of the other|s/Here\(v\) else Ghost\(v\)/Here(v) else Gone(v)/"
    "a half with the vertices of both|s/Here\(v\) else Ghost\(v\)/Here(v) else Here(v)/"
    "a ghost left with no edge|s/(== n\)\) Ghost\(v\) else )Gone\(v\)/\$1Ghost(v)/"
  )
  check_mutants "$spec" small
fi

if runs simulate; then
  simulate "$spec" small

  # Witnesses: each state worth checking is reached at random.
  for witness in shared twice strayed; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main small --invariant "$witness" \
      --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main tiny --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
