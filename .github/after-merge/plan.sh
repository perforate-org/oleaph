#!/usr/bin/env bash
# Works out which changes to main have mutants that were not tested yet, and
# into how many parts to split these. Prints, as outputs of a step:
#
#   since   the commit of main that the last run to get to its end was at
#   again   whether a run tried the same before, and did not get to its end
#   shards  the shards to test the mutants in, as a JSON list
#   crates  the parts to run the changed crates' own tests in, likewise
#
# and writes the mutants to the file LIST, as `cargo mutants --list --json`
# does. A run that was dropped for a later one, was cancelled or broke is made
# up for by the next, which begins where the last whole one ended.
#
# Usage: .github/after-merge/plan.sh LIST
#
# It needs `gh` with a token that may read actions, GITHUB_REPOSITORY and
# GITHUB_SHA.
set -euo pipefail
cd "$(dirname "$0")/../.."

readonly REPO="repos/$GITHUB_REPOSITORY"
readonly WORKFLOW=after-merge.yml

# "id head" for each run that ended, the last first. One that was dropped or
# cancelled told nobody anything.
runs() {
  gh api "$REPO/actions/workflows/$WORKFLOW/runs?branch=main&event=push&status=completed&per_page=100" \
    --jq '.workflow_runs[] | select(.conclusion != "cancelled") | "\(.id) \(.head_sha)"'
}

# How the job that tells of the mutants left, a run's last, ended in the run $1.
told() {
  gh api "$REPO/actions/runs/$1/jobs?per_page=100" \
    --jq '.jobs[] | select(.name == "tell of the mutants left") | .conclusion'
}

since=""
again=false
ended="$(runs)"
while read -r id head; do
  if [ -z "$id" ] || ! git cat-file -e "$head^{commit}" 2> /dev/null; then
    continue
  fi
  case "$(told "$id")" in
    success)
      since="$head"
      break
      ;;
    failure) again=true ;;
  esac
done <<< "$ended"
if [ -z "$since" ]; then
  # From the merge that brought this workflow on.
  first="$(git log --no-patch --first-parent --diff-merges=first-parent --diff-filter=A --format=%H \
    "$GITHUB_SHA" -- ".github/workflows/$WORKFLOW" | tail -n 1)"
  since="$(git rev-parse "$first^1")"
fi

diff="$(mktemp)"
git diff "$since...$GITHUB_SHA" > "$diff"
# It lists nothing at all, not an empty list, where the diff has no Rust
# source.
cargo mutants --workspace --list --json --in-diff "$diff" | jq -s 'add // []' > "$1"

# Each shard builds the tree unmutated before its first mutant, which takes as
# long as some thirty mutants do: a shard for every thirty, up to ten. Past a
# hundred each there are more shards, not longer ones, of which twenty run at
# once (mutants.yml): with a hundred and forty they took up to the six hours
# GitHub gives them, and one that runs out of these has no result.
jq -r --arg since "$since" --arg again "$again" '
  def parts($each; $most): [range([(length / $each | ceil), $most] | min)] | tojson;
  def shards: [10, (length / 100 | ceil)] | max | [., 60] | min;
  "since=\($since)",
  "again=\($again)",
  "shards=\(parts(30; shards))",
  "crates=\(map(.package) | unique | parts(10; 4))"
' "$1"
