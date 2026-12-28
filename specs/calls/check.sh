#!/usr/bin/env bash
# The checks of calls.qnt, the calls a daemon's program makes to an app, each run once.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=calls.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of c4"
  quint test "${backend[@]}" --main c4 "$spec"

  mutants=(
    "no reply kept|s/if \(has.turn == it.turn and has.replies.keys\(\).contains\(it.place\)\) all/if (false) all/"
    "running a call of an earlier turn|s/else if \(before\(it.turn, has.turn\)\) all/else if (false) all/"
    "keeping one call of a turn|s/replies: replies.put\(it.place, it.ask\)/replies: Map(it.place -> it.ask)/"
    "a turn given up leaves its number to the next|s/turn: turn.turn \+ 1 \}/turn: turn.turn }/"
    "a daemon made anew with the birth of the last|s/birth: turn.birth \+ 1, turn: 0/birth: turn.birth, turn: 0/"
    "a split that copies nothing|s/kept.set\(1, kept.get\(0\)\)/kept.set(1, Nothing)/"
    "a join that keeps one of two shards of a turn|s/replies: at.replies.keys\(\).union\(other.replies.keys\(\)\).mapBy/replies: at.replies.keys().mapBy/"
    "a join that keeps the earlier turn|s/if \(before\(at.turn, other.turn\)\) other/if (before(at.turn, other.turn)) at/"
  )
  check_mutants "$spec" c4
fi

if runs simulate; then
  simulate "$spec" c4

  # Witnesses: each state worth checking is reached at random.
  for witness in wholeTurn toldAfterSplit aLaterTurn; do
    step "simulation of c4 reaches: not $witness"
    if quint run "${backend[@]}" --main c4 --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of c4: safety in every run of $depth steps"
  quint verify --main c4 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
