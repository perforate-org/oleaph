#!/usr/bin/env bash
# Comments on every open pull request that conflicts with its base branch, or
# with one ahead of it in the merge queue. GitHub tells nobody of either: a
# pull request that conflicts gets no CI run at all, so nothing turns red.
#
# A conflict is told once for each head commit. It needs `gh` with a token
# that may write to pull requests, and GITHUB_REPOSITORY.
set -euo pipefail

# How often to ask again while GitHub still works out what merges, and how
# long to wait in between. A push to the base makes it work all of them out
# anew, and it starts only when asked.
readonly ATTEMPTS=20
readonly PAUSE_SECONDS=15

open_pull_requests() {
  # shellcheck disable=SC2016 # The variables are GraphQL's.
  gh api graphql --paginate --slurp \
    -F owner="${GITHUB_REPOSITORY%/*}" -F name="${GITHUB_REPOSITORY#*/}" \
    -f query='
      query($owner: String!, $name: String!, $endCursor: String) {
        repository(owner: $owner, name: $name) {
          pullRequests(states: OPEN, first: 50, after: $endCursor) {
            pageInfo { hasNextPage endCursor }
            nodes {
              number baseRefName headRefOid mergeable
              mergeQueueEntry { state }
              comments(last: 50) { nodes { author { login } body } }
            }
          }
        }
      }' | jq '[.[].data.repository.pullRequests.nodes[]]'
}

for ((attempt = 1; ; attempt++)); do
  pulls="$(open_pull_requests)"
  unknown="$(jq -c '[.[] | select(.mergeable == "UNKNOWN") | .number]' <<< "$pulls")"
  if [ "$unknown" = "[]" ] || ((attempt == ATTEMPTS)); then
    break
  fi
  sleep "$PAUSE_SECONDS"
done

# One line for each conflict not told yet: number, marker and what it
# conflicts with. Only a comment of this script's own counts as told.
jq -r '
  .[]
  | (if .mergeable == "CONFLICTING" then
       ["base", "`\(.baseRefName)`"]
     elif .mergeQueueEntry.state == "UNMERGEABLE" then
       ["queue", "one ahead of it in the merge queue"]
     else empty end) as [$kind, $with]
  | "<!-- conflict: \(.headRefOid) \($kind) -->" as $marker
  | select(any(.comments.nodes[];
      .author.login == "github-actions" and (.body | contains($marker))) | not)
  | [.number, $marker, $with] | @tsv
' <<< "$pulls" | while IFS=$'\t' read -r number marker with; do
  echo "#$number conflicts with $with"
  gh api --silent "repos/$GITHUB_REPOSITORY/issues/$number/comments" -f body="$marker
**Merge conflict**: this pull request conflicts with $with. GitHub starts no CI for it and does not merge it until its branch takes in what it conflicts with."
done

if [ "$unknown" != "[]" ]; then
  echo "::error::GitHub did not say whether these merge: $unknown"
  exit 1
fi
