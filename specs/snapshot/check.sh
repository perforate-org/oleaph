#!/usr/bin/env bash
# The checks of snapshot.qnt, reads of a past moment across shards. Run
# through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=snapshot.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  for instance in two halves; do
    step "scenarios of $instance"
    quint test "${backend[@]}" --main "$instance" "$spec"
  done

  mutants=(
    "a closed clock past a prepared part|s/closed\(s: str\): int = \{\n    val held = shards.get\(s\)\n/closed(s: str): int = {\n    val held = { ...shards.get(s), prepared: Map() }\n/"
    "a closed clock at the clock's moment|s/fold\(held.clock - 1,/fold(held.clock,/"
    "a commit at a part's moment|s/heard.get\(\(t, s\)\) \+ 1\)/heard.get((t, s)))/"
    "a commit at the primary's clock alone|s/val at = later\(present\(shards.get\(p\)\), past\)/val at = present(shards.get(p))/"
    "a late commit recorded as of when the shard is told|s/applying\(held, t, momentOf\(t\)\)/applying(held, t, held.clock)/"
    "a shard that stays behind a commit it is told of|s/clock: later\(present\(held\), at\)/clock: present(held)/"
    "a leader that forgets what it answered|s/int = later\(held.clock, held.answered \+ 1\)/int = held.clock/"
    "a command at the moment a leader answered|s/held.answered \+ 1\)/held.answered)/"
    "a leader that knows nothing of the one before|s/answered: held.ceiling \}/answered: 0 }/"
    "a half that knows nothing of what was answered|s/clock: present\(from\), //"
    "a leader that answers past a prepared part|s/least, t\) =>\n      if \(held.prepared.get\(t\) < least\) held.prepared.get\(t\) else least\)\n    later/least, _) => least)\n    later/"
    "a restore that leaves the parts it finds prepared|s/settled.fold\(end.by, \(_, t\) => t\)/end.by/"
    "a restore cut at a commit's moment, whatever the clock|s/select\(a => a.then <= asked\)/select(a => a.at < asked)/"
  )
  check_mutants "$spec" two halves
fi

if runs simulate; then
  simulate "$spec" two halves

  # Witnesses: each state worth checking is reached at random.
  for witness in sawALateCommit sawThePast settledAPart answeredAhead; do
    step "simulation of two reaches: not $witness"
    if quint run "${backend[@]}" --main two --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done

  step "simulation of halves reaches: not startedBelowTheCeiling"
  if quint run "${backend[@]}" --main halves --invariant startedBelowTheCeiling \
    --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
    echo "no run reached it"
    exit 1
  fi
fi

if runs verify; then
  for instance in two halves; do
    step "model checking of $instance: safety in every run of $depth steps"
    quint verify --main "$instance" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
