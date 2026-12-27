#!/usr/bin/env bash
# The checks of edges.qnt, edges between two shards. Run
# through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=edges.qnt
# Each takes minutes: CI gives it a job of its own (specs/parts.sh).
own_jobs="simulate"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  for instance in two tight vertex calls only; do
    step "scenarios of $instance"
    quint test "${backend[@]}" --main "$instance" "$spec"
  done

  mutants=(
    "removals that do not wait for each other|s/exists\(v => Acts.get\(v\) != .see.\)/exists(v => links(v) or sees(v))/"
    "a removal that does not wait for an edge on its way|s/exists\(v => Acts.get\(v\) != .link.\)/forall(v => Acts.get(v) != \"link\")/"
    "a removal prepared with no edge there|s/    removes\(t\) implies count\(shards.get\(s\).applied\) > 0,\n//"
    "room promised twice|s/ \+ promised\(s\) < Room/ < Room/"
    "an edge added to a full end|s/    links\(t\) implies roomy\(s\),\n//"
    "an edge that is to have no like beside one|s/    Acts.get\(t\) == .linkAlone. implies count\(shards[^\n]*\n//"
    "a late commit carried out as of when the shard is told|s/carrying\(held, t, momentOf\(t\)\)/carrying(held, t, held.clock)/"
    "a removal of the vertex that leaves a shard out|s/    Acts.get\(t\) == .removeAlone. implies [^\n]*\n//"
    "an edge added to a vertex that is gone|s/    not\(gone\(s\)\),\n//"
    "a read that is not looked at again|s/    sees\(t\) implies bearsOut\(t, s\),\n//"
    "a query that reads a moment still open|s/    at <= closed\(s\),\n    found/    found/"
    "a read that does not stay|s/(def contends[^=]*=)/\$1 not(Acts.get(t) == \"see\" or Acts.get(u) == \"see\") and/"
    "calls that add an edge and do not wait for each other|s/exists\(v => Acts.get\(v\) != .link.\)/exists(v => not(links(v)))/"
    "an aborted part carried out|s/if \(fate.get\(t\) == .committed.\) carrying/if (fate.get(t) != \"open\") carrying/"
  )
  check_mutants "$spec" two tight vertex calls only
fi

if runs simulate; then
  simulate "$spec" two tight vertex calls only

  # Witnesses: each state worth checking is reached at random, the rarest
  # once in some thousands of runs. `addedAnew` takes three transactions in a
  # row, too rare for that: a scenario of `only` reaches it.
  for reached in two/{linkedTogether,removed,toldAbsent,sawARemovedEdge} vertex/{vanished,vanishedAlone} calls/{foundAnEdge,sawTogether}; do
    instance="${reached%/*}"
    witness="${reached#*/}"
    step "simulation of $instance reaches: not $witness"
    if quint run "${backend[@]}" --main "$instance" --invariant "$witness" \
      --max-samples 100000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  for instance in two tight vertex calls only; do
    step "model checking of $instance: safety in every run of $depth steps"
    quint verify --main "$instance" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
