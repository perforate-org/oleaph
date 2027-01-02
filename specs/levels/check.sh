#!/usr/bin/env bash
# The checks of levels.qnt and epochs.qnt, how a shard moves from one release to
# the next and back. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=levels.qnt
epochs=epochs.qnt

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

  step "typecheck of $epochs"
  quint typecheck "$epochs"

  for main in ruled unruled; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$epochs"
  done

  mutants=(
    "a member does commands by its release|s/val acts = level\(me.state.heading\)/val acts = me.release/"
    "a member passes a level that it does not know|s/      reads\(me.release, me.state, log\[me.at\]\),\n//"
    "a member takes any state|s/      follows\(me.release, other.state.heading\),\n//"
    "a raise waits for no word|s/        Nodes.forall\(n => knows\(s.said.get\(n\), level\(goal\)\)\),\n//"
    "a raise waits for a quorum's word alone|s/        Nodes.forall\((n => knows\(s.said.get\(n\), level\(goal\)\))\)/        Nodes.filter(\$1).size() >= Quorum/"
    "a lowered level goes up again by itself|s/        not\(s.heading.isHeld\),\n//; s/me.state.heading.isHeld or //"
    "a member says more than the held level|s/me.state.heading.isHeld or //"
    "a member consents to what it does not know|s/ and follows\(nodes.get\(n\).release, goal\)//"
    "words of the last epoch count|s/        said: s.said.keys\(\).mapBy\(_ => 0\),\n//"
    "a member says one release and runs another|s/else me.release\n/else me.release + 1\n/"
    "a node goes back whatever it said|s/me.words.forall\(w => w.epoch >= me.saved.epoch implies w.release <= release\)/true/"
    "a settled level is lowered|s/Lower => h.isTrying\n/Lower => true\n/"
    "the release after opens what is not settled|s/ and knows\(release, h.settled\)//"
  )
  check_mutants "$epochs" ruled unruled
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

  for main in ruled unruled; do
    for init in init raisedInit; do
      step "simulation of $main from $init: safety"
      quint run "${backend[@]}" --main "$main" --init "$init" --invariant safety \
        --max-samples "$samples" --max-steps "$steps" "$epochs"
    done
  done
  reached=(--main ruled --init raisedInit --max-steps 40)
  step "a member goes back, and keeps what was written since"
  reaches neverReturns 0x91764d03c640c 20000 "${reached[@]}" "$epochs"
  step "the shard raises its level again in a later epoch"
  reaches neverRaisesAgain 0x1f8c4abb4ec11e 20000 "${reached[@]}" "$epochs"
fi
