#!/usr/bin/env bash
# Runs each crate's tests on their own, unmutated: what .github/mutants.sh
# rests on. A crate whose tests fail, or do not build, without the rest of
# the workspace would have all its mutants called caught or unviable.
#
# Usage: .github/crates-alone.sh K/N [OPTIONS OF `cargo mutants` THAT SELECT MUTANTS]
#
# Takes every Nth crate from the Kth, counted from 0: of all of them, or,
# given options, of those that have the mutants selected.
set -euo pipefail
cd "$(dirname "$0")/.."

part="${1%/*}"
parts="${1#*/}"
shift

if [ "$#" -gt 0 ]; then
  names="$(.github/mutated-crates.sh "$@" | cut -f 1)"
else
  names="$(cargo metadata --no-deps --format-version 1 | jq -r '.packages[].name')"
fi

failed=()
for crate in $(awk -v part="$part" -v parts="$parts" '(NR - 1) % parts == part' <<< "$names"); do
  echo "::group::$crate"
  cargo nextest run --cargo-profile mutants --no-tests=pass -p "$crate" || failed+=("$crate")
  echo "::endgroup::"
done
if [ "${#failed[@]}" -gt 0 ]; then
  echo "these crates' tests fail on their own: ${failed[*]}"
  exit 1
fi
