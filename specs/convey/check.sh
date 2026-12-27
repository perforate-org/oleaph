#!/usr/bin/env bash
# The checks of convey.qnt, how the registry goes on with a handover
# between two BFT shards. Run through specs/check.sh, which runs every
# spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=convey.qnt
# Each takes minutes: CI gives it a job of its own (specs/parts.sh).
own_jobs="simulate"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: keys on their way, a conveyance settled before
  # its taker was told, one dropped, and splits after each.
  step "scenarios"
  quint test "${backend[@]}" --main k5b3 "$spec"

  mutants=(
    "a split of a shard that conveys|s/not\(conveying\(now, s\)\),\n//"
    "two conveyances of one shard|s/not\(conveying\(now, giver\)\) and not\(conveying\(now, taker\)\),\n//"
    "a conveyance settled before it is made|s/replicas.get\(c.giver\).held.epoch > c.gave,\n//"
    "one dropped before its moment|s/passed.contains\(c.serial\),\n      giver.held/giver.held/"
    "one dropped after it was made|s/giver.held.epoch <= c.gave,\n//"
    "one dropped while it may commit|s/part\(giver, c\) != \"prepared\",\n//"
    "keys given past the moment|s/ and not\(passed.contains\(c.serial\)\),/,/"
    "a commit before the taker is ready|s/part\(replicas.get\(c.taker\), c\) == \"prepared\",\n      replaced/replaced/"
    "a split past a part prepared|s/not\(splits and locked\(mine\)\),\n//"
  )
  check_mutants "$spec" k5b3
fi

if runs simulate; then
  simulate "$spec" k5b3
fi

if runs verify; then
  step "model checking of k5b3: safety in every run of $depth steps"
  quint verify --main k5b3 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
