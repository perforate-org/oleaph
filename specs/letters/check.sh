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
  for main in l2 w2; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "running a message brought again|s/if \(kept.contains\(letter.id\) or wide\) all/if (wide) all/"
    "forgetting what a message came to at its moment|s/until: moment \+ Memory \}/until: moment }/"
    "running a message after its moment|s/if \(receiving > letter.until\) refusal\(letter\) else Replied/Replied/"
    "telling a forgotten message late|s/if \(receiving > letter.until \+ Memory\) Unknown else Late/Late/"
    "running a message across shards that is not kept to be|s/    owed.contains\(letter\),\n    not\(prepared.contains\(letter.id\)\),\n    receiving <=/    not(prepared.contains(letter.id)),\n    receiving <=/"
    "running a message across shards twice|s/      owed' = owed.exclude\(Set\(letter\)\),\n    \} else/      owed' = owed,\n    } else/"
    "keeping a message that ran to be run again|s/if \(wide and not\(kept.contains\(letter.id\)\)\)/if (wide)/"
    "preparing a message after its moment|s/    receiving <= letter.until,\n//"
    "preparing a message a part takes|s/    not\(prepared.contains\(letter.id\)\),\n    receiving <=/    receiving <=/"
    "telling a message late that a part takes|s/    not\(prepared.contains\(letter.id\)\),\n    receiving >/    receiving >/"
    "running a message whose part aborted|s/if \(commits\) all/if (true) all/"
    "giving away keys while a part takes a message|s/    prepared == Set\(\),\n//"
    "giving away keys a message came for|s/came.keys\(\).forall\(id => receiving > came.get\(id\).until\),/true,/"
    "taking a message no shard attests|s/attestedSent.contains\(letter\),/true,/"
    "taking a reply no shard attests|s/attestedCame.contains\(\(id, fate\)\),/true,/"
  )
  check_mutants "$spec" l2 w2
fi

if runs simulate; then
  simulate "$spec" l2 w2

  # Witnesses: each state worth checking is reached at random.
  for witness in "l2 repliedOnce" "l2 toldLate" "l2 toldUnknown" "w2 ranLate"; do
    read -r main witness <<< "$witness"
    step "simulation of $main reaches: not $witness"
    if quint run "${backend[@]}" --main "$main" --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  for main in l2 w2; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
