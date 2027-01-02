#!/usr/bin/env bash
# The checks of recount.qnt, the answers of a model that the members of a `bft`
# shard work out again. Run through specs/check.sh, which runs every spec's
# checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=recount.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of n4f1"
  quint test "${backend[@]}" --main n4f1 --max-samples 500 "$spec"

  mutants=(
    "a copied hash that counts|s/filter\(h => h.hidden == \{ result: result, by: h.member \}\)/filter(h => h.hidden.result == result)/"
    "a result that one member less came to|s/if \(by.size\(\) >= F \+ 1\)/if (by.size() >= F)/"
    "hashes that outlive their committee|s/committee \+ 1, hidden: Set\(\)/committee + 1, hidden: reading.hidden.map(h => { ...h, hidden: { ...h.hidden, result: { ...h.hidden.result, committee: reading.committee + 1 } } })/"
    "a member that signs what it did not work out|s/result.answer == Right,//; s/(action hide.*?)knows.get\(member\).contains\(result\),/\$1true,/s"
    "an answer after the deadline|s/told: None \}/told: Waits }/"
  )
  scenario_samples=100
  check_mutants "$spec" n4f1
fi

if runs simulate; then
  simulate "$spec" n4f1 n7f2

  step "simulation reaches: an answer is taken"
  reaches taken 0x14d35984bcbfc8 2000 --main n4f1 --max-steps 40 "$spec"
  step "simulation reaches: one of a later committee"
  reaches later 0x16082f401d579 2000 --main n4f1 --max-steps 40 "$spec"
  step "simulation reaches: one that a liar checked too"
  reaches helped 0x13d9e4bd795cf1 2000 --main n4f1 --max-steps 40 "$spec"
fi

if runs verify; then
  # TLC looks at each state there is, and so at runs of any length.
  step "model checking: safety in every run"
  quint verify --backend tlc --main n4f1 --invariant safety --verbosity 1 "$spec"
fi
