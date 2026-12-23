#!/usr/bin/env bash
# The checks of letters.qnt, the messages between apps on two Byzantine
# fault tolerant shards, which anyone carries with proofs. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=letters.qnt
# Two messages and two clocks of eight moments come to rest within a few
# steps, after which the evaluator looks long for one that is left.
steps=$((steps < 16 ? steps : 16))

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a message brought twice, one brought late, and
  # one brought again once forgotten.
  step "scenarios of l2"
  quint test "${backend[@]}" --main l2 "$spec"

  mutants=(
    "running a message brought again|s/if \(kept.contains\(letter.id\)\) all/if (false) all/"
    "forgetting what a message came to at its moment|s/until: moment \+ Memory \}/until: moment }/"
    "running a message after its moment|s/else if \(receiving > letter.until\) Late/else if (false) Late/"
    "telling a forgotten message late|s/if \(receiving > letter.until \+ Memory\) Unknown/if (receiving > letter.until + Memory) Late/"
    "giving away keys a message came for|s/came.keys\(\).forall\(id => receiving > came.get\(id\).until\),/true,/"
    "taking a message no shard attests|s/attestedSent.contains\(letter\),/true,/"
    "taking a reply no shard attests|s/attestedCame.contains\(\(id, fate\)\),/true,/"
  )
  check_mutants "$spec" l2
fi

if runs simulate; then
  simulate "$spec" l2

  # Witnesses: each state worth checking is reached at random.
  for witness in repliedOnce toldLate toldUnknown; do
    step "simulation of l2 reaches: not $witness"
    if quint run "${backend[@]}" --main l2 --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of l2: safety in every run of $depth steps"
  quint verify --main l2 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
