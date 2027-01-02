#!/usr/bin/env bash
# Checks a commit before it is pushed, for what pull requests fail on most.
# Of 90 failed runs of ci.yml in December 2026, 72 had a mutant that no test
# caught and 14 had deslop-please's findings, which a machine at hand finds in
# minutes and a round of CI in twenty-five or more. It does not stand in for
# CI: that runs every check, whatever this said, the mutants once merged.
#
# Usage: .github/before-push.sh [BASE]
#
# BASE is the branch that the pull request is for, origin/main unless given.
# Only what is committed is checked, in a tree of its own: the files at hand
# can change while it runs. The tree lies in the user's cache, outside this
# one, whose workspace cargo would otherwise find above it; the clone's
# worktrees share it and its builds, one run at a time. A mutant that a test
# caught is not tested again while it keeps its name and line, so a run after
# a fix tests what is new or was left. Remove `mutants` there to test all.
set -euo pipefail
cd "$(dirname "$0")/.."

base="$(git merge-base "${1:-origin/main}" HEAD)"
head="$(git rev-parse HEAD)"
.github/authors.sh "$base" "$head"
clone="$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")"
own="${XDG_CACHE_HOME:-$HOME/.cache}/oleaph/before-push$clone"
tree="$own/tree"
diff="$own/change.diff"
mkdir -p "$own"
exec 9> "$own/lock"
flock 9
export CARGO_TARGET_DIR="$own/build"

# A cache that was cleared leaves git's record of the tree.
git worktree prune
if [ -e "$tree/.git" ]; then
  git -C "$tree" checkout --quiet --force --detach "$head"
else
  git worktree add --quiet --detach "$tree" "$head"
fi
# Property tests that a mutant failed wrote down the case.
git -C "$tree" clean --quiet --force -d
git diff "$base" "$head" > "$diff"
cd "$tree"

failed=()
missing=()

# check NAME PROGRAM COMMAND...: runs the command, and goes on if it fails.
check() {
  local name="$1" program="$2" began="$SECONDS"
  shift 2
  if ! command -v "$program" > /dev/null; then
    missing+=("$name")
    return
  fi
  echo "== $name"
  "$@" || failed+=("$name")
  echo "== $name took $((SECONDS - began))s"
}

changes_rust() { grep -qE '\.rs$|(^|/)Cargo\.(toml|lock)$' <<< "$changed"; }

# The packages whose files the change touches, as `-p` options, one a line.
packages() {
  local root
  root="$(pwd -P)"
  cargo metadata --no-deps --locked --format-version 1 \
    | jq -r --arg root "$root/" '.packages[]
        | [(.manifest_path | ltrimstr($root) | rtrimstr("Cargo.toml")), .name] | @tsv' \
    | while IFS=$'\t' read -r directory name; do
        if grep -q "^$directory" <<< "$changed"; then printf -- '-p\n%s\n' "$name"; fi
      done
}

# The tests of the changed packages, then the mutants in the change, each
# against the tests of its own package.
tests_and_mutants() {
  local -a own_tests=("${selected[@]}" --cargo-profile mutants --no-tests=pass)
  local began limit left="$own/mutants/mutants.out" status=0
  # As cargo-mutants builds them (`cap_lints`), for one build to do for both.
  export RUSTFLAGS=--cap-lints=warn
  cargo nextest run "${own_tests[@]}" --no-run || return
  began="$SECONDS"
  cargo nextest run "${own_tests[@]}" || return
  limit="$((3 * (SECONDS - began) + 30))"
  unset RUSTFLAGS
  # The tests just passed unmutated, all that a baseline would show.
  cargo mutants --workspace --test-workspace=false --in-place --iterate \
    --baseline skip --timeout "$limit" --in-diff "$diff" --output "$own/mutants" || status=$?
  if [ "$status" -ne 0 ]; then
    echo "-- left by the tests of their own packages:"
    cat "$left/missed.txt" "$left/timeout.txt"
    echo "-- after the merge, CI tests these against the whole workspace's, and opens"
    echo "-- an issue for those that no other package's tests catch either"
  fi
  return "$status"
}

changed="$(git diff --name-only "$base" "$head")"
check "formatting" cargo cargo fmt --all --check
check "design decisions" ael env AEL_NO_DAEMON=1 ael check --yes --strict --base "$base"
if changes_rust; then
  check "deslop-please" deslop-please deslop-please --allow .deslop-please.allow
  check "unused dependencies" cargo-machete cargo machete
  check "clippy" cargo cargo clippy --workspace --all-targets --locked -- -D warnings
  # Their tests turn BFT on, so not with `--all-targets`.
  check "clippy without BFT" cargo \
    cargo clippy -p oleaph-net -p oleaph-client -p oleaph-meta --locked -- -D warnings
  check "documentation" cargo env RUSTDOCFLAGS="-D warnings" \
    cargo doc --workspace --no-deps --locked
  mapfile -t selected < <(packages)
  if [ "${#selected[@]}" -gt 0 ]; then
    check "tests and mutants" cargo-mutants tests_and_mutants
  fi
fi
check "qlty" qlty qlty check --all --no-progress --trigger build

if [ "${#missing[@]}" -gt 0 ]; then
  echo "== not checked, as its program is not installed:$(printf ' %s;' "${missing[@]}")"
fi
if [ "${#failed[@]}" -gt 0 ]; then
  echo "== failed:$(printf ' %s;' "${failed[@]}")"
  exit 1
fi
echo "== passed in ${SECONDS}s"
