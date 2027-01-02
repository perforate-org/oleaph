#!/usr/bin/env bash
# Tests mutants of the workspace, in two passes that find what one over the
# whole workspace's tests finds, in a fraction of the time: the first runs
# only the tests of the crate each mutant is in, which catch nearly all of
# them in a few seconds, and the second the whole workspace's, for those
# the first left. A mutant its own crate's tests catch, the whole
# workspace's catch too, as long as each crate's tests pass on their own:
# .github/crates-alone.sh checks that. The few that did not build, though not for
# their change, have one more, with nothing kept from the one before.
#
# Usage: .github/mutants.sh K/N [OPTIONS OF `cargo mutants` THAT SELECT MUTANTS]
#
# The shards take a crate's mutants in parts of about thirty, and the parts of
# all crates in turn, so that the slow crates' do not all land in one of the N.
#
# What came of it is in target/mutants/left.tsv, once all of them were tested:
# "verdict<TAB>mutant" for each that no test caught (`missed`), that made one
# wait for longer than it may (`timeout`) or that did not build, though not for
# its change (`unjudged`).
set -euo pipefail
cd "$(dirname "$0")/.."

shard="${1%/*}"
shards="${1#*/}"
shift

# Under `target`, which the copies of the tree to mutate leave out.
own=target/mutants/own
all=target/mutants/all
clean=target/mutants/clean
result=target/mutants/left.tsv
rm -rf "$own" "$all" "$clean" "$result"
mkdir -p "$own" "$all"

# Without a baseline, as crates-alone.sh ran the same tests unmutated. Each
# shard's baseline ran the tests of every crate with a mutant in it, under the
# timeout of one mutant: a change to most crates ran out of it in all of its
# shards, with no mutant tested.
common=(--baseline skip)

# The first test a mutant fails may be among the last to run, so a timeout
# near the length of the tests calls such mutants hung. The whole
# workspace's take some 530 seconds with the runner to themselves
# (December 2026), and more beside another mutant's.
own_timeout=(--timeout 600)
all_timeout=(--timeout 1800)

# One that takes all memory ends by itself, not with the runner, and before
# what builds or tests the mutant beside it.
if [ "${GITHUB_ACTIONS:-}" = true ]; then
  .github/bound-memory.sh "$$"
  export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="choom -n 1000 --"
  # What the image brings that no test starts, some 30 GB. The second pass
  # keeps what rustc left of each crate for the next mutant: after ten of
  # them its two copies of the tree took 70 GB, the disk was full, and it is
  # likely how a shard lost its machine (January 2027).
  sudo rm -rf /usr/local/lib/android /usr/share/dotnet /usr/share/swift \
    /usr/local/.ghcup /opt/hostedtoolcache/CodeQL
  df -h . | tail -n 1
fi

# In megabytes. A build writes a few hundred between two looks.
enough_disk=4096

# The megabytes free on the disk that has the directory DIRECTORY.
#
# Usage: free_disk DIRECTORY
free_disk() {
  df --output=avail -BM "$1" | tail -n 1 | tr -dc 0-9
}

# Runs `cargo mutants ARG...`, whose output goes to the directory OUTPUT.
# Its copies of the tree, and what tests that were killed left behind, go to
# a temporary directory of its own, deleted once it is done: over hours they
# filled the runner's disk.
#
# A mutant that does not build for want of disk would pass for one that
# cannot: `unviable`, which nobody looks at. And with none left for the runner,
# the machine is lost, and its log with it: this stops before.
#
# Usage: mutate OUTPUT ARG...
mutate() {
  local output="$1" status=0 room testing free least
  shift
  room="$(mktemp -d)"
  TMPDIR="$room" cargo mutants "${common[@]}" --output "$output" "$@" &
  testing="$!"
  least="$(free_disk "$room")"
  while kill -0 "$testing" 2> /dev/null; do
    free="$(free_disk "$room")"
    if [ "$free" -lt "$least" ]; then least="$free"; fi
    if [ "$free" -lt "$enough_disk" ]; then
      kill "$testing"
      echo "the disk is nearly full, so the mutants left are not tested:"
      du -xm "$room" 2> /dev/null | sort -rn | head -n 20
      exit 1
    fi
    sleep 2
  done
  wait "$testing" || status=$?
  echo "the disk had $least MB free at the least"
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

# The mutants, one a line, that did not build for another reason than their
# change, in the output of `cargo mutants` in DIRECTORY. `rustc` shows the code
# it refuses, `--> file:line`. A compiler that was killed, or never ran, shows
# none, and one that `kept` its work from the mutant before may give up on a type
# it takes otherwise (E0275). From `nothing`, it gives up for the change: what a
# function calls decides in which order the types are looked at, and how deep.
# What the compiler said goes to the log.
#
# Usage: unjudged kept|nothing DIRECTORY
unjudged() {
  local from="$1" outcomes log mutant
  shift
  # With no mutant to test, `cargo mutants` writes no outcomes.
  [ -s "$1/mutants.out/unviable.txt" ] || return 0
  outcomes="$(jq -r '.outcomes[] | select(.summary == "Unviable")
    | [.log_path, .scenario.Mutant.name] | @tsv' "$1/mutants.out/outcomes.json")" || return
  while IFS=$'\t' read -r log mutant; do
    [ -n "$log" ] || continue
    awk -v from="$from" '
      { gsub(/\033\[[0-9;]*m/, "") }
      from == "kept" && /^error\[E0275\]/ { gave_up = 1 }
      /^error/ { error = 1 }
      /^$/ { error = 0 }
      error && /^ *--> / { refused = 1 }
      END { exit !(refused && !gave_up) }
    ' "$1/mutants.out/$log" && continue
    echo "$mutant"
    {
      echo "$mutant did not build:"
      sed 's/\x1b\[[0-9;]*m//g' "$1/mutants.out/$log" | grep -E -A 6 '^error' | head -n 24 | cut -c -300 || true
    } >&2
  done <<< "$outcomes"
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
# A shard builds a crate's tests before its first mutant there, some minutes for
# many a crate. With a few mutants of every crate in each of twenty shards, each
# of them built those of forty crates, and ran out of time (January 2027).
most=30
# How many parts were dealt out.
dealt=0
while IFS=$'\t' read -r crate mutants; do
  [ -n "$crate" ] || continue
  parts="$(((mutants + most - 1) / most))"
  if [ "$parts" -gt "$shards" ]; then parts="$shards"; fi
  mine="$(((shard + shards - dealt % shards) % shards))"
  dealt=$((dealt + parts))
  if [ "$mine" -ge "$parts" ]; then continue; fi
  part="$mine/$parts"
  echo "-- $crate, $part"
  KACHE_INCREMENTAL_CRATES="$(cargo metadata --no-deps --format-version 1 \
    | jq -r --arg crate "$crate" '
        [.packages[] | select(.name == $crate) | .targets[].name | gsub("-"; "_")]
        | unique | join(",")')" \
    mutate "$own/$crate" --package "$crate" --sharding round-robin --shard "$part" \
    -j 2 "${own_timeout[@]}" --test-workspace=false "$@" < /dev/null || true
done <<< "$crates"

left="$all/left.txt"
: > "$left"
for crate in "$own"/*; do
  # A shard may have got no part.
  [ -d "$crate" ] || continue
  cat "$crate"/mutants.out/{missed,timeout}.txt >> "$left"
  unjudged kept "$crate" >> "$left"
done
count="$(wc -l < "$left")"
if [ "$count" -eq 0 ]; then
  : > "$result"
  exit 0
fi

# Runs the whole workspace's tests, with the output in the directory OUTPUT, for
# the mutants that the file LEFT names, one a line.
#
# `--iterate` leaves out the mutants an earlier run caught: here, all but
# those left. (`--re` would not do: it does not hold back the mutants that
# delete a field.)
#
# CI colors what cargo prints, a list too, but never the files of mutants
# left: in color, no line of the one is a line of the other.
#
# Usage: whole_workspace OUTPUT LEFT ARG...
whole_workspace() {
  local output="$1" left="$2" count selected
  local list=(--workspace --list --colors never)
  shift 2
  mkdir -p "$output/mutants.out"
  cargo mutants "${list[@]}" \
    | { grep -Fxv -f "$left" || true; } > "$output/mutants.out/previously_caught.txt"
  count="$(wc -l < "$left")"
  selected="$(cargo mutants "${list[@]}" --iterate --output "$output" | wc -l)"
  if [ "$selected" -ne "$count" ]; then
    echo "$count mutants are left, but $selected are selected"
    exit 1
  fi
  mutate "$output" --workspace "${all_timeout[@]}" --iterate "$@"
}

echo "== the whole workspace's tests, for the $count left"
# A mutant has most of the workspace compiled again, not its own crate alone,
# and these few are spread over many crates, whose first changes kache would
# each compile whole: 316 s for one in `oleaph-storage`, not 47.
status=0
KACHE_PRESERVE_INCREMENTAL=1 whole_workspace "$all" "$left" -j 2 || status=$?
# One that did not build in either pass was never tested, and none may be
# taken for one that cannot. (One that cannot may well be left for this pass:
# behind a feature that its crate leaves off on its own, the first never
# compiled it.)
unjudged kept "$all" > "$all/unjudged.txt"
ends=("$all")
if [ -s "$all/unjudged.txt" ]; then
  # Six of five thousand in a run (January 2027), none of which its author could
  # do anything about. So once more with nothing that rustc kept from the mutant
  # before, over which it may give up, and no other build to take the memory.
  echo "== again, and from nothing, as these did not build, though not for their change:"
  cat "$all/unjudged.txt"
  CARGO_INCREMENTAL=0 whole_workspace "$clean" "$all/unjudged.txt" -j 1 || status=$?
  unjudged nothing "$clean" > "$clean/unjudged.txt"
  ends+=("$clean")
fi
{
  for end in "${ends[@]}"; do
    sed 's/^/missed\t/' "$end/mutants.out/missed.txt"
    sed 's/^/timeout\t/' "$end/mutants.out/timeout.txt"
  done
  sed 's/^/unjudged\t/' "${ends[-1]}/unjudged.txt"
} > "$result"
if [ -s "${ends[-1]}/unjudged.txt" ]; then
  echo "these mutants did not build, though not for their change:"
  cat "${ends[-1]}/unjudged.txt"
  exit 1
fi
exit "$status"
