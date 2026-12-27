#!/usr/bin/env bash
# The checks of leaving.qnt, how a space leaves its shard while its owner
# goes on writing to it. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=leaving.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of k3"
  quint test "${backend[@]}" --main k3 "$spec"

  mutants=(
    "a write that leaves no trail|s/if \(giver.stage == \"leaving\"\) giver.trail.append\(change\) else giver.trail/giver.trail/"
    "written to once it was let go|s/        giver.stage != \"given\",\n//"
    "a first chunk of before it began to leave|s/if \(taker.since < 0\) from.stage != \"here\" else moment/moment/"
    "a later one of before the first|s/ else moment >= taker.since,/ else true,/"
    "changes that are not made|s/changes.foldl\(held, .*\)\),/held,/"
    "changes brought before all keys|s/ else read == taker.read,/ else true,/"
    "there once all keys are|s/read > 0 and from.trail\[read - 1\] == End/isWhole/"
    "let go while much is left|s/    giver.trail.length\(\) - read <= Near,\n//"
    "let go on nobody's word|s/    shown.contains\(read\),\n//"
    "a trail with no end|s/stage: if \(isLong\) \"given\" else giver.stage/stage: giver.stage/; s/trail: if \(isLong\) trail.append\(End\) else trail/trail: trail/"
    "let go for its length without an end|s/if \(isLong\) trail.append\(End\) else trail/trail/"
  )
  check_mutants "$spec" k3
fi

if runs simulate; then
  simulate "$spec" k2 k3
  # The runs above say little unless they reach these.
  for witness in neverArrives neverLong; do
    step "simulation of k3 reaches: not $witness"
    if quint run "${backend[@]}" --main k3 --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reaches it"
      exit 1
    fi
    echo "reached"
  done
fi

if runs verify; then
  for main in k2 k3; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
