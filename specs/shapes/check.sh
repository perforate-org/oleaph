#!/usr/bin/env bash
# The checks of shapes.qnt, changing the format of an app's data. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=shapes.qnt
# A scenario leaves nothing to chance, so each run of one is the same.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main app "$spec"

  mutants=(
    "a version that does not read all formats|s/present.subseteq\(Reads.get\(version\)\)/true/"
    "a candidate that cannot write the format of before|s/(action start.*?)    Writes.get\(version\).contains\(records.format\),\n/\$1/s"
    "a switch that waits for no shard|s/    everywhere,\n//"
    "a switch beside a candidate|s/(action switch.*?)    records.candidate == NONE,\n/\$1/s"
    "a lost candidate overlooked|s/(action withdraw.*?)since' = records.stamp \+ 1/\$1since' = since/s"
    "a switch that forgets the format of before|s/present' = present.union\(Set\(format\)\), since' = since/present' = Set(format), since' = since/"
    "a format forgotten too early|s/r.done and r.changed/r.changed/"
    "a report from before the change|s/r.done and r.changed == records.changed/r.done/"
    "no look at the keys after a change|s/left: if \(has.changed > shard.has.changed\) shard.holds else shard.left/left: shard.left/"
    "records logged late|s/      has.stamp > shard.has.stamp,\n//"
    "keys that go to a shard of before|s/      into.has.stamp >= from.has.stamp,\n//"
    "keys that come in as looked at|s/left: into.left.union\(Set\(k\)\)/left: into.left/"
    "a call of a shard with another format|s/      format == shards.get\(s\).has.format,\n//"
    "a look past a transaction|s/      staged.get\(k\) == 0,\n      data'/      data'/"
  )
  check_mutants "$spec" app
fi

if runs simulate; then
  simulate "$spec" app

  step "simulation of app, few changes: safety"
  quint run "${backend[@]}" --main app --step hurry --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$spec"

  # Witnesses: each state worth checking is reached at random.
  for witness in neverRewritten neverBack neverApart neverDropped neverMet; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main app --step hurry --invariant "$witness" \
      --max-samples 50000 --max-steps 60 "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main app --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
