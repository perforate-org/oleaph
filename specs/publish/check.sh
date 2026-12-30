#!/usr/bin/env bash
# The checks of publish.qnt, the versions of an app that a CI service's jobs
# put, and of stand_ins.qnt and ledgers.qnt, what the apps for pull requests
# leave behind. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=publish.qnt
stand_ins=stand_ins.qnt
# To a stand-in's end, past it, and to a node that believes in it still.
stand_ins_depth=9
ledgers=ledgers.qnt
# To a stand-in's end on one of two shards, and past their coming together.
ledgers_depth=7
# The scenarios name each step and leave nothing to chance: each run of one
# is the same.
scenario_samples="${QUINT_SCENARIO_SAMPLES:-1}"

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main n4live "$spec"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main n4candidate "$spec"

  mutants=(
    "a repository known by its name|s/p.repo == t.repo,/p.name == t.name,/"
    "any event|s/p.event == t.event,\n//"
    "a token that says nothing of what is asked|s/t.audience == ask,\n//"
    "a token for another app|s/t.audience == ask,\n    ask.at == Here,/t.audience == ask,/"
    "any right|s/covers\(publishers.get\(p\).right\).contains\(ask.right\),\n//"
    "a token taken twice|s/not\(used.contains\(t.id\)\),\n//"
    "a token of any age|s/now < t.until,\n//"
    "a pass of any age|s/now < p.until,\n//"
    "a pass outlives its publisher|s/publishers.keys\(\).contains\(p.of\),\n    passes'/passes'/"
    "a push over one it did not see|s/p.ask.turn == live.turn,\n//"
    "a version for some first over one it did not see|s/(\"first\"\) all \{\s+)p.ask.turn == live.turn,\n/\$1/"
    "that some get one first not counted|s/turn: live.turn \+ 1, some: Set\(body\)/turn: live.turn, some: Set(body)/"
    "that it is stopped not counted|s/turn: live.turn \+ 1, some: Set\(\) \}/turn: live.turn, some: Set() }/"
    "that everybody has it counted|s/body\), turn: live.turn,/body), turn: live.turn + 1,/"
    "a signature over a change it did not see|s/s.turn == live.turn,\n//"
    "a signature of any age|s/now < s.until,\n//"
    "a signature of anyone|s/s.by == \"controller\",\n//"
    "a signature for one that is gone|s/candidates.select\(c => c == s.body\).length\(\) > 0 or live.past.contains\(s.body\),\n//"
    "a key of any|s/    known\(t.key\),\n//"
    "a key that F and one more saw|s/Quorum: int = 2 \* F \+ 1/Quorum: int = F + 1/"
    "a key seen at any time|s/now - seen.get\(\(n, key\)\) < Fresh,\n//"
    "a pull request that goes live|s/p.right == \"pr\" or p.event == \"push\",\n//"
    "a fork's jobs|s/p.event != \"fork\",\n//"
    "as many candidates as come|s/\(if \(others.length\(\) == MostCandidates\) others.tail\(\) else others\)/others/"
  )
  check_mutants "$spec" n4live n4candidate

  step "typecheck of $stand_ins"
  quint typecheck "$stand_ins"

  step "scenarios of $stand_ins"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main behind "$stand_ins"

  mutants=(
    "a name free at once|s/record.until == -1 or record.until \\+ Taken <= now,\n//"
    "a name free as soon as nothing is erased|s/record.until \\+ Taken <= now/record.until + Erasing <= now/g"
    "erased however late|s/clock - r.until < Erasing,\n//"
    "erased while it lasts|s/r.until <= clock or r.holder == Nothing,\n//"
    "any app that is gone erased|s/r.until != -1,\n    r.until <= clock/r.until <= clock/"
    "a stand-in over an app in its own right|s/record.holder != Own,\n//"
    "a job that closes any app|s/record.holder == Lent,\n//"
    "a record dropped too early|s/record.until != -1,\n    record.until \\+ Taken <= now,\n//"
    "none that lasts longer for another version|s/until: now \\+ Lasts/until: if (record.until == -1) now + Lasts else record.until/"
  )
  check_mutants "$stand_ins" behind

  step "typecheck of $ledgers"
  quint typecheck "$ledgers"

  step "scenarios of $ledgers"
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main two "$ledgers"

  mutants=(
    "a stand-in that has another app's name|s/if \(holder == Own\) -1 else //"
    "the earlier end of two|s/a.until < b.until/a.until > b.until/"
    "a name free while some is left|s/s.until == -1,\n      becomes/becomes/"
    "a stand-in over an app in its own right|s/s.holder != Own,\n      not/not/"
    "a version while it is being removed|s/not\(leaves\(s, now\)\),\n//"
    "a job that closes any app|s/s.until != -1,\n      becomes/becomes/"
    "erased while it lasts|s/ and \(s.until <= at or s.holder == Nothing\)//"
    "one that is uninstalled stays|s/\(s.until <= at or s.holder == Nothing\)/s.until <= at/"
    "forgotten with some left|s/else \{ \.\.\.s, holder: Nothing \}\),/else { ...s, holder: Nothing, until: -1 }),/"
    "none that lasts longer for another version|s/until: now \+ Lasts/until: if (s.until == -1) now + Lasts else s.until/"
  )
  check_mutants "$ledgers" two
fi

if runs simulate; then
  simulate "$spec" n4live n4candidate
  simulate "$stand_ins" behind
  simulate "$ledgers" two
  # The runs above say little unless they reach these.
  for reached in "$spec":n4live:nonePushed "$spec":n4live:noneFirst \
    "$spec":n4candidate:noneApproved "$spec":n4live:noneForged "$stand_ins":behind:noneFollowed \
    "$ledgers":two:noneMixed; do
    IFS=: read -r in main witness <<< "$reached"
    step "simulation of $main reaches: not $witness"
    if quint run "${backend[@]}" --main "$main" --invariant "$witness" \
      --max-samples "$samples" --max-steps "$steps" "$in" > /dev/null 2>&1; then
      echo "no run reaches it"
      exit 1
    fi
    echo "reached"
  done
fi

if runs verify; then
  for main in n4live n4candidate; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
  step "model checking of behind: safety in every run of $stand_ins_depth steps"
  quint verify --main behind --invariant safety --max-steps "$stand_ins_depth" --verbosity 1 \
    "$stand_ins"
  step "model checking of two: safety in every run of $ledgers_depth steps"
  quint verify --main two --invariant safety --max-steps "$ledgers_depth" --verbosity 1 "$ledgers"
fi
