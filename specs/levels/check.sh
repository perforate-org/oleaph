#!/usr/bin/env bash
# The checks of levels.qnt, how a shard moves from one release to the next and
# back. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=levels.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  for main in orderly wild; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "a replica does commands by its release|s/val acts = level\(s.course\)/val acts = release/"
    "a replica passes a level that it does not know|s/Take\(c\) => takes\(s.course, c\) implies follows\(release, c\)/Take(_) => true/"
    "a replica stops before a course that does nothing|s/Take\(c\) => takes\(s.course, c\) implies follows/Take(c) => follows/"
    "a replica takes any state|s/      opens\(me.release, other.state\),\n//"
    "a raise needs no word of the nodes|s/    Nodes.forall\(n => knows\(told.get\(n\), decided.settled \+ 1\)\),\n//"
    "a node that changes its release still counts|s/told' = told.set\(node, 0\)/told' = told/"
    "a node goes back with a disk from before|s/      me.saved.course == decided,\n//"
    "a course from before is taken|s/    c.turn > from.turn,\n//"
    "new kinds of data before the level is settled|s/Novel => not\(s.course.isTrying\)/Novel => true/"
    "a settled level is lowered|s/(action lower: bool = all \{\n)    decided.isTrying,\n/\1/"
    "the release after opens what is not settled|s/ and knows\(release, c.settled\)//"
  )
  check_mutants "$spec" orderly wild
fi

if runs simulate; then
  # Runs from `init` seldom raise the level; those from `raisedInit` do more.
  for main in orderly wild; do
    for init in init raisedInit; do
      step "simulation of $main from $init: safety"
      quint run "${backend[@]}" --main "$main" --init "$init" --invariant safety \
        --max-samples "$samples" --max-steps "$steps" "$spec"
    done
  done
  reached=(--main orderly --init raisedInit --max-steps 40)
  step "a node goes back, and keeps what was written since"
  reaches neverReturns 0x1bc9c16831a525 20000 "${reached[@]}" "$spec"
  step "the shard raises its level again"
  reaches neverRaisesAgain 0xb90179776c299 20000 "${reached[@]}" "$spec"
fi
