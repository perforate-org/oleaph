#!/usr/bin/env bash
# The checks of move.qnt, a move of a CFT shard's span into a BFT shard.
# Run through specs/check.sh, which runs every spec's checks.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=../common.sh
. ../common.sh
spec=move.qnt

if runs mutants; then
  step "typecheck"
  quint typecheck "$spec"

  # The scenarios also show that the states which make `safety` worth
  # checking are reachable: a span moved into two shards part by part,
  # one a change stopped, one a refused part aborted, one its primary
  # aborted past the deadline, one whose late commit was rolled back, a
  # span moved into one shard, and a copy.
  for main in w2k2s2 w2k2s1; do
    step "scenarios of $main"
    quint test "${backend[@]}" --main "$main" "$spec"
  done

  mutants=(
    "a lock that does not check what changed|s/else if \(Keys.exists\(k => changed.get\(k\) > readAt\)\) all/else if (false) all/"
    "a write through the lock|s/action write\(w: str, k: int\): bool =\n    if \(locked\) unchanged\(\"locked\"\)\n    else all/action write(w: str, k: int): bool =\n    all/"
    "a delete through the lock|s/action erase\(k: int\): bool =\n    if \(locked\) unchanged\(\"locked\"\)\n    else all/action erase(k: int): bool =\n    all/"
    "a commit before every part is ready|s/if \(stage != \"frozen\" or ready != Shards\) unchanged/if (stage != \"frozen\") unchanged/"
    "a commit past the deadline|s/else if \(decided != \"\" or expired\) all/else if (decided != \"\") all/"
    "a clear before the decision|s/if \(not\(locked\) or not\(Set\(\"commit\", \"abort\"\).contains\(decided\)\)\) unchanged/if (not(locked)) unchanged/"
    "a settle that lands an aborted part|s/if \(decided == \"commit\"\) over/if (true) over/"
    "a copy that clears the source|s/(action copy: bool =\n.*\n    else all \{\n      source' = )source,/\${1}without(source, parcels.keys()),/"
  )
  check_mutants "$spec" w2k2s2 w2k2s1
fi

if runs simulate; then
  simulate "$spec" w2k2s2 w2k2s1
fi

if runs verify; then
  for main in w2k2s2 w2k2s1; do
    step "model checking of $main: safety in every run of $depth steps"
    quint verify --main "$main" --invariant safety --max-steps "$depth" --verbosity 1 "$spec"
  done
fi
