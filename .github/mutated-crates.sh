#!/usr/bin/env bash
# Prints the names of the workspace's crates that have mutants, and how many:
# "crate<TAB>mutants", one a line.
#
# Usage: .github/mutated-crates.sh [OPTIONS OF `cargo mutants` THAT SELECT MUTANTS]
set -euo pipefail
cd "$(dirname "$0")/.."

# It lists nothing at all, not an empty list, where a diff has no Rust source.
cargo mutants --workspace --list --json "$@" | jq -rs 'map(.[].package) | group_by(.)[] | "\(.[0])\t\(length)"'
