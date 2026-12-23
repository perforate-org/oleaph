#!/usr/bin/env bash
# Tests mutants of the workspace, in two passes that find what one over the
# whole workspace's tests finds, in a fraction of the time: the first runs
# only the tests of the crate each mutant is in, which catch nearly all of
# them in a few seconds, and the second the whole workspace's, for those
# the first left. A mutant its own crate's tests catch, the whole
# workspace's catch too, as long as each crate's tests pass on their own:
# the nightly run checks that.
#
# Usage: .github/mutants.sh [OPTIONS OF `cargo mutants` THAT SELECT MUTANTS]
set -euo pipefail
cd "$(dirname "$0")/.."

# Under `target`, which the copies of the tree to mutate leave out.
own=target/mutants/own
all=target/mutants/all
rm -rf "$own" "$all"
mkdir -p "$own" "$all/mutants.out"

# The first test a mutant fails may be among the last to run, and the whole
# workspace's take some 260 seconds at two jobs a runner: a timeout near
# that length called such mutants hung.
common=(--workspace --timeout 600 -j 2)

echo "== the tests of each mutant's own crate"
status=0
cargo mutants "${common[@]}" --test-workspace=false --output "$own" "$@" || status=$?
case "$status" in
  0) exit 0 ;;
  2 | 3) ;; # Some were missed, or timed out.
  *) exit "$status" ;;
esac

left="$all/left.txt"
cat "$own/mutants.out/missed.txt" "$own/mutants.out/timeout.txt" > "$left"
count="$(wc -l < "$left")"

# `--iterate` leaves out the mutants an earlier run caught: here, all but
# those left. (`--re` would not do: it does not hold back the mutants that
# delete a field.)
#
# CI colors what cargo prints, a list too, but never the files of mutants
# left: in color, no line of the one is a line of the other.
list=(--workspace --list --colors never)
cargo mutants "${list[@]}" \
  | { grep -Fxv -f "$left" || true; } > "$all/mutants.out/previously_caught.txt"
selected="$(cargo mutants "${list[@]}" --iterate --output "$all" | wc -l)"
if [ "$count" -eq 0 ] || [ "$selected" -ne "$count" ]; then
  echo "$count mutants are left, but $selected are selected"
  exit 1
fi

echo "== the whole workspace's tests, for the $count left"
# The first pass ran these crates' tests unmutated, all a baseline would do;
# ci.yml runs the whole workspace's.
cargo mutants "${common[@]}" --baseline skip --iterate --output "$all"
