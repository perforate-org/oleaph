#!/usr/bin/env bash
# The checks of grants.qnt, who is told what as who may see it changes, and of
# edits.qnt, who changes what as who may change it does. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=grants.qnt

# Each witness of INSTANCE in SPEC, a state worth checking, is reached at
# random.
#
# Usage: reaches SPEC INSTANCE WITNESS...
reaches() {
  local spec="$1" instance="$2" witness
  shift 2
  for witness in "$@"; do
    step "simulation of $instance reaches: not $witness"
    if quint run "${backend[@]}" --main "$instance" --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
}

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of two"
  quint test "${backend[@]}" --main two "$spec"

  mutants=(
    "an answer by the grants that were known|s/if \(held == a.by\)/if (held == a.by or a.by != Set())/"
    "the grants as they are, not as of the moment|s/allowed.get\(a.moment\)/allowed.get(now)/"
    "the graph as it is, not as of the moment|s/found: written.get\(at\)/found: written.get(now)/"
    "a moment that is told by the grants of then|s/if \(held != current\)/if (false)/"
    "a moment that is told by the grants of now|s/val held = allowed.get\(a.moment\)/val held = if (isGiven) allowed.get(a.since) else allowed.get(a.moment)/"
    "a query asked again that keeps what it found|s/by: held, found: Never/by: held/"
  )
  check_mutants "$spec" two

  step "typecheck of the edits"
  quint typecheck edits.qnt

  step "scenarios of a pair"
  quint test "${backend[@]}" --main pair edits.qnt

  mutants=(
    "a change by grants that changed since|s/allowed.get\(now\) == held,/true,/"
    "a change of what changed since|s/changed.get\(now\) == ran.found,/true,/"
    "a request that does not look again whether it is done|s/kept.get\(now\).contains\(c.who\) == ran.isKept,/true,/; s/changed.get\(now\) == ran.found,/true,/"
    "a request done that is not kept|s/if \(isMade\) kept.setBy.*else kept/kept/"
    "a refusal by the grants that were known|s/else if \(held != ran.by\) Fresh/else if (not(ran.by.contains(c.who))) Refused/"
  )
  check_mutants edits.qnt pair
fi

if runs simulate; then
  simulate "$spec" two
  reaches "$spec" two toldNothing askedOnce toldTheNewest toldThePast
  simulate edits.qnt pair
  reaches edits.qnt pair nothingMade nobodyRefused nobodyRevoked
fi

if runs verify; then
  step "model checking of two: safety in every run of $depth steps"
  quint verify --main two --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  step "model checking of a pair: safety in every run of $depth steps"
  quint verify --main pair --invariant safety --max-steps "$depth" --verbosity 1 edits.qnt
fi
