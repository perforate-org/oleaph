#!/usr/bin/env bash
# The checks of payments.qnt, spread.qnt, ledger.qnt and apart.qnt, the keys held for a call that
# awaits the answer to a payment: on one shard, on several, on a Byzantine fault tolerant one, and
# on several of those.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=payments.qnt
spread=spread.qnt
ledger=ledger.qnt
apart=apart.qnt

if runs mutants; then
  # The scenarios leave next to nothing to chance.
  scenario_samples=20
  step "typecheck"
  quint typecheck "$spec"
  quint typecheck "$spread"
  quint typecheck "$ledger"
  quint typecheck "$apart"

  for main in claims crossed troubled unclaimed; do
    step "scenarios of $main"
    quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$main" "$spec"
  done

  mutants=(
    "nobody waits|s/val inTheWay = before\(call\).filter\(other => not\(passes\(call, other\)\)\)/val inTheWay: Set[str] = Set()/"
    "one that reads alone waits|s/holds\(call\) or wants.writes == Set\(\)/holds(call)/"
    "a write of what was read does not wait|s/has.reads.union\(has.writes\)/has.writes/"
    "the payment goes before what is on its way|s/others.intersect\(flying\) == Set\(\)/true/"
    "one that holds waits for one that waits|s/def passes\(call: str, other: str\): bool = .*/def passes(call: str, other: str): bool = false/"
    "one that holds waits to write|s/val atLast = .*/val atLast = not(pays(call)) and wants.writes == Set()/"
  )
  check_mutants "$spec" claims crossed troubled unclaimed

  for main in trips turned; do
    step "scenarios of $main"
    quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$main" "$spread"
  done

  mutants=(
    "one keeps half as it waits|s/held' = if \(hasPaid\(call\)\) held else held.set\(call, Nothing\),/held' = held,/"
    "none yields|s/others.exists\(other => other < call\)/false/"
    "all yield|s/others.exists\(other => other < call\)/true/"
    "a payment goes before all keys stand|s/stage.get\(call\) == Asking\(shardsOf\(touches\(call\)\)\)/stage.get(call) != Done and stage.get(call) != Paying/"
    "a key that is to change stands|s/Set\(-1, call\).contains\(locks.get\(key\)\)/true/"
    "a key that changed stands|s/saw.get\(call\).get\(key\) == store.get\(key\),/true,/"
    "a shard prepares what another holds|s/val others = if \(hasPaid\(call\)\) Set\(\) else inTheWay\(call, shard\)/val others: Set[int] = Set()/"
  )
  check_mutants "$spread" trips turned

  for main in kept opposed heedless; do
    step "scenarios of $main"
    quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$main" "$ledger"
  done

  mutants=(
    "nobody waits|s/before\(call\).forall\(other => passes\(call, other\)\)/true/"
    "one that reads alone waits|s/holds\(call\) or touches\(call\).writes == Set\(\)/holds(call)/"
    "one that holds waits for one that waits|s/def passes\(call: str, other: str\): bool = .*/def passes(call: str, other: str): bool = false/"
    "one may lie|s/size\(\) > faults/size() >= faults/"
    "nothing is let go|s/held' = held.set\(call, Nothing\)/held' = held/"
  )
  check_mutants "$ledger" kept opposed heedless

  for main in booked entwined; do
    step "scenarios of $main"
    quint test "${backend[@]}" --max-samples "$scenario_samples" --main "$main" "$apart"
  done

  mutants=(
    "a shard takes a claim that is wrong about its own keys|s/own.forall\(key => claim.saw.get\(key\) == store.get\(key\)\)/true/"
    "a shard prepares what another holds|s/not\(isHeld\(txn, shard, claim\)\),/true,/"
    "a payment goes before all hold their part|s/      isWhole\(txn\),\n      not\(claim.answered\)/      isPrepared(txn, homeOf(txn)),\n      not(claim.answered)/"
    "the home takes an answer made up|s/    claim.answered == isAnswered\(txn._1, claim\),//"
    "the home lets go at once|s/payments.get\(txn._1\) == 0 or late.contains\(txn._1\),/true,/"
    "a shard lets go as the home goes on|s/one.standing.stage == Committed or one.standing.stage == Aborted/one.standing.stage != Prepared or one.standing.claim != claim/"
    "an earlier claim takes the place of a later|s/claim.turn > before.claim.turn,/true,/"
  )
  check_mutants "$apart" booked entwined
fi

if runs simulate; then
  simulate "$spec" claims crossed troubled unclaimed
  simulate "$spread" trips turned shaken
  simulate "$ledger" kept opposed heedless
  simulate "$apart" booked entwined

  # Witnesses: each state worth checking is reached at random.
  for witnessed in "$spec claims allDone" "$spec crossed oneGoesOn" \
    "$spec troubled onePaysForNothing" "$spec unclaimed onePaysForNothing" \
    "$spread trips allDone" "$spread turned oneGoesOn" "$spread shaken onePaysForNothing" \
    "$ledger kept allDone" "$ledger kept oneLies" "$ledger opposed oneGoesOn" \
    "$ledger heedless onePaysForNothing" "$apart booked noneDone" "$apart entwined allDone" \
    "$apart entwined nonePaysAgain"; do
    read -r model main witness <<< "$witnessed"
    step "simulation of $main reaches: not $witness"
    if quint run "${backend[@]}" --main "$main" --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$model" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of claims: safety in every run of $depth steps"
  quint verify --main claims --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
