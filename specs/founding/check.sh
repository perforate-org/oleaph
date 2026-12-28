#!/usr/bin/env bash
# The checks of founding.qnt, how the committee of a shard founds another
# beside it, and how that is removed. Run through specs/check.sh, which runs
# every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=founding.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  for main in n4 n4all; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "a shard that is there asked for again|s/      not\(stands.keys\(\).union\(Shards\).contains\(id\)\),\n//"
    "one shard asked for beside two|s/      waits.keys\(\).forall\(b => b != beside implies waits.get\(b\).asked.shard != id\),\n//"
    "a round for two asks|s/round: rounds \+ 1,/round: 1,/"
    "born as an earlier ask had it|s/    waits.get\(f.beside\).asked == asksFor\(f\),\n//"
    "born twice|s/    waits.get\(f.beside\).stage == \"wanted\",\n//"
    "born without a quorum|s/    isConsented\(f\),\n    waits' = waits.setBy/    waits' = waits.setBy/"
    "consented to under keys nobody posted|s/    seats\(f\),\n    f.fresh.forall/    f.fresh.forall/"
    "placed on before it runs|s/      isRunning\(stands.get\(id\)\),\n//"
    "a member that was not let founds one|s/    Willing.contains\(node\),\n//"
    "a member that holds the id consents|s/    not\(holds\(node, asked.shard\)\),\n//"
    "a member starts one whose id it holds|s/ and not\(holds\(node, f.shard\)\)\)/)/"
    "only those that consented start it|s/if \(f.beside == beside and/if (consented.contains((node, f)) and f.beside == beside and/"
    "removed while a space is there|s/    stands.keys\(\).contains\(id\),\n    not\(placed.contains\(id\)\),/    stands.keys().contains(id),/"
    "an id used again|s/      not\(removed.contains\(id\)\),\n//"
    "one that waits is removed and waited for|s/(action remove(?:.|\n)*?)waits' = waits.keys.*?\n/\$1waits' = waits,\n/"
    "deleted before it is removed|s/    removed.contains\(id\),\n    runs' =/    runs' =/"
    "a node forgets what it deleted|s/    deleted.contains\(\(node, id\)\),\n//"
  )
  check_mutants "$spec" n4 n4all
fi

if runs simulate; then
  simulate "$spec" n4 n4all
  # The runs above say little unless they reach these.
  for witness in nonePlaced noneRefounded noneDeleted; do
    step "simulation of n4 reaches: not $witness"
    if quint run "${backend[@]}" --main n4 --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reaches it"
      exit 1
    fi
    echo "reached"
  done
fi

if runs verify; then
  for main in n4 n4all; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
