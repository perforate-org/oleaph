#!/usr/bin/env bash
# The checks of results.qnt, the results that a node keeps of an app's
# functions. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=results.qnt
# A scenario leaves nothing to chance, so each run of one is the same.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main two "$spec"

  mutants=(
    "a write that drops nothing|s/kept' = kept.filter\(e => not\(reads\(e.what\).contains\(key\)\)\)/kept' = kept/"
    "a write that drops what it does not touch|s/kept' = kept.filter\(e => not\(reads\(e.what\).contains\(key\)\)\)/kept' = Set()/"
    "a result kept though what it read changed|s/    not\(recent.exists\(c => c.version > s.version and reads\(what\).contains\(c.key\)\)\),\n//"
    "a result kept though changes were forgotten|s/    from <= s.version \+ 1,\n//"
    "results that outlive a state sent|s/kept' = Set\(\),\n    now' = now/kept' = kept,\n    now' = now/"
    "changes before a state sent taken to be remembered|s/from' = newest \+ 2/from' = from/"
    "a result given to a call that sees older data|s/    e.version <= s.version,\n//"
    "a result given to a call of an earlier moment|s/    e.moment <= s.moment,\n//"
    "a result given past its end|s/    s.moment < e.ends,\n//"
    "a result given to another version of the app|s/    e.app == s.app,\n//"
    "a result given whatever another function came to since|s/    what == Outer implies e.inner == inner\(s\),\n//"
    "a result dropped with another that it was made from|s/if \(what == Inner\) Set\(\"a\"\) else Set\(\"b\"\)/if (what == Inner) Set(\"a\") else Set(\"a\", \"b\")/"
  )
  check_mutants "$spec" two
fi

if runs simulate; then
  simulate "$spec" two

  # Witnesses: each state worth checking is reached at random.
  for witness in neverOutlives neverTooNew neverLate neverEnds; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main two --invariant "$witness" \
      --max-samples 20000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main two --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
