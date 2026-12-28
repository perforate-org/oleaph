#!/usr/bin/env bash
# Tests mutants of the workspace, in two passes that find what one over the
# whole workspace's tests finds, in a fraction of the time: the first runs
# only the tests of the crate each mutant is in, which catch nearly all of
# them in a few seconds, and the second the whole workspace's, for those
# the first left. A mutant its own crate's tests catch, the whole
# workspace's catch too, as long as each crate's tests pass on their own:
# .github/crates-alone.sh checks that.
#
# Usage: .github/mutants.sh K/N [OPTIONS OF `cargo mutants` THAT SELECT MUTANTS]
#
# Takes every Nth mutant, so that the slow crates' do not all land in one of
# the N shards.
set -euo pipefail
cd "$(dirname "$0")/.."

shard="${1%/*}"
shards="${1#*/}"
shift

# Under `target`, which the copies of the tree to mutate leave out.
own=target/mutants/own
all=target/mutants/all
rm -rf "$own" "$all"
mkdir -p "$own" "$all/mutants.out"

# Without a baseline, as crates-alone.sh ran the same tests unmutated. Each
# shard's baseline ran the tests of every crate with a mutant in it, under the
# timeout of one mutant: a change to most crates ran out of it in all of its
# shards, with no mutant tested.
common=(-j 2 --baseline skip)

# The first test a mutant fails may be among the last to run, so a timeout
# near the length of the tests calls such mutants hung. The whole
# workspace's take some 530 seconds with the runner to themselves
# (December 2026), and more beside another mutant's.
own_timeout=(--timeout 600)
all_timeout=(--timeout 1800)

# Runs `cargo mutants ARG...`, whose output goes to the directory OUTPUT.
# Its copies of the tree, and what tests that were killed left behind, go to
# a temporary directory of its own, deleted once it is done: over hours they
# filled the runner's disk.
#
# A mutant that does not build for want of disk would pass for one that
# cannot: `unviable`, which nobody looks at.
#
# Usage: mutate OUTPUT ARG...
mutate() {
  local output="$1" status=0 room
  shift
  room="$(mktemp -d)"
  TMPDIR="$room" cargo mutants "${common[@]}" --output "$output" "$@" || status=$?
  df -h "$room" | tail -n 1
  rm -rf "$room"
  if grep -rlF "No space left on device" "$output/mutants.out/log"; then
    echo "the disk was full: what these logs' mutants came to does not count"
    exit 1
  fi
  case "$status" in
    0 | 2 | 3) ;; # Some were missed, or timed out.
    *) exit "$status" ;;
  esac
  return "$status"
}

echo "== the tests of each mutant's own crate"
# A crate at a time: the builds of all of them, each with the features it
# alone asks of the others, take 22 GB for a dozen, twice over.
#
# Kache (mutants.yml) compiles a crate whole when it is not in its cache, and
# incrementally only once it saw it change a few times: a mutant then took a
# minute or two to build, not some seconds. Told of the crate that has the
# mutants, it leaves it to rustc's incremental compilation from the start.
crates="$(.github/mutated-crates.sh "$@")"
position=0
for crate in $crates; do
  # From another mutant on in each crate: the first shards would get the one
  # more that is left over in every one of them.
  part="$(((shard + position) % shards))/$shards"
  position=$((position + 1))
  echo "-- $crate, $part"
  KACHE_INCREMENTAL_CRATES="$(cargo metadata --no-deps --format-version 1 \
    | jq -r --arg crate "$crate" '
        [.packages[] | select(.name == $crate) | .targets[].name | gsub("-"; "_")]
        | unique | join(",")')" \
    mutate "$own/$crate" --package "$crate" --sharding round-robin --shard "$part" \
    "${own_timeout[@]}" --test-workspace=false "$@" || true
done

left="$all/left.txt"
cat "$own"/*/mutants.out/{missed,timeout}.txt > "$left"
count="$(wc -l < "$left")"
if [ "$count" -eq 0 ]; then
  exit 0
fi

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
if [ "$selected" -ne "$count" ]; then
  echo "$count mutants are left, but $selected are selected"
  exit 1
fi

echo "== the whole workspace's tests, for the $count left"
# A mutant has most of the workspace compiled again, not its own crate alone,
# and these few are spread over many crates, whose first changes kache would
# each compile whole: 316 s for one in `oleaph-storage`, not 47.
export KACHE_PRESERVE_INCREMENTAL=1
status=0
mutate "$all" --workspace "${all_timeout[@]}" --iterate || status=$?
# All of them built in the first pass: one that does not here failed for
# another reason than its change, and no test saw it.
if [ -s "$all/mutants.out/unviable.txt" ]; then
  echo "these mutants did not build again:"
  cat "$all/mutants.out/unviable.txt"
  exit 1
fi
exit "$status"
