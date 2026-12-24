#!/usr/bin/env bash
# The checks of ahead.qnt, calls of apps across shards that trust no
# coordinator. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=ahead.qnt
# Each call is prepared and decided once on each shard, so a long run shows
# no more than a short one.
steps=$((steps < 16 ? steps : 16))

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  for main in c2 r2 a2; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "a shard that takes the claim's word for its own count|s/val bears = claimed\(claim, s\) == counts.get\(s\)/val bears = true/"
    "a claim that leaves out a shard|s/val whole = claim.every/val whole = true/"
    "a proof of a part prepared for another claim|s/ and h.standing.claim == claim\)\)/))/"
    "a primary that speaks for a part of any claim|s/val alike = h.claim == claim/val alike = true/"
    "a write to a count a call holds|s/not\(isLocked\(s\)\),\n    counts.get\(s\) < Most/counts.get(s) < Most/"
    "a call on a count another holds|s/      s == Home or not\(isLocked\(s\)\),\n//"
    "a home that forgets what it took|s/    not\(taken.keys\(\).contains\(Asks.get\(c\)\)\),\n//"
    "a request two calls take at a time|s/    not\(Calls.exists\(o => Asks.get\(o\) == Asks.get\(c\)[^\n]*\n//"
    "a primary that commits without the home|s/Shards.exclude\(Set\(Primary\)\).forall/Counted.exclude(Set(Primary)).forall/"
    "a home that asks for what an aborted call would|s/asked' = if \(commits and s == Home\)/asked' = if (s == Home)/"
    "a home that asks for nothing|s/asked.setBy\(c, n => n \+ 1\)/asked/"
    "a home that notes no request it took|s/taken.put\(Asks.get\(c\), held.claim.a\)/taken/"
    "a home that prepares any answer|s/if \(s == Home\) isOwed\(c\) else/if (s == Home) true else/"
    "a home that runs any answer|s/    isOwed\(c\),\n//"
    "a shard that takes the word that the home prepared|s/else isHeard\(c, claim\)/else true/"
    "a shard shown that the home prepared another claim|s/    h.standing.locked,\n    h.standing.claim == claim,\n/    h.standing.locked,\n/"
  )
  check_mutants "$spec" c2 r2 a2
fi

if runs simulate; then
  simulate "$spec" c2 r2 a2

  # Witnesses: each state worth checking is reached at random.
  for witness in "c2 noneCommitted" "c2 noneSplit" "r2 noneTaken" "c2 noneAsked" \
    "a2 noneAnswered"; do
    read -r main witness <<< "$witness"
    step "simulation of $main reaches: not $witness"
    if quint run "${backend[@]}" --main "$main" --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  for main in c2 r2 a2; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
