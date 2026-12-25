#!/usr/bin/env bash
# The checks of mend.qnt, how chunks follow the replicas of their shard.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=mend.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a replica that lacks the chunk, one placed on
  # a new node, a bad copy, a sweep that a put overtakes, and two nodes
  # that each believe the other holds the shard.
  for main in n4r3 n3r1; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "a node lets go of a copy held since it began|s/(== Leaving\(Set\(\)\),\n    copies' = if \()not\(renewed.contains\(n\)\)/\${1}true/"
    "a node lets go before every holder has the chunk|s/rounds.get\(n\) == Leaving\(Set\(\)\)/rounds.get(n) != Idle/"
    "a holder says it has a copy it did not read|s/copies.get\(m\) == Whole,\n      holds\(m\)/copies.get(m) != Absent,\n      sameCopies/"
    "a put trusts the copy that is there|s/    replicas.contains\(n\),\n    holds\(n\),/    replicas.contains(n),\n    copies' = if (copies.get(n) == Absent) copies.put(n, Whole) else copies,\n    old' = old.exclude(Set(n)),\n    renewed' = renewed.union(Set(n)),/"
    "a sweep takes a copy held since it began|s/(== Sweeping,\n    copies' = if \()not\(renewed.contains\(n\)\)/\${1}true/"
    "a sweep takes a copy held lately|s/    old.contains\(n\),\n/    true,\n/"
    "a sweep takes a named chunk|s/    not\(named\),\n/    true,\n/"
  )
  check_mutants "$spec" n4r3 n3r1
fi

if runs simulate; then
  simulate "$spec" n4r3 n3r1
fi

if runs verify; then
  for main in n4r3 n3r1; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
