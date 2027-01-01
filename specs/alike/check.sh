#!/usr/bin/env bash
# The checks of alike.qnt, how the replicas of a shard find one whose state is
# no longer that of the others. Run through specs/check.sh, which runs every
# spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=alike.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  for main in k3 k2 joint; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "half of the voters is enough|s/2 \* nodes.intersect\(s\).size\(\) > s.size\(\)/2 * nodes.intersect(s).size() >= s.size()/"
    "a majority of one set of voters is enough|s/Sets.forall\(s => 2 \* nodes/Sets.exists(s => 2 * nodes/"
    "a learner has a say|s/nodes.intersect\(s\).size\(\)/nodes.intersect(s.union(Learners)).size()/"
    "the leader takes itself to be right|s/hasStopped: own != Set\(\)/hasStopped: false/"
    "told, and stops without a look at its own|s/      me.marks.keys\(\).contains\(found.at\),\n      me.marks.get\(found.at\) != found.mark,\n//"
    "the answer is of where it is now|s/mark: me.marks.get\(asked.at\)/mark: me.marks.get(me.applied)/"
    "an answer to an earlier question counts|s/      round.at == told.at,\n//"
    "a footprint of the last command alone|s/3 \* me.marks.get\(me.applied\) \+ other/other/"
  )
  check_mutants "$spec" k3 k2 joint
fi

if runs simulate; then
  simulate "$spec" k3 k2 joint wild
  # The runs above say little unless they reach these.
  for witness in neverTold neverItself; do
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
  for main in k3 joint wild; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
