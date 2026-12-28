#!/usr/bin/env bash
# The checks of restoring.qnt, how the directory leads spaces to a shard that
# goes on from an archive. Run through specs/check.sh, which runs every spec's
# checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=restoring.qnt
# The scenarios choose nothing: each is one run.
scenario_samples=1

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of m3"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main m3 "$spec"

  mutants=(
    "opened again, empty, though it came with something|s/errands.get\(Old\)\[entry.opened\].kind == \"expect\"/false/"
    "led to what the new shard never had|s/val isNow = entry.opened < ran/val isNow = true/"
    "led to a space that the new shard only awaits|s/isNow and mine.kind == \"here\"/isNow/"
    "an older copy given on|s/val has = isNow and/val has =/"
    "given on though the new shard only awaits it|s/ and Set\(\"here\", \"given\"\).contains\(mine.kind\)//"
    "led to the new shard while the taker may have it|s/stage: \"asking\", shard: Heir/stage: \"moving\", shard: Heir/"
    "the taker asked for nothing|s/errands.asked\(entry.to, errand\(\"expect\", number, entry.serial, Heir\)\)/errands/"
    "an answer of before it was asked|s/        theirs.other == Heir,\n//"
    "given again though the taker has it|s/if \(theirs.kind == \"here\"\) lists/if (false) lists/"
    "an older copy kept for the space that comes|s/if \(mine.serial < e.serial or mine.kind == \"awaited\" and/if (mine.kind == \"awaited\" and/"
    "awaited from the old shard for good|s/mine.serial < e.serial or mine.kind == \"awaited\" and mine.serial == e.serial/mine.serial < e.serial/"
    "given to the old shard for good|s/ or mine.kind == \"given\" and mine.serial == e.serial//"
    "the giver not told of the new shard|s/val told = errands.asked\(.*\)\n/val told = errands\n/"
    "the new shard not told of one that comes|s/if \(known\) told\n/if (true) told\n/"
    "taken for there though it is older|s/if \(mine.kind == \"here\" and mine.serial == entry.serial\)/if (mine.kind == \"here\")/"
    "asked before it is led on|s/      not\(isBehind\(entry\)\),\n//g"
    "erased by nobody|s/shard: Heir, place: end \},\n          errands.asked\(Heir, errand\(\"erase\", number, 0, 0\)\)/shard: Heir, place: end }, errands/"
    "a copy left on the new shard|s/if \(mine.kind == \"none\"\) lists/if (true) lists/"
    "a copy left where another has the space|s/val without = .*\n/val without = errands\n/"
    "an older copy left where another has the space|s/if \(has\) told else told.asked\(.*\)\n/told)\n/"
    "a copy cleared that is to come|s/        entry.stage == \"moving\" implies entry.to != Heir,\n//"
    "a copy cleared that is to be there|s/        entry.shard != Heir,\n//"
    "a copy cleared twice|s/      shards.get\(Heir\).ran == errands.get\(Heir\).length\(\),\n//"
  )
  check_mutants "$spec" m3
fi

if runs simulate; then
  simulate "$spec" m3
  # The runs above say little unless they reach these.
  for witness in neverLed neverLost neverReturns; do
    step "simulation of m3 reaches: not $witness"
    if quint run "${backend[@]}" --main m3 --invariant "$witness" \
      --max-samples 20000 --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reaches it"
      exit 1
    fi
    echo "reached"
  done
fi

if runs verify; then
  step "model checking of m3: safety in every run of $depth steps"
  quint verify --main m3 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
