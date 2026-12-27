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
  # checking are reachable: a neighbour that used up its share, or what was
  # paid for it, a namespace on its way, back where it was, on a shard of its
  # own, and erased.
  step "scenarios"
  quint test "${backend[@]}" --main s2n3 "$spec"

  mutants=(
    "anyone writes|s/else if \(h.tenants.get\(number\).owner != w.by\) h\n    //"
    "a claim taken for a signature|s/w.signer == w.by,\n//"
    "a write put in another namespace|s/w.number == number,\n//"
    "a write signed for another shard|s/w.shard == s,\n//"
    "a write taken twice|s/else if \(h.receipts.contains\(id\)\) h\n    //"
    "receipts leave with the namespace|s/given: h.given.put\(n, errand.serial\) \}\)/given: h.given.put(n, errand.serial), receipts: Set() })/"
    "a forged write charged|s/\(genuine\(w, s, number\)\)\) h/(genuine(w, s, number))) charged(h, number)/"
    "no limit past the share|s/else if \(h.tenants.get\(number\).left == 0 and h.spare == 0\) h\n    //"
    "written to without pay|s/else if \(not\(affords\(h.tenants.get\(number\), w.key\)\)\) h\n    //"
    "nothing kept aside|s/union\(Set\(key\)\)\) \* Keep\n/union(Set(key))) * 0\n/"
    "too little kept for a new key|s/weight\(tenant.data.keys\(\).union\(Set\(key\)\)\)/weight(tenant.data.keys())/"
    "an empty one held for nothing|s/held.size\(\) \+ Frame/held.size()/"
    "a deposit added to those before|s/\{ ...t, paid: sum \}/{ ...t, paid: t.paid + sum }/"
    "an old deposit taken for the last|s/sum > h.tenants.get\(number\).paid,\n//"
    "paid after it ended|s/h.tenants.get\(number\).standing != \"ended\",\n//"
    "ended while something is left|s/      owes\(t\),\n//"
    "ended before the grace is over|s/ends implies t.waited >= Grace,\n//"
    "ended at once|s/val ends = t.standing == \"owing\"/val ends = true/"
    "owing still once it is paid for|s/if \(owes\(after\)\) after else \{ ...after, standing: \"good\", waited: 0, broke: 0 \}/{ ...after, broke: if (owes(after)) after.broke else 0 }/"
    "good again though it owes|s/if \(owes\(after\)\) after else \{ ...after, standing/{ ...after, standing/"
    "erased though it did not end|s/over.ended.contains\(\{ shard: directory.get\(number\).shard, number: number \}\),\n//"
    "the allowance used first|s/if \(tenant.left > 0\)/if (h.spare == 0)/"
    "any copy of the namespace lands|s/h.expected.get\(number\) == serial,\n      shards/shards/"
    "two moves at once|s/entry.stage == \"open\",\n      Commons.contains\(entry.shard\),/Commons.contains(entry.shard),/"
    "erased while it moves|s/entry.stage == \"open\",\n      directory' = directory.set\(number, \{\n        ...entry, stage: \"erasing\"/directory' = directory.set(number, {\n        ...entry, stage: \"erasing\"/"
    "moved on while the giver keeps it|s/taker != entry.shard,\n      entry.behind == Nowhere,/taker != entry.shard,/"
    "carved out while the giver keeps it|s/Commons.contains\(entry.shard\),\n      entry.behind == Nowhere,/Commons.contains(entry.shard),/"
    "arrived by an earlier move|s/p.number == number,\n        p.since == entry.serial,/p.number == number,/"
    "arrived without a proof|s/shown.exists\(p => and \{/shown.forall(p => or { true,/"
    "the giver keeps it for good|s/given: without\(h.given, n\)/given: h.given/"
    "the giver erases it at once|s/tenants: rest, given: h.given.put\(n, errand.serial\)/tenants: rest/"
    "cleared before the giver erased it|s/shards.get\(entry.behind.shard\).ran > entry.behind.place,\n//"
    "gone while the giver keeps it|s/entry.stage == \"erasing\",\n      entry.behind == Nowhere,/entry.stage == \"erasing\",/"
    "gone before it is erased|s/shards.get\(entry.shard\).ran > entry.place,\n//"
    "a namespace moved to another's own shard|s/Commons.contains\(taker\),\n//"
    "a name given twice|s/directory.keys\(\).forall\(n => directory.get\(n\).name == name implies directory.get\(n\).stage == \"gone\"\),\n//"
    "a number given twice|s/val number = directory.keys\(\).size\(\) \+ 1/val number = directory.keys().filter(n => directory.get(n).stage != \"gone\").size() + 1/"
  )
  check_mutants "$spec" s2n3
fi

if runs simulate; then
  simulate "$spec" s2n3
  # The runs above say little unless they reach these.
  for witness in noneReturned noneFollowed noneCrowded noneBroke; do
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
