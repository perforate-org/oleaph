#!/usr/bin/env bash
# The checks of tenants.qnt, many spaces on one shard. Run through
# specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=tenants.qnt
# Each takes minutes: CI gives it a job of its own (specs/parts.sh).
own_jobs="mutants"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a neighbour that used up its share, or what was
  # paid for it, a space on its way, back where it was, on a shard it
  # has to itself, brought back, and erased.
  step "scenarios"
  quint test "${backend[@]}" --main s2n3 "$spec"

  mutants=(
    "anyone writes|s/else if \(h.tenants.get\(number\).owner != w.by\) h\n    //"
    "a claim taken for a signature|s/w.signer == w.by,\n//"
    "a write put in another space|s/w.number == number,\n//"
    "a write signed for another shard|s/w.shard == s,\n//"
    "a write taken twice|s/else if \(h.receipts.contains\(id\)\) h\n    //"
    "receipts leave with the space|s/given: h.given.put\(n, errand.serial\) \}\)/given: h.given.put(n, errand.serial), receipts: Set() })/"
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
    "any copy of the space lands|s/h.expected.get\(number\) == serial,\n      shards/shards/"
    "two moves at once|s/entry.stage == \"open\",\n      not\(isKept/not(isKept/"
    "erased while it moves|s/entry.stage == \"open\",\n      directory' = directory.set\(number, \{\n        ...entry, stage: \"erasing\"/directory' = directory.set(number, {\n        ...entry, stage: \"erasing\"/"
    "moved on while the giver keeps it|s/taker != entry.shard,\n      entry.behind == Nowhere,/taker != entry.shard,/"
    "reserved elsewhere while the giver keeps it|s/moves < MostMoves,\n        entry.behind == Nowhere,/moves < MostMoves,/"
    "reserved elsewhere while it moves|s/entry.stage == \"open\",\n      not\(isOthers/not(isOthers/"
    "reserved where others are|s/not\(isOthers\(s, number\)\),\n//"
    "reserved where others are to be|s/directory.get\(n\).shard == s or \(directory.get\(n\).stage == \"moving\" and directory.get\(n\).to == s\),/directory.get(n).shard == s,/"
    "opened on another's own shard|s/not\(reserved.keys\(\).contains\(s\)\),\n//"
    "arrived by an earlier move|s/p.number == number,\n        p.since == entry.serial,/p.number == number,/"
    "arrived without a proof|s/shown.exists\(p => and \{/shown.forall(p => or { true,/"
    "the giver keeps it for good|s/given: without\(h.given, n\)/given: h.given/"
    "the giver erases it at once|s/tenants: rest, given: h.given.put\(n, errand.serial\)/tenants: rest/"
    "cleared before the giver erased it|s/shards.get\(entry.behind.shard\).ran > entry.behind.place,\n//"
    "gone while the giver keeps it|s/entry.stage == \"erasing\",\n      entry.behind == Nowhere,/entry.stage == \"erasing\",/"
    "gone before it is erased|s/shards.get\(entry.shard\).ran > entry.place,\n//"
    "a space moved to another's own shard|s/not\(isKept\(taker, number\)\),\n//"
    "a name given twice|s/directory.keys\(\).forall\(n => directory.get\(n\).name == name implies directory.get\(n\).stage == \"gone\"\),\n//"
    "a number given twice|s/val number = directory.keys\(\).size\(\) \+ 1/val number = directory.keys().filter(n => directory.get(n).stage != \"gone\").size() + 1/"
    "gives way before all came|s/record.came.contains\(\{ shard: entry.to, number: number, serial: entry.serial \}\),\n//"
    "comes back as it is|s/\{ ...tenant, data: h.brought.get\(number\), idle: Keep \+ 1 \}/tenant/"
    "brought from where the directory had it|s/if \(came\) taker else/if (false) taker else/"
    "what was brought of it is kept|s/expected: without\(h.expected, n\),\n        recalled: without\(h.recalled, n\), brought: without\(h.brought, n\),//"
    "left as it is though it moves|s/entry.stage == \"recalling\",\n      directory' = directory.set\(number, \{\n        ...entry, stage: \"open\"/directory' = directory.set(number, {\n        ...entry, stage: \"open\"/"
    "brought back while the giver keeps it|s/entry.behind == Nowhere,\n      taker != entry.shard,\n      not\(reserved.keys\(\).contains\(taker\)\),\n      not/taker != entry.shard,\n      not(reserved.keys().contains(taker)),\n      not/"
    "brought back from a shard of its own|s/not\(reserved.keys\(\).contains\(entry.shard\)\),\n//"
    "reserved where one is brought back|s/Set\(\"moving\", \"recalling\"\)/Set(\"moving\")/"
  )
  check_mutants "$spec" s2n3
fi

if runs simulate; then
  simulate "$spec" s2n3
  step "simulation of s2n3 as its spaces roam: safety"
  quint run "${backend[@]}" --main s2n3 --step roam --invariant safety \
    --max-samples "$samples" --max-steps "$steps" "$spec"
  # The runs above say little unless they reach these.
  for reached in roam:noneReturned roam:noneFollowed roam:noneReserved roam:noneBroughtBack step:noneCrowded step:noneBroke; do
    witness="${reached#*:}"
    step "simulation of s2n3 reaches: not $witness"
    if quint run "${backend[@]}" --main s2n3 --step "${reached%%:*}" --invariant "$witness" \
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
