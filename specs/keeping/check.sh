#!/usr/bin/env bash
# The checks of keeping.qnt, copying a bucket to places elsewhere. Run
# through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=keeping.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of two"
  quint test "${backend[@]}" --main two "$spec"

  mutants=(
    "a page before its bundles|s/      lies.keys\(\).forall\(chunk => own.looks.get\(place\).files.contains\(lies.get\(chunk\)\)\),\n//"
    "a change before what it changes|s/      chain.subseteq\(own.looks.get\(place\).files\),\n//"
    "a page moved before what it needs|s/    reach\(file\).intersect\(there.get\(from\)\).subseteq\(keepers.get\(k\).looks.get\(place\).files\),\n//"
    "a change that looks at its parent alone|s/before.chain.union\(Set\(parent\)\)/Set(parent)/"
    "a page of the moment its reading ended|s/seen: own.seen,/seen: log.length() - 1,/"
    "a keeper that never looks again|s/ and now < own.looks.get\(place\).at \+ Round//"
    "a keeper that looks past a mark|s/      unmarked\(place\),\n      becomes/      becomes/"
    "a mark that never wears off|s/ implies now >= marks.get\(mark\) \+ Limit\)/ implies false)/"
    "a pruner that starts at once|s/      now >= marks.get\(\(place, p\)\) \+ Round,\n//"
    "a pruner that goes on past its mark|s/      now < marks.get\(\(place, p\)\) \+ Limit,\n//"
    "removing what another file needs|s/      not\(left.exists\(other => needs\(other\).contains\(file\)\)\),\n//"
    "removing a page to go back to|s/      not\(isPage\(file\) and goesBack\(.*\n//"
    "pruners that share a mark|s/marks.keys\(\).exclude\(Set\(\(place, p\)\)\)/marks.keys().filter(mark => mark._1 != place)/"
  )
  check_mutants "$spec" two
fi

if runs simulate; then
  simulate "$spec" one two

  # Few random runs of `step` get to a pruner's removals, or to a second page.
  brisk() {
    step "simulation of $1, straight to what matters: safety"
    quint run "${backend[@]}" --main "$1" --step briskStep --invariant safety \
      --max-samples "$samples" --max-steps "$steps" "$spec"
  }
  side_by_side brisk one two

  # Witnesses: each state worth checking is reached at random.
  for witness in everyPageStays everyPageSaysAll everyFileStays; do
    step "simulation of two reaches: not $witness"
    if quint run "${backend[@]}" --main two --step briskStep --invariant "$witness" \
      --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of one: safety in every run of $depth steps"
  quint verify --main one --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
