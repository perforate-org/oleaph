#!/usr/bin/env bash
# The checks of settle.qnt, when a member of a BFT shard lets go of what one
# that lags may need. Run through specs/check.sh, which runs every spec's
# checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=settle.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  for main in n4c1 n4c0 n4s1; do
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "a member settles on a state no quorum spoke for|s/      shown\(member.epoch, member.newest\),\n//"
    "blocks go once a later state is whole|s/held.settled <= own.applied/held.newest <= own.applied/"
    "the closings name no state|s/    epoch > 0 and ends\(epoch - 1, height\) and closed\(epoch - 1\),\n//"
    "a member goes on before a quorum closed the epoch|s/      closed\(member.epoch\),\n//"
    "a member shows how its own epoch began alone|s/      led\(own.epoch, held.epoch\),/      held.epoch <= own.epoch + 1 and led(own.epoch, held.epoch),/"
    "a member the next committee leaves out hands over nothing|s/      own.applied < held.settled,\n/      own.applied < held.settled,\n      Committees[held.epoch].contains(giver),\n/"
    "a member that closed the epoch does not say that it stayed|s/and members.get\(m\).epoch == epoch\)/and members.get(m).epoch == epoch and not(closings.contains((epoch, m))))/"
    "a state of after a split does not wait for the new shard|s/      member.applied < Split or member.born,\n//"
  )
  check_mutants "$spec" n4c1 n4c0 n4s1
fi

if runs simulate; then
  simulate "$spec" n4c1 n4c0 n4s1

  # The runs must reach what `safety` is about: a member two epochs behind,
  # and a state settled on by the words in the blocks.
  for witness in neverFar:stride neverSettled:step; do
    step "simulation of n4c1 reaches: not ${witness%:*}"
    if quint run "${backend[@]}" --main n4c1 --invariant "${witness%:*}" --step "${witness#*:}" \
      --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  for main in n4c1 n4c0 n4s1; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
