#!/usr/bin/env bash
# The checks of tenants.qnt, many namespaces on one shard. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=tenants.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a neighbour that used up its share, a namespace
  # on its way, back where it was, on a shard of its own, and erased.
  step "scenarios"
  quint test "${backend[@]}" --main s2n3 "$spec"

  mutants=(
    "anyone writes|s/else if \(h.tenants.get\(number\).owner != w.by\) h\n    //"
    "a claim taken for a signature|s/w.signer == w.by,\n//"
    "a write put in another namespace|s/w.number == number,\n//"
    "a write signed for another shard|s/w.shard == s,\n//"
    "a write taken twice|s/else if \(h.receipts.contains\(id\)\) h\n    //"
    "receipts leave with the namespace|s/tenants: rest, answers: answered \}\),\n        copies/tenants: rest, answers: answered, receipts: Set() }),\n        copies/"
    "a forged write charged|s/\(genuine\(w, s, number\)\)\) h/(genuine(w, s, number))) charged(h, number)/"
    "no limit past the share|s/else if \(h.tenants.get\(number\).left == 0 and h.spare == 0\) h\n    //"
    "the allowance used first|s/if \(tenant.left > 0\)/if (h.spare == 0)/"
    "any copy of the namespace lands|s/h.expected.get\(number\)._1 == serial,\n      shards/shards/"
    "an errand run before the namespace arrived|s/not\(h.expected.keys\(\).contains\(n\)\),\n//"
    "two moves at once|s/entry.stage == \"open\",\n      Commons.contains\(entry.shard\),/Commons.contains(entry.shard),/"
    "erased while it moves|s/entry.stage == \"open\",\n      directory' = directory.set\(number, \{ ...entry, stage: \"erasing\"/directory' = directory.set(number, { ...entry, stage: \"erasing\"/"
    "gone while a copy is left|s/copies.keys\(\).forall\(serial => copies.get\(serial\).number != number\),\n//"
    "a copy dropped before it landed|s/not\(h.expected.keys\(\).contains\(number\) and h.expected.get\(number\)._1 == serial\),\n//"
    "a copy dropped before it was expected|s/asks\[i\].serial == serial,\n        i < h.ran,/asks[i].serial == serial,/"
    "a namespace moved to another's own shard|s/Commons.contains\(taker\),\n//"
    "a name given twice|s/directory.keys\(\).forall\(n => directory.get\(n\).name == name implies directory.get\(n\).stage == \"gone\"\),\n//"
    "a number given twice|s/val number = directory.keys\(\).size\(\) \+ 1/val number = directory.keys().filter(n => directory.get(n).stage != \"gone\").size() + 1/"
  )
  check_mutants "$spec" s2n3
fi

if runs simulate; then
  simulate "$spec" s2n3
  # The runs above say little unless they reach these.
  for witness in noneReturned noneFollowed noneCrowded; do
    step "simulation of s2n3 reaches: not $witness"
    if quint run "${backend[@]}" --main s2n3 --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reaches it"
      exit 1
    fi
    echo "reached"
  done
fi

if runs verify; then
  step "model checking of s2n3: safety in every run of $depth steps"
  quint verify --main s2n3 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
