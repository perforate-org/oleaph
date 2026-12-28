#!/usr/bin/env bash
# The checks of disuse.qnt, deleting the bodies of old versions of apps. Run
# through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=disuse.qnt
# A scenario leaves nothing to chance, so each run of one is the same.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main two "$spec"

  mutants=(
    "the live version deleted|s/    body != runs,\n    Keys/    Keys/"
    "a report of the state, not of the image|s/stateAt\(shards.get\(s\), kept.start\)/stateAt(shards.get(s), kept.end)/"
    "a member that said nothing overlooked|s/if \(membersOf\(shards.get\(s\), seats\).subseteq\(alike.map\(r => r.node\)\)\)/if (alike != Set())/"
    "reports of different memberships counted together|s/r.seats == seats and r.stamp >= since/r.stamp >= since/"
    "a shard not heard of overlooked|s/Keys.subseteq\(covered\(left.get\(body\)\)\)/covered(left.get(body)) != Set()/"
    "a version logged late that the app left|s/if \(version.stamp > state.stamp\)/if (true)/"
    "the stamp of the first time it was left|s/left' = left.set\(runs, stamp \+ 1\)/left' = left.setBy(runs, was => if (was == 0) stamp + 1 else was)/"
    "a body deleted from under another|s/    bodies.keys\(\).forall\(other => not\(bodies.get\(other\).contains\(body\)\)\),\n//"
    "a node that comes back with its old log|s/those => those.intersect\(after\)/those => after.filter(m => replicas.keys().contains((s, m)))/"
    "a node that goes on with its old log|s/    started.get\(s\).contains\(n\) or end < lastSeats\(shards.get\(s\)\),\n//"
    "an image from a member that does not know the new one|s/    replicas.get\(\(s, from\)\).end >= lastSeats\(shards.get\(s\)\),\n//"
    "nobody that started stays|s/      started.get\(s\).intersect\(after\) != Set\(\),\n//"
  )
  check_mutants "$spec" two
fi

if runs simulate; then
  simulate "$spec" two

  step "simulation of two, few dawdling: safety"
  quint run "${backend[@]}" --main two --step hurry --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$spec"

  # Witnesses: each state worth checking is reached.
  witnesses=(
    "neverDeleted 0x3183dc0cfe242"
    "neverDeletedApart 0x60f25dbaa80f8"
    "neverBack 0x1ae51b50e6ea09"
    "neverStranded 0x16853de82ca3dd"
  )
  for witnessed in "${witnesses[@]}"; do
    read -r witness seed <<< "$witnessed"
    step "simulation reaches: not $witness"
    reaches "$witness" "$seed" 50000 --main two --step hurry --max-steps 50 "$spec"
  done
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main two --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
