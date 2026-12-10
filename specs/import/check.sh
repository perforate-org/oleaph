#!/usr/bin/env bash
# The checks of import.qnt, the imports into a BFT shard. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=import.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a sealed import of each landing, one a lock
  # stops, one its deadline drops, a split that waits for one, an opening
  # a feed lets in, and ready imports, settled either way, followed as
  # their primary decided, or aborted by the primary past the deadline.
  step "scenarios of s2k3"
  quint test "${backend[@]}" --main s2k3 "$spec"

  mutants=(
    "another's step|s/imports.keys\(\).contains\(id\) and imports.get\(id\).owner == s/imports.keys().contains(id)/"
    "a seal before every parcel|s/if \(p.staged.size\(\) \+ held.size\(\) < p.manifest.length\(\)\) \"missing\"\n      else //"
    "parcels out of order|s/else if \(not\(ascending\(p.manifest\)\)\) \"unordered\"\n      //"
    "a fresh import over keys|s/p.landing == \"fresh\" and before != Set\(\)/false/"
    "a replace that keeps the rest|s/if \(p.landing == \"fresh\"\) Set\(\) else before.exclude\(written\)/Set()/"
    "a patch that takes a parcel it does not hold|s/q.forall\(k => kv.keys\(\).contains\(k\) and kv.get\(k\) == s\)/true/"
    "a stray key|s/else if \(not\(p.manifest\[place\].forall\(k => within\(k, p.lo, p.hi\)\)\)\) refuse\(\"stray\"\)\n      //"
    "past the bound|s/ > Most\) refuse/ > Most + 1) refuse/"
    "a seal through a lock|s/else if \(l.touched.exists\(k => held\(k\)\)\) all/else if (false) all/"
    "an opening past its deadline|s/ or deadline <= clock\)/)/"
    "a deadline that never drops|s/else imports.get\(id\).deadline >= now\)/else true)/"
    "a ready import its deadline drops|s/if \(imports.get\(id\).joined\) not\(imports.get\(id\).primary and imports.get\(id\).decidedBy < now\) else/if (false) true else/"
    "a primary that holds past the deadline|s/not\(imports.get\(id\).primary and imports.get\(id\).decidedBy < now\)/true/"
    "a follower its primary's deadline drops|s/not\(imports.get\(id\).primary and /not(/"
    "a follow at the primary|s/else if \(imports.get\(id\).primary\) refuse\(\"primary\"\)\n    //"
    "a write through a ready span|s/locked.contains\(k\) or joined.exists/locked.contains(k) or false and joined.exists/"
    "a seal of a ready import|s/(action seal\(s: str, id: int\): bool =\n.*\n)    else if \(imports.get\(id\).joined\) refuse\(\"joined\"\)\n/\$1/"
    "a ready over what another ready writes|s/or joined.exists\(j => imports.get\(j\).touched.exists\(k => span.contains\(k\)\)\)/or false/"
    "a ready past a lock in its span|s/or span.exists\(k => locked.contains\(k\)\)/or false/"
    "an abort that writes|s/kv' = if \(commit\)\n/kv' = if (true)\n/"
    "an unfeed that keeps the feed|s/feeds' = feeds.keys\(\).exclude\(Set\(s\)\).mapBy\(t => feeds.get\(t\)\),/feeds' = feeds,/"
    "an unfed opening|s/else if \(not\(fed\(s, lo, hi\)\)\) refuse\(\"unfed\"\)\n    //"
    "a feed of part of the span|s/feeds.get\(s\).lo <= lo and hi <= feeds.get\(s\).hi/feeds.get(s).lo <= lo/"
    "an unfed ask|s/if \(not\(fed\(s, lo, hi\)\)\) refuse\(\"unfed\"\)\n    else if \(not\(lo <= at/if (not(lo <= at/"
    "an ask into keys|s/else if \(present\(lo, hi\) != Set\(\)\) refuse\(\"occupied\"\)\n    //"
    "an ask at the shard's start|s/ and 1 < at and at <= shardHi\)\) refuse/ and at <= shardHi)) refuse/"
    "a split while importing|s/else if \(imports.keys\(\) != Set\(\)\) refuse\(\"importing\"\)\n    //"
  )
  check_mutants "$spec" s2k3
fi

if runs simulate; then
  simulate "$spec" s2k3
fi

if runs verify; then
  step "model checking of s2k3: safety in every run of $depth steps"
  quint verify --main s2k3 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
