#!/usr/bin/env bash
# The checks of curp.qnt, the fast path of a CFT shard: a write done in one
# round trip once the leader appended it and a superquorum recorded it.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=curp.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a write done on the fast path before the log
  # commits it, one a new leader takes back, one short of the
  # superquorum, clashes turned down, a write given up on that a new
  # leader takes back after a later one, and records of earlier terms
  # forgotten once a new leader's blank entry commits.
  for main in n3 n5; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "a superquorum of a quorum|s/pure val Superquorum: int = Faults \+ \(Faults \+ 1\) \/ 2 \+ 1/pure val Superquorum: int = Faults + 1/"
    "takes back a write one record short|s/pure val Recovered: int = \(Faults \+ 1\) \/ 2 \+ 1/pure val Recovered: int = (Faults + 1) \/ 2/"
    "a witness records a clash|s/    not\(clashes\(id, records\.get\(r\)\.keys\(\)\)\),\n//"
    "forgets a record before the commit|s/    committed\.contains\(id\),\n    records' = records\.setBy\(r/    records' = records.setBy(r/"
    "takes back what the log holds|s/ and not\(ids\(kept\)\.contains\(id\)\)//"
    "a read does not wait for the commit|s/    not\(pending\(k\)\),\n//"
    "counts records of any term|s/recordedIn\(id, fast\.get\(id\)\) >= Superquorum/holders(Replicas, id) >= Superquorum/"
    "a vote does not move a replica on|s/if \(quorum\.contains\(r\)\) term \+ 1 else seen\.get\(r\)/seen.get(r)/"
    "the state applies a write given up on|s/val held = acc\.held\.union\(sentNow\.get\(e\.id\)\.givenUp\)/val held = acc.held/"
    "a writer counts a write it gave up on|s/    not\(given\.contains\(id\)\),\n    done' = done\.union/    done' = done.union/"
    "a new leader's blank goes first|s/back\.fold\(\n        prefix,/back.fold(\n        prefix.append({ id: 0, key: 0, term: term + 1 }),/; s/\)\.append\(\{ id: 0, key: 0, term: term \+ 1 \}\),/),/"
    "forgets a record of the blank's term|s/records\.get\(r\)\.get\(id\) < settledTerm/records.get(r).get(id) <= settledTerm/"
    "forgets a record before a blank commits|s/records\.get\(r\)\.get\(id\) < settledTerm/records.get(r).get(id) < term/"
  )
  check_mutants "$spec" n3 n5
fi

if runs simulate; then
  simulate "$spec" n3 n5

  # Witnesses: each state worth checking is reached at random.
  for main in n3 n5; do
    for witness in doneFast takenBack givenUpHeld; do
      step "simulation of $main reaches: not $witness"
      if quint run "${backend[@]}" --main "$main" --invariant "$witness" \
        --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
        echo "no run reached it"
        exit 1
      fi
    done
  done
fi

if runs verify; then
  step "model checking of n3: safety in every run of $depth steps"
  quint verify --main n3 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
