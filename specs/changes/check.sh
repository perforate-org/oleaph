#!/usr/bin/env bash
# The checks of changes.qnt, what a space changes told to one who follows it.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=changes.qnt
instance=changes
# The scenarios draw nothing.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$instance" "$spec"

  mutants=(
    "told though a shard was split since|s/isMapped,\n      until > told/until > told/"
    "an answer past what may still commit|s/earlier\(until, closed\(sh\)\)/earlier(until, sh.clock - 1)/"
    "an answer up to the clock's own moment|s/fold\(sh\.clock - 1, /fold(sh.clock, /"
    "told once one shard told of it|s/earlier\(least, parts\.get\(s\)\.until\)/later(if (least > Latest) 0 else least, parts.get(s).until)/"
    "an old map taken for the newest|s/mapped: later\(part\.mapped, known\)/mapped: splits/"
    "a new shard followed from now on|s/until: told, ahead/until: closed(shards.get(s)), ahead/"
    "a key copied as it is by now|s/key, told\)\),/key, Latest)),/"
  )
  check_mutants "$spec" "$instance"
fi

if runs simulate; then
  step "simulation: safety"
  quint run "${backend[@]}" --main "$instance" --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$spec"

  # Witnesses: each state worth checking is reached at random.
  for witness in neverOfTheNew neverAcross neverSince; do
    step "simulation reaches: not $witness"
    if quint run "${backend[@]}" --main "$instance" --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main "$instance" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
