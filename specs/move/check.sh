#!/usr/bin/env bash
# The checks of move.qnt, a move of a CFT shard's span into a BFT shard.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=move.qnt

if runs run; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a span moved, one a change stopped, one whose
  # import failed, one whose lock was resolved before the commit, and a
# copy.
  step "scenarios of w2k2"
  quint test "${backend[@]}" --main w2k2 "$spec"

  mutants=(
    "a lock that does not check what changed|s/else if \(Keys.exists\(k => changed.get\(k\) > readAt\)\) all/else if (false) all/"
    "a write through the lock|s/action write\(w: str, k: int\): bool =\n    if \(locked\) unchanged\(\"locked\"\)\n    else all/action write(w: str, k: int): bool =\n    all/"
    "a delete through the lock|s/action erase\(k: int\): bool =\n    if \(locked\) unchanged\(\"locked\"\)\n    else all/action erase(k: int): bool =\n    all/"
    "a commit before the seal|s/if \(stage != \"sealed\"\) unchanged/if (stage != \"sealed\" and stage != \"frozen\") unchanged/"
    "a commit through a resolved lock|s/else if \(not\(locked\)\) all/else if (false) all/"
    "a copy that clears the source|s/(action copy: bool =\n.*\n    else all \{\n      source' = )source,/\${1}without(source, parcels.keys()),/"
  )
  check_mutants "$spec" w2k2

  simulate "$spec" w2k2
fi

if runs verify; then
  step "model checking of w2k2: safety in every run of $depth steps"
  quint verify --main w2k2 --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
fi
