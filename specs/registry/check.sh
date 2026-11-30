#!/usr/bin/env bash
# The checks of registry.qnt, the registry of the global meta shard s0.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=registry.qnt

if runs run; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a chartered shard, a changed committee, a
  # mix, and followers of each version.
  step "scenarios of n4f1"
  quint test "${backend[@]}" --main n4f1 "$spec"

  mutants=(
    "a change without today's committee|s/and c.epoch <= MaxEpoch and fit\(c.members\)\n        and quorumOf\(r.committees.get\(c.shard\), signers\)/and c.epoch <= MaxEpoch and fit(c.members)/"
    "an id handed out twice|s/Shards.contains\(c.shard\) and not\(r.committees.keys\(\).contains\(c.shard\)\)/Shards.contains(c.shard)/"
    "a charter without s0|s/and quorumOf\(r.committees.get\(0\), signers\) and quorumOf\(c.members, signers\)/and quorumOf(c.members, signers)/"
    "a mix without its operator|s/\n        and signers.contains\(Namespaces.get\(x.namespace\)\)//"
    "two seats of one operator|s/members != Set\(\) and members.map\(n => Owner.get\(n\)\).size\(\) == members.size\(\)/members != Set()/"
    "an epoch skipped|s/c.epoch == r.epochs.get\(c.shard\) \+ 1/c.epoch > r.epochs.get(c.shard)/"
    "a version s0 did not reach|s/v <= version,/v <= version + 1,/"
  )
  check_mutants "$spec" n4f1

  step "simulation of n4f1: safety"
  quint run "${backend[@]}" --main n4f1 --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$spec"
fi

if runs verify; then
  step "model checking of n4f1: safety in every run of $depth steps"
  quint verify --main n4f1 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
