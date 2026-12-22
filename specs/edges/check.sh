#!/usr/bin/env bash
# The checks of edges.qnt, edges between two shards. Run
# through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=edges.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  for instance in two tight; do
    step "scenarios of $instance"
    quint test "${backend[@]}" --main "$instance" "$spec"
  done

  mutants=(
    "removals that do not wait for each other|s/removes\(t\) or removes\(u\)\n/removes(t) != removes(u)\n/"
    "a removal that does not wait for an edge on its way|s/removes\(t\) or removes\(u\)\n/removes(t) and removes(u)\n/"
    "a removal prepared with no edge there|s/    removes\(t\) implies count\(shards.get\(s\).applied\) > 0,\n//"
    "room promised twice|s/ \+ promised\(s\) < Room/ < Room/"
    "an edge added to a full end|s/    removes\(t\) or roomy\(s\),\n//"
    "a late commit carried out as of when the shard is told|s/carrying\(held, t, momentOf\(t\)\)/carrying(held, t, held.clock)/"
    "an aborted part carried out|s/if \(fate.get\(t\) == .committed.\) carrying/if (fate.get(t) != \"open\") carrying/"
  )
  check_mutants "$spec" two tight
fi

if runs simulate; then
  simulate "$spec" two tight

  # Witnesses: each state worth checking is reached at random, the rarest
  # once in some thousands of runs.
  for witness in linkedTogether removed toldAbsent sawARemovedEdge; do
    step "simulation of two reaches: not $witness"
    if quint run "${backend[@]}" --main two --invariant "$witness" \
      --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  for instance in two tight; do
    step "model checking of $instance: safety in every run of $depth steps"
    quint verify --main "$instance" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
