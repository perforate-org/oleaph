#!/usr/bin/env bash
# The checks of images.qnt, how a replica takes its leader's image. Run
# through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=images.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  step "scenarios of k5"
  # Nothing in them is left to chance, so one run of each shows all.
  scenario_samples=1
  quint test "${backend[@]}" --max-samples "$scenario_samples" --main k5 "$spec"

  mutants=(
    "keys that are gone before a chunk the stage has stay|s/taking: past\(clearing\(taking, gap\), lane, chunk.end\)/taking: past(taking, lane, chunk.end)/"
    "keys past the image's last chunk stay|s/past\(clearing\(taking, lane\), lane, lane.until\)/past(taking, lane, lane.until)/"
    "a chunk goes over the keys it does not have|s/pure def putting\(image: Image, span: Span, held: Held\): Image =\n    Keys.mapBy\(k =>\n      if \(/pure def putting(image: Image, span: Span, held: Held): Image =\n    Keys.mapBy(k =>\n      if (held.exists(p => p._1 == k) and /"
    "a chunk the stage had, and lost to another, still counts|s/staged: besides\(t.staged, span\).union/staged: t.staged.union/"
    "a chunk that one image cut short counts as whole for the next|s/begun.staged.filter\(c => not\(c.short\)\)/begun.staged/"
    "a chunk cut short does not count for the image that did it|s/c.end <= span.after or c.end > span.until\)/c.end <= span.after or c.after >= span.until)/"
    "to name a chunk cuts into the others|s/taking.staged.filter\(c => c.end != chunk.end\)/besides(taking.staged, lane)/"
    "a chunk of the replica's own image that is no more goes in|s/ and within\(own, c.after, c.end\) == c.held\)/)/"
    "a newer image starts with what was in|s/lanes: lanes,/lanes: lanes.filter(l => l.after >= most(taking.staged.map(c => c.end))),/"
    "an answer about another image counts|s/      taking.image == answer.image,\n//"
    "one span done makes the image whole|s/gone.taking.image != 0 and gone.taking.lanes == Set\(\)/gone.taking.image != 0 and gone.taking.lanes.size() < taking.lanes.size()/"
  )
  check_mutants "$spec" k5
fi

if runs simulate; then
  simulate "$spec" k4

  # Witnesses: each state worth checking is reached at random.
  for witness in noneTaken noneOver noneOwn; do
    step "simulation of k4 reaches: not $witness"
    if quint run "${backend[@]}" --main k4 --invariant "$witness" --seed 0x4 \
      --max-samples "$samples" --max-steps "$steps" "$spec" > /dev/null 2>&1; then
      echo "no run reached it"
      exit 1
    fi
  done
fi

if runs verify; then
  step "model checking of k4: safety in every run of $depth steps"
  quint verify --main k4 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
