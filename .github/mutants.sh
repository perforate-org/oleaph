#!/usr/bin/env bash
# Tests mutants of the workspace, in two passes that find what one over the
# whole workspace's tests finds, in a fraction of the time: the first runs
# only the tests of the crate each mutant is in, which catch nearly all of
# them in a few seconds, and the second the whole workspace's, for those
# the first left. A mutant its own crate's tests catch, the whole
# workspace's catch too, as long as each crate's tests pass on their own:
# .github/crates-alone.sh checks that.
#
# Usage: .github/mutants.sh [OPTIONS OF `cargo mutants` THAT SELECT MUTANTS]
set -euo pipefail
cd "$(dirname "$0")/.."

# Under `target`, which the copies of the tree to mutate leave out.
own=target/mutants/own
all=target/mutants/all
rm -rf "$own" "$all"
mkdir -p "$own" "$all/mutants.out"

# Without a baseline, as crates-alone.sh ran the same tests unmutated. Each
# shard's baseline ran the tests of every crate with a mutant in it, under the
# timeout of one mutant: a change to most crates ran out of it in all of its
# shards, with no mutant tested.
common=(--workspace -j 2 --baseline skip)

# The first test a mutant fails may be among the last to run, so a timeout
# near the length of the tests calls such mutants hung. The whole
# workspace's take some 530 seconds with the runner to themselves
# (December 2026), and more beside another mutant's.
own_timeout=(--timeout 600)
all_timeout=(--timeout 1800)

# Kache (mutants.yml) compiles a crate whole when it is not in its cache, and
# incrementally only once it saw it change a few times: a mutant then took a
# minute or two to build, not some seconds. Told of the crates that have the
# mutants, it leaves them to rustc's incremental compilation from the start.
packages="$(.github/mutated-crates.sh "$@" | jq -nR '[inputs]')"
KACHE_INCREMENTAL_CRATES="$(cargo metadata --no-deps --format-version 1 \
  | jq -r --argjson packages "$packages" '
      [.packages[] | select(.name | IN($packages[])) | .targets[].name | gsub("-"; "_")]
      | unique | join(",")')"
export KACHE_INCREMENTAL_CRATES

echo "== the tests of each mutant's own crate"
status=0
cargo mutants "${common[@]}" "${own_timeout[@]}" --test-workspace=false --output "$own" "$@" || status=$?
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
# A mutant has most of the workspace compiled again, not its own crate alone,
# and these few are spread over many crates, whose first changes kache would
# each compile whole: 316 s for one in `oleaph-storage`, not 47.
export KACHE_PRESERVE_INCREMENTAL=1
status=0
cargo mutants "${common[@]}" "${all_timeout[@]}" --iterate --output "$all" || status=$?
# All of them built in the first pass: one that does not here ran out of disk
# or the like, and no test saw it.
if [ -s "$all/mutants.out/unviable.txt" ]; then
  echo "these mutants did not build again:"
  cat "$all/mutants.out/unviable.txt"
  exit 1
fi
exit "$status"
