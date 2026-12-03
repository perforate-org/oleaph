#!/usr/bin/env bash
# The checks of import.qnt, the imports into a BFT shard. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=import.qnt

if runs run; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a sealed import of each landing, one a lock
  # stops, one its deadline drops, a split that waits for one, and an
  # opening a feed lets in.
  step "scenarios of s2k3"
  quint test "${backend[@]}" --main s2k3 "$spec"

  mutants=(
    "another's step|s/imports.keys\(\).contains\(id\) and imports.get\(id\).owner == s/imports.keys().contains(id)/"
    "a seal before every parcel|s/if \(p.staged.size\(\) \+ held.size\(\) < p.manifest.length\(\)\) refuse\(\"missing\"\)\n      else //"
    "parcels out of order|s/else if \(not\(ascending\(p.manifest\)\)\) refuse\(\"unordered\"\)\n      //"
    "a fresh import over keys|s/p.landing == \"fresh\" and before != Set\(\)/false/"
    "a replace that keeps the rest|s/if \(p.landing == \"fresh\"\) Set\(\) else before.exclude\(written\)/Set()/"
    "a patch that takes a parcel it does not hold|s/q.forall\(k => kv.keys\(\).contains\(k\) and kv.get\(k\) == s\)/true/"
    "a stray key|s/else if \(not\(p.manifest\[place\].forall\(k => within\(k, p.lo, p.hi\)\)\)\) refuse\(\"stray\"\)\n      //"
    "past the bound|s/ > Most\) refuse/ > Most + 1) refuse/"
    "a seal through a lock|s/staged.union\(removed\).exists\(k => locked.contains\(k\)\)/false/"
    "an opening past its deadline|s/ or deadline <= clock\)/)/"
    "a deadline that never drops|s/filter\(id => imports.get\(id\).deadline >= now\)/filter(id => true)/"
    "an unfed opening|s/else if \(not\(fed\(s, lo, hi\)\)\) refuse\(\"unfed\"\)\n    //"
    "a feed of part of the span|s/feeds.get\(s\).lo <= lo and hi <= feeds.get\(s\).hi/feeds.get(s).lo <= lo/"
    "an unfed ask|s/if \(not\(fed\(s, lo, hi\)\)\) refuse\(\"unfed\"\)\n    else if \(not\(lo <= at/if (not(lo <= at/"
    "an ask into keys|s/else if \(present\(lo, hi\) != Set\(\)\) refuse\(\"occupied\"\)\n    //"
    "an ask at the shard's start|s/ and 1 < at and at <= shardHi\)\) refuse/ and at <= shardHi)) refuse/"
    "a split while importing|s/else if \(imports.keys\(\) != Set\(\)\) refuse\(\"importing\"\)\n    //"
  )
  check_mutants "$spec" s2k3

  simulate "$spec" s2k3
fi

if runs verify; then
  step "model checking of s2k3: safety in every run of $depth steps"
  quint verify --main s2k3 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
