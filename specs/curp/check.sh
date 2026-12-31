#!/usr/bin/env bash
# The checks of curp.qnt, the fast path of a CFT shard: a write done in one
# round trip once the leader appended it and a superquorum recorded it; and of
# replicas.qnt, which has the log and the disk of each replica.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=curp.qnt
replicas=replicas.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a write done on the fast path before the log
  # commits it, one a new leader takes back, one short of the
  # superquorum, clashes turned down, a write given up on that a new
  # leader takes back after a later one, records of earlier terms
  # forgotten once a new leader's blank entry commits, and a write the
  # leader dropped.
  for main in n3 n5; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "a superquorum of a quorum|s/pure val Superquorum: int = Faults \+ \(Faults \+ 1\) \/ 2 \+ 1/pure val Superquorum: int = Faults + 1/"
    "takes back a write one record short|s/pure val Recovered: int = \(Faults \+ 1\) \/ 2 \+ 1/pure val Recovered: int = (Faults + 1) \/ 2/"
    "a witness records a clash|s/    not\(clashes\(id, records\.get\(r\)\.keys\(\)\)\),\n//"
    "forgets a record before the commit|s/    committed\.union\(dropped\)\.contains\(id\),\n    records' = records\.setBy\(r/    records' = records.setBy(r/"
    "takes back what the log holds|s/ and not\(ids\(kept\)\.contains\(id\)\)//"
    "a read does not wait for the commit|s/    not\(pending\(k\)\),\n//"
    "counts records of any term|s/recordedIn\(id, fast\.get\(id\)\) >= Superquorum/holders(Replicas, id) >= Superquorum/"
    "a vote does not move a replica on|s/if \(quorum\.contains\(r\)\) term \+ 1 else seen\.get\(r\)/seen.get(r)/"
    "the state applies a write given up on|s/val held = acc\.held\.union\(sentNow\.get\(e\.id\)\.givenUp\)/val held = acc.held/"
    "a writer counts a write it gave up on|s/    not\(given\.contains\(id\)\),\n    done' = done\.union/    done' = done.union/"
    "a new leader's blank goes first|s/back\.fold\(\n        prefix,/back.fold(\n        prefix.append({ id: 0, key: 0, term: term + 1 }),/; s/\)\.append\(\{ id: 0, key: 0, term: term \+ 1 \}\),/),/"
    "forgets a record of the blank's term|s/records\.get\(r\)\.get\(id\) < settledTerm/records.get(r).get(id) <= settledTerm/"
    "forgets a record before a blank commits|s/records\.get\(r\)\.get\(id\) < settledTerm/records.get(r).get(id) < term/"
    "the state applies a dropped write|s/else if \(e\.id < 0\) acc\.with\(\"held\", acc\.held\.union\(Set\(-e\.id\)\)\)/else if (e.id < 0) acc/"
    "the leader accepts a write it dropped|s/    not\(ids\(log\)\.contains\(id\)\),\n    not\(drops\(log\)\.contains\(id\)\),\n    log\.length\(\) < MaxLog,\n    log' = log\.append\(\{ id: id/    not(ids(log).contains(id)),\n    log.length() < MaxLog,\n    log' = log.append({ id: id/"
    "counts a write done the state does not apply|s/\n                or appliedOf\(log\.slice\(0, commit \+ 1\), sent\)\.length\(\) == applied\.length\(\)\) done/) done/"
    "forgets a record before the drop commits|s/committed\.union\(dropped\)\.contains\(id\)/committed.union(drops(log)).contains(id)/"
    "drops a write the log holds|s/    not\(ids\(log\)\.contains\(id\)\),\n    not\(drops\(log\)\.contains\(id\)\),\n    log\.length\(\) < MaxLog,\n    log' = log\.append\(\{ id: -id/    not(drops(log).contains(id)),\n    log.length() < MaxLog,\n    log' = log.append({ id: -id/"
  )
  check_mutants "$spec" n3 n5

  # Its scenarios leave next to nothing to chance.
  scenario_samples=20
  quint typecheck "$replicas"
  for main in r3 r4 r5; do
    step "scenarios of $main"
    quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$main" "$replicas"
  done
  mutants=(
    "counts a note of a life the leader does not know of|s/told\.contains\(\{ id: id, by: u, term: o\.term, life: o\.knows\.get\(u\) \}\)/told.exists(n => n.id == id and n.by == u and n.term == o.term)/"
    "a superquorum as of the odd number before|s/pure val Superquorum: int = \(Size \+ Size \/ 2\) \/ 2 \+ 1/pure val Superquorum: int = (Size - 1) \/ 2 + ((Size - 1) \/ 2 + 1) \/ 2 + 1/"
    "a leader answers before it committed anything|s/      s\.began == s\.term,\n//"
    "a replica that lost its disk is one of a quorum|s/if \(well == group\) 2 \* group/if (group != Replicas) 2 * group/"
    "a replica is well as soon as it takes a log|s/sick: t\.sick and not\(known\)/sick: false/"
    "takes back nothing|s/    val back = noted\.exclude\(ids\(s\.log\)\)\.filter/    val back = noted.exclude(noted).filter/"
    "takes back what anyone noted|s/size\(\) >= Recovered\)/size() >= 1)/"
  )
  check_mutants "$replicas" r3 r4 r5
fi

if runs simulate; then
  simulate "$spec" n3 n5
  simulate "$replicas" r3 r4 r5

  # Witnesses: each state worth checking is reached.
  witnesses=(
    "n3 doneFast 0x1c2e97527a32"
    "n3 takenBack 0xb94ccf84cacb6"
    "n3 givenUpHeld 0x1b7506b8251751"
    "n3 droppedRecorded 0x185194da8a29a8"
    "n5 doneFast 0x165e11b6139341"
    "n5 takenBack 0x4d5ec877914c8"
    "n5 givenUpHeld 0x64851a5018f0e"
    "n5 droppedRecorded 0x4dddf93372711"
  )
  for witnessed in "${witnesses[@]}"; do
    read -r main witness seed <<< "$witnessed"
    step "simulation of $main reaches: not $witness"
    reaches "$witness" "$seed" "$((samples * 3))" --main "$main" --max-steps "$steps" "$spec"
  done
fi

if runs verify; then
  step "model checking of n3: safety in every run of $depth steps"
  quint verify --main n3 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
