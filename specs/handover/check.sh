#!/usr/bin/env bash
# The checks of handover.qnt, a span of keys one shard hands over to
# another. Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=handover.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a span that changed hands while it was
  # written, one a lapsed hold kept, one whose carrier was gone, one
  # dropped before it was taken, and one that took a decision with it.
  step "scenarios"
  quint test "${backend[@]}" --main w2k2 "$spec"

  mutants=(
    "a giver that does not check what changed|s/else if \(w.giver != w.named\) unchanged\(\"changed\"\)\n//"
    "a taker that does not check what it staged|s/else if \(w.staged != w.named\) unchanged\(\"missing\"\)\n//"
    "a write past the giver's part|s/w.still or w.gives == \"prepared\" or/w.still or/"
    "a commit before the taker is ready|s/if \(w.gives != \"prepared\" or w.takes != \"prepared\"\) unchanged/if (w.gives != \"prepared\") unchanged/"
    "a commit past the deadline|s/else if \(w.expired\) unchanged\(\"late\"\)\n//"
    "a span taken before it is given|s/else if \(w.gives == \"committed\"\)\n      become/else if (w.gives == \"committed\" or w.gives == \"prepared\")\n      become/"
    "an abort after the commit|s/Set\(\"committed\", \"aborted\"\).contains\(w.gives\)/w.gives == \"aborted\"/"
    "a span given past another part|s/else if \(w.xHere\) unchanged\(\"locked\"\)\n//"
    "a decision left behind|s/become\(\{ ...w, taker: w.staged, takes/become({ ...w, taker: { ...w.staged, verdict: \"\" }, takes/"
    "a sweep of what a part prepared says|s/if \(w.takes != \"\" or not\(w.expired\)\) unchanged/if (not(w.expired)) unchanged/"
  )
  check_mutants "$spec" w2k2
fi

if runs simulate; then
  simulate "$spec" w2k2
fi

if runs verify; then
  step "model checking of w2k2: safety in every run of $depth steps"
  quint verify --main w2k2 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
