#!/usr/bin/env bash
# The checks of setup.qnt, running the setup of an app once. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=setup.qnt
# A scenario leaves nothing to chance, so each run of one is the same.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main app "$spec"

  mutants=(
    "a setup run again|s/if \(mark == Done\) written else written \+ 1/written + 1/"
    "a mark that is not set|s/mark' = Done/mark' = mark/"
    "an app that runs though its setup failed|s/if \(mark == Done or works\)/if (true)/"
    "a shard that waits though the setup is done|s/(shards.put\(holder, \{ stamp: stamp, phase: )Running/\$1Starting/"
    "a report of an install before|s/    report.stamp == records.stamp,\n//"
    "a report by a shard where the app does not run|s/(action report\(s: str\).*?)Running/\$1Starting/s"
    "a call before the setup is done|s/(action call.*?)phase == Running/\$1phase != Gone/s"
    "an install that runs whatever came of it|s/if \(report.worked\) Running else Gone/Running/"
    "a mark that stays behind when its key moves|s/(action give.*?)    dataSame/\$1    mark' = Unset, written' = written/s"
  )
  check_mutants "$spec" app
fi

if runs simulate; then
  simulate "$spec" app

  # Witnesses: each state worth checking is reached at random.
  for witness in neverMended neverAgain neverMoved; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main app --invariant "$witness" \
      --max-samples 50000 --max-steps 40 "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main app --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
