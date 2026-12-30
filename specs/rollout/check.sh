#!/usr/bin/env bash
# The checks of rollout.qnt, a new version of an app that some people get
# first, and of ledgers.qnt, the same where each shard decides for itself.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=rollout.qnt
ledgers=ledgers.qnt
# A scenario leaves nothing to chance, so each run of one is the same.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main two "$spec"

  mutants=(
    "the version that the node of the call knew|s/picks\(here, c.person\)/picks(c.saw, c.person)/"
    "records older than what the shard has|s/if \(found.stamp > had.stamp\) found else had/found/"
    "the same people first each time|s/\(person \+ turn\) % PEOPLE/(person + 1) % PEOPLE/"
    "a person gets a new number at each stage|s/numberOf\(person, c.turn\) </numberOf(person, c.turn + c.stage) </"
    "a decision about another candidate|s/(\| Onward\(o\) => all \{\s+)o.turn == c.turn, /\$1/"
    "a decision about another stage|s/(\| Onward\(o\) => all \{\s+o.turn == c.turn, )o.stage == c.stage, /\$1/"
    "a decision from before a person held it|s/o.stage == c.stage, not\(c.held\),/o.stage == c.stage,/"
    "a wish for the next stage given twice|s/(\| Next\(o\) => all \{\s+o.turn == c.turn, )o.stage == c.stage,/\$1/"
    "a wish to stop another candidate|s/(\| Abort\(turn\) => all \{\s+)turn == c.turn,/\$1/"
    "a shard that said nothing overlooked|s/Shards.forall\(s => told/Shards.exists(s => told/"
    "what a shard said of an earlier stage|s/told.get\(s\) == \{ turn: c.turn, stage: c.stage \}/told.get(s).turn == c.turn/"
    "what a shard said of an earlier candidate|s/told.get\(s\) == \{ turn: c.turn, stage: c.stage \}/told.get(s).stage == c.stage/"
    "what a shard said earlier and is heard of later|s/or had.stage < say.stage/or had.stage != say.stage/"
  )
  check_mutants "$spec" two

  step "typecheck of ledgers"
  quint typecheck "$ledgers"

  step "scenarios of ledgers"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main four "$ledgers"

  mutants=(
    "one member is enough|s/said.size\(\) > FAULTS/said.size() >= FAULTS/"
    "a step before its time is over|s/          u.ripe, not\(u.held\), enough/          not(u.held), enough/"
    "a step while a controller holds it|s/u.ripe, not\(u.held\), enough/u.ripe, enough/"
    "what was said of an earlier step|s/u.step == step \| _ => false/true | _ => false/"
    "a shard that has yet to begin overlooked|s/(reached\(ledger: Ledger, id: Id, step: int\): bool = or \{\s+wentOnFrom\(ledger, id\),\s+and \{\s+)ledger.last == id,/\$1ledger.last == id or ledger.phase == Never,/; s/Never => false/Never => true/"
    "a shard at an earlier step overlooked|s/u.step >= step/true/"
    "another rollout of the same turn taken for this one|s/ledger.last == id,/ledger.last.turn == id.turn,/"
    "one that everybody has stays though another shard stopped it|s/isUnderway\(here\) or here.phase == Through,\s+becomes/isUnderway(here), becomes/"
    "the version of before in place of one chosen since|s/ledger.phase == Through and ledger.live == ledger.last.body/ledger.phase == Through/"
    "that it fails counts once everybody has it|s/isUnderway\(here\),(\s+becomes\(word.shard, \{ ...here, failing)/isUnderway(here) or here.phase == Through,\$1/"
    "a plan begun again|s/id.turn > here.last.turn/id.turn >= here.last.turn/"
    "a wish for the next step given twice|s/u.step == o.step, becomes/becomes/"
    "one is everywhere though another shard has yet to give it to everybody|s/gaveToAll\(l, here.last\)(\)\),\s+say)/l.last == here.last\$1/"
    "one member is enough to say that it is everywhere|s/enough\(here.everywhere\)/here.everywhere != Set()/"
    "one that is everywhere goes back|s/isUnderway\(here\) or here.phase == Through,(\s+becomes\(word.shard, \{ ...here, elsewhere)/here.phase != Stopped,\$1/"
    "the next one says nothing of this one|s/leftIt\(ledger, id\) or \(ledger.last/(ledger.last/"
    "the next one always gives this one up|s/isPast\(ledger, id\) and ledger.last.base != id.body/isPast(ledger, id)/"
    "the next one never gives this one up|s/isPast\(ledger, id\) and ledger.last.base == id.body/isPast(ledger, id)/"
    "the next one begins from whatever a shard has|s/id.base == here.live or turnsTo\(here, id.base\),//; s/live: id.base, last: id/last: id/"
    "the next one takes back what a controller chose since|s/id.base == here.live or turnsTo\(here, id.base\),//"
    "the next one begins from before the new format|s/(base == ledger.last.base\s+)\| _ => false/\$1| Everywhere => base == ledger.last.base | _ => false/"
  )
  check_mutants "$ledgers" four
fi

if runs simulate; then
  simulate "$spec" two

  step "simulation of two, few dawdling: safety"
  quint run "${backend[@]}" --main two --step hurry --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$spec"

  # Witnesses: each state worth checking is reached at random.
  for reached in hurry:neverThrough step:neverStopped step:neverLate; do
    step "simulation reaches: not ${reached#*:}"
    if quint run "${backend[@]}" --main two --step "${reached%%:*}" --invariant "${reached#*:}" \
      --max-samples 50000 --max-steps 50 "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done

  simulate "$ledgers" four

  step "simulation of four, few dawdling: safety"
  quint run "${backend[@]}" --main four --step hurry --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$ledgers"

  # That one goes back after everybody had it is a scenario: too rare here.
  for reached in calm:neverThrough calm:neverEverywhere hurry:neverStopped; do
    step "simulation of ledgers reaches: not ${reached#*:}"
    if quint run "${backend[@]}" --main four --step "${reached%%:*}" --invariant "${reached#*:}" \
      --max-samples 50000 --max-steps 60 "$ledgers" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main two --invariant safety --max-steps "$depth" --verbosity 1 "$spec"

  step "model checking of ledgers: safety in every run of $depth steps"
  quint verify --main four --invariant safety --max-steps "$depth" --verbosity 1 "$ledgers"
fi
