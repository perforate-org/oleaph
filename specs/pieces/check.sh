#!/usr/bin/env bash
# The checks of pieces.qnt, how keepers keep a chunk in pieces while the
# layout changes. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=pieces.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: copies that turned into pieces and back, keepers
  # that traded seats, and nodes that go by two layouts at once.
  for main in n5 n4 n4f1; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "a node lets go of a piece held since it began|s/if \(not\(renewed.contains\(one\)\)\)/if (true)/"
    "a node lets go before every keeper has its piece|s/round.left == Set\(\), //"
    "a keeper that says it has its piece does not make it new|s/(Liars.contains\(one.node\),\n        )holds\(one\)/\${1}sameKept/"
    "a put is over with as many pieces as make the chunk|s/putting.held.size\(\) >= putting.needed/putting.held.size() >= putting.needed - Spare/"
    "a put trusts every node|s/ \+ Spare \+ Faults/ + Spare/g"
    "pieces of any code count alike|s/some.filter\(one => one.piece.k == k\)/some.filter(one => true)/"
    "the same piece twice counts twice|s/ofCode.map\(one => one.piece.i\).size\(\)/ofCode.size()/"
    "a sweep takes a piece held lately|s/    old.contains\(\{ node: n, piece: piece \}\),\n/    true,\n/"
    "a sweep takes a piece of a named chunk|s/    not\(named\),\n/    true,\n/"
  )
  check_mutants "$spec" n5 n4 n4f1
fi

if runs simulate; then
  simulate "$spec" n5 n4 n4f1
fi

if runs verify; then
  for main in n5 n4 n4f1; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
