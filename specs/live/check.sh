#!/usr/bin/env bash
# The checks of live.qnt, answers that follow the data. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=live.qnt
instance=live
# The scenarios draw nothing that changes how they end.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$instance" "$spec"

  mutants=(
    "a watch that does not look at what applied before it|s/if \(past != Never\)/if (false)/"
    "a watch since a moment whose versions are forgotten|s/else if \(w.since < sh.floor\)/else if (false)/"
    "a quiet past what may still commit|s/Quiet\(closed\(sh\)\)/Quiet(sh.clock - 1)/"
    "a quiet of the clock's own moment|s/fold\(sh.clock - 1, \(least, t\)/fold(sh.clock, (least, t)/"
    "a next leader's quiet taken for watches of the one before|s/watched: held.get\(q\).watched.exclude\(Set\(s\)\) \}/watched: held.get(q).watched }/"
    "a node that asks the next leader for nothing|s/asked' = asked.union\(again/asked' = asked.union(Set().union(again).filter(_ => false)/"
    "a word on an earlier turn taken for this one|s/w.query == q and w.turn == h.turn/w.query == q/"
    "answers shown past what is known to stand|s/ and at <= standsUntil\(h\)//"
    "grants that are not among what was read|s/read: Set\(\"g\", \"y\"\)/read: Set(\"y\")/"
    "a change told as of the clock's moment before|s/turn: w.turn, at: at \}/turn: w.turn, at: at - 1 }/"
  )
  check_mutants "$spec" "$instance"
fi

if runs simulate; then
  step "simulation: safety"
  quint run "${backend[@]}" --main "$instance" --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$spec"

  # Witnesses: each state worth checking is reached at random.
  for witness in showedAChange stoodOn hidAll watchedAgain; do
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
