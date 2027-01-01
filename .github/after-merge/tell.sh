#!/usr/bin/env bash
# Opens an issue for each merged pull request that brought mutants which no
# test catches, and tells its author on a pull request, to add the tests. The
# issues that are open are those still to be done.
#
# Usage: .github/after-merge/tell.sh LIST DIRECTORY
#
# LIST holds the mutants that were tested, as plan.sh wrote them, and
# DIRECTORY what became of them: for each shard K, .github/mutants.sh's
# `left.tsv` in `mutants.out-K`, and a directory `alone-P` for each part P of the
# changed crates whose own tests passed.
#
# A shard without one lost its runner, or could not test its mutants. The
# first time that fails the run, and the next one tests the same again. If that
# comes to no more, it is told in an issue of its own: main would else never
# get past a mutant that takes its runner down.
#
# It needs `gh` with a token that may write to issues and pull requests,
# GITHUB_REPOSITORY, GITHUB_SHA and RUN_URL, and plan.sh's SINCE, AGAIN, SHARDS
# and CRATES.
set -euo pipefail
cd "$(dirname "$0")/../.."

readonly LIST="$1" RESULTS="$2"
readonly REPO="repos/$GITHUB_REPOSITORY"
readonly LABEL="missed mutants"

# The merge into main that each commit since came with, and the merges, the
# first one first.
declare -A came_with=()
merges=()
while read -r merge; do
  merges+=("$merge")
  while read -r commit; do
    came_with["$commit"]="$merge"
  done < <(git rev-list "$merge^1..$merge")
done < <(git rev-list --first-parent --reverse "$SINCE..$GITHUB_SHA")

# The last merge to change what the mutant named $1 changes: its author saw
# what the others had made of it.
brought_by() {
  local file start end merge commit
  local -A by=()
  IFS=$'\t' read -r file start end < <(jq -r --arg name "$1" '
    first(.[] | select(.name == $name)) | [.file, .span.start.line, .span.end.line] | @tsv' "$LIST")
  while read -r commit; do
    merge="${came_with[$commit]:-}"
    if [ -n "$merge" ]; then by["$merge"]=1; fi
  done < <(git blame --porcelain -L "$start,$end" "$SINCE..$GITHUB_SHA" -- "$file" \
    | grep -oE '^[0-9a-f]{40}' | sort -u)
  if [ "${#by[@]}" -eq 0 ]; then
    # It took lines away.
    for merge in "${merges[@]}"; do
      if ! git diff --quiet "$merge^1" "$merge" -- "$file"; then by["$merge"]=1; fi
    done
  fi
  for merge in "${merges[@]}"; do
    if [ -n "${by[$merge]:-}" ]; then echo "$merge"; fi
  done | tail -n 1
}

# "number branch" of the pull request that the merge $1 brought in.
pull_request() {
  gh api "$REPO/commits/$1/pulls" \
    --jq "map(select(.merge_commit_sha == \"$1\"))[0] | \"\(.number) \(.head.ref)\""
}

# The pull request to tell the author of the merged one $1 on, from the branch
# $2: nobody watches one that is merged, so the one that is open from the same
# branch, if there is one. remind.sh tells the next one.
watched() {
  gh api "$REPO/pulls?state=open&head=${GITHUB_REPOSITORY%/*}:$2&per_page=1" \
    --jq ".[0].number // $1"
}

# Opens the issue with the title $1 and the body $2, unless a run before this
# one opened it for the same commits, and prints its number.
open_issue() {
  local marker="<!-- mutants: $SINCE..$GITHUB_SHA -->" number
  number="$(gh api --paginate "$REPO/issues?state=all&labels=${LABEL// /%20}&per_page=100" \
    | jq -rs --arg title "$1" --arg marker "$marker" '
        first(add[] | select(.title == $title and (.body // "" | contains($marker))) | .number) // empty')"
  if [ -z "$number" ]; then
    number="$(gh api "$REPO/issues" -f title="$1" -f body="$marker
$2" -f "labels[]=$LABEL" --jq .number)"
  fi
  echo "$number"
}

lost=()
while read -r shard; do
  if [ ! -f "$RESULTS/mutants.out-$shard/left.tsv" ]; then lost+=("$shard"); fi
done < <(jq -r '.[]' <<< "$SHARDS")
alone=""
while read -r part; do
  if [ ! -d "$RESULTS/alone-$part" ]; then
    alone="The tests of a crate fail on their own, without the rest of the workspace, so its mutants pass for caught."
  fi
done < <(jq -r '.[]' <<< "$CRATES")
if [ "${#lost[@]}" -gt 0 ] || [ -n "$alone" ]; then
  echo "shards without a result: ${lost[*]:-none}. $alone"
  if [ "$AGAIN" != true ]; then
    echo "::error::Not every mutant was tested. The next run tests them all again."
    exit 1
  fi
  numbers="$(for merge in "${merges[@]}"; do pull_request "$merge"; done | sed 's/ .*//; s/^/#/' | paste -sd ' ')"
  open_issue "Mutants that could not be tested" "Two runs did not get to the end of the mutants of $numbers. The last: $RUN_URL

Shards without a result: ${lost[*]:-none}. $alone

The log of each says whether it ran out of time or lost its runner. The runs after this one begin where it ended, and do not test these mutants again. The nightly runs, which take a week for all mutants, do." > /dev/null
fi

# Who brought the mutants left, a file for each merge.
left="$(mktemp -d)"
while IFS=$'\t' read -r verdict mutant; do
  merge="$(brought_by "$mutant")"
  printf '%-9s %s\n' "$verdict" "$mutant" >> "$left/${merge:-$GITHUB_SHA}"
done < <(cat "$RESULTS"/mutants.out-*/left.tsv 2> /dev/null)

for merge in "${merges[@]}"; do
  if [ ! -f "$left/$merge" ]; then
    continue
  fi
  read -r number branch < <(pull_request "$merge")
  count="$(wc -l < "$left/$merge")"
  issue="$(open_issue "Mutants that no test catches, from #$number" "Mutation testing changes the code in small ways, and expects a test to fail for each. For these changes to what #$number (\`$branch\`) brought into \`main\`, none did:

\`\`\`text
$(sort "$left/$merge")
\`\`\`

- \`missed\`: every test passes with the change. Add one that fails.
- \`timeout\`: the tests did not end. Make one fail instead of waiting.
- \`unjudged\`: it did not build, though not for the change.

If none can tell the difference, simplify the code until there is none, or list the mutant in \`.cargo/mutants.toml\` with the reason. The pull request that does so says \`Fixes\` and this issue's number.

Run: $RUN_URL")"
  echo "#$number left $count: #$issue"
  gh api --silent "$REPO/issues/$(watched "$number" "$branch")/comments" \
    -f body="**Mutants left**: no test catches $count of the mutants in what #$number brought into \`main\`. #$issue lists them, and stays open until a pull request settles them."
done
