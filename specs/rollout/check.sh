#!/usr/bin/env bash
# The checks of rollout.qnt, a new version of an app that some people get
# first. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=rollout.qnt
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
    "a node that said nothing overlooked|s/Nodes.forall\(n => told/Nodes.exists(n => told/"
    "what a node said of an earlier stage|s/told.get\(n\) == \{ turn: c.turn, stage: c.stage \}/told.get(n).turn == c.turn/"
    "a stage that a shard does not have yet|s/(action tell\(n: str\): bool = all \{\s+record.rollout != Still,\s+)Shards.forall/\$1Shards.exists/"
    "a new leader that takes the word of the last|s/told' = Nodes.mapBy\(_ => \{ turn: 0, stage: 0 \}\),\n    recordsSame/told' = told,\n    recordsSame/"
  )
  check_mutants "$spec" two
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
fi

if runs verify; then
  step "model checking: safety in every run of $depth steps"
  quint verify --main two --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
