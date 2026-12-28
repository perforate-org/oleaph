#!/usr/bin/env bash
# The checks of tenure.qnt, how long a vote key of a BFT shard counts. Run
# through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=tenure.qnt
# Each takes minutes: CI gives it a job of its own (specs/parts.sh).
own_jobs="simulate"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  for main in n4c1 n4c0; do
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "consents show which change was made|s/val said = closings/val said = consents.union(closings)/"
    "f + 1 closings show it|s/vouching\(epoch, heirs\).size\(\) >= Quorum/vouching(epoch, heirs).size() >= F + 1/"
    "a member goes on before it is shown a quorum|s/shown\(epoch, line\[epoch \+ 1\]\),\n      at'/at'/"
    "a member keeps its old key|s/        k != line\[epoch\].get\(n\),\n/        true,\n/"
    "a member that closed the epoch still signs in it|s/not\(closings.exists\(w => w.epoch == epoch and w.node == m\)\)/true/"
    "more than f keys carried over|s/      carried\(heirs\) <= F,\n//"
    "a client checks with f + 1|s/fresh\(client.epoch\).size\(\) >= Quorum/fresh(client.epoch).size() >= F + 1/"
    "a check good for good|s/ and clock <= client.checked \+ Window//"
    "a member asks f + 1|s/staying\(at.get\(n\)\).size\(\) >= Quorum/staying(at.get(n)).size() >= F + 1/"
    "what a member was told good for good|s/ and clock <= asked.get\(n\) \+ Window//"
    "a member that closed the epoch does not say that it stayed|s/filter\(m => at.get\(m\) == epoch\)\)/filter(m => running(epoch).contains(m)))/"
  )
  check_mutants "$spec" n4c1 n4c0
fi

if runs simulate; then
  simulate "$spec" n4c1 n4c0

  # The runs must reach what `safety` is about: a third committee, and
  # more than f stolen keys of an epoch that ended.
  for witness in neverRenewed neverPlundered; do
    step "simulation of n4c0 reaches: not $witness"
    if quint run "${backend[@]}" --main n4c0 --invariant "$witness" \
      --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  for main in n4c1 n4c0; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
