#!/usr/bin/env bash
# Cancels the runs of pull requests that conflict with their base branch, or
# with one ahead of them in the merge queue: they have to take that in before
# they merge, and all of it runs again then. In the last days of 2026 such
# runs took close to half of the runners' time that pull requests did.
#
# One ahead in the queue can still drop out of it. The runs that it stopped
# start again then, once their pull request conflicts with nothing. A comment
# names them, by its marker.
#
# It works out the conflicts in the clone that it runs in, of which it changes
# no more than the refs under refs/void. It needs `gh` with a token that may
# write to actions and pull requests, and GITHUB_REPOSITORY.
set -euo pipefail

readonly REPO="repos/$GITHUB_REPOSITORY"
BASE="$(gh api "$REPO" --jq .default_branch)"
readonly BASE

# "number head" for each open pull request into the base branch.
open_pull_requests() {
  gh api --paginate "$REPO/pulls?state=open&base=$BASE&per_page=100" \
    --jq '.[] | "\(.number) \(.head.sha)"'
}

# "head id attempt" for each run of a pull request whose status or conclusion
# is one of those given: of the last hundred, which reach back a day or more.
# One list for all pull requests, as a workflow's token may ask a thousand
# times an hour.
runs() {
  local status
  for status in "$@"; do
    gh api "$REPO/actions/runs?event=pull_request&status=$status&per_page=100" \
      --jq '.workflow_runs[] | "\(.head_sha) \(.id) \(.run_attempt)"'
  done | sort -u
}

# Of the runs $2, "id attempt" for each on the head commit $1.
on_head() {
  awk -v head="$1" '$1 == head { print $2, $3 }' <<< "$2"
}

# What a comment says of the run $2, attempt $3, that it stopped on the head
# commit $1.
marker() {
  echo "<!-- void: $1 $2/$3 -->"
}

# The groups in the merge queue, the first ahead: each holds those before it.
# One that does not hold the base branch is a leftover.
queue() {
  git for-each-ref --contains refs/void/base --format='%(refname)' refs/void/queue |
    while read -r group; do
      echo "$(git rev-list --count "refs/void/base..$group") $group"
    done | sort -n | cut -d' ' -f2
}

# Whether the commits $1 and $2 conflict.
conflict() {
  local status=0
  git merge-tree --write-tree "$1" "$2" > /dev/null || status=$?
  if ((status > 1)); then
    echo "::error::could not merge $1 and $2" >&2
    exit "$status"
  fi
  ((status == 1))
}

# What the pull request $1 with the head $2 conflicts with, as a comment says
# it: nothing if it merges. Where Git here and GitHub do not agree on the base
# branch, as when branches took in one another, what GitHub says counts.
obstacle() {
  local group number
  if conflict refs/void/base "$2"; then
    if [ "$(gh api "$REPO/pulls/$1" --jq .mergeable)" = true ]; then
      return
    fi
    echo "\`$BASE\`"
    return
  fi
  for group in $(queue); do
    # Its own group, or one behind it: the queue tells of those.
    if git merge-base --is-ancestor "$2" "$group"; then
      return
    fi
    if conflict "$group" "$2"; then
      number="${group##*/pr-}"
      echo "#${number%%-*}, which is ahead in the merge queue"
      return
    fi
  done
}

# The comments of this script, and of the repository's other workflows, on the
# pull request $1.
told() {
  gh api --paginate "$REPO/issues/$1/comments?per_page=100" \
    --jq '.[] | select(.user.login == "github-actions[bot]") | .body'
}

# Cancels the runs $4 of the pull request $1 with the head $2, which conflicts
# with $3, and tells it first, once, so that nobody takes that for a failure.
stop() {
  local told markers="" id attempt
  told="$(told "$1")"
  while read -r id attempt; do
    # One that was told goes on until its last job ends.
    if ! grep -qF "$(marker "$2" "$id" "$attempt")" <<< "$told"; then
      markers+="$(marker "$2" "$id" "$attempt")"$'\n'
    fi
  done <<< "$4"
  if [ -n "$markers" ]; then
    echo "#$1 conflicts with $3: stop ${4//$'\n'/, }"
    gh api --silent "$REPO/issues/$1/comments" -f body="${markers}**CI stopped**: this pull request conflicts with $3, so what passed now would have to run again. If that is \`$BASE\`, merge it, and CI runs on that. If it is another pull request, wait until that one is in, then merge \`$BASE\`: with its branch merged before, GitHub can call this one a conflict again. If it stops conflicting without a push, as when the other leaves the queue, CI starts again by itself."
  fi
  while read -r id attempt; do
    # It may be over by now.
    gh api --silent -X POST "$REPO/actions/runs/$id/cancel" || true
  done <<< "$4"
}

# Starts those of the cancelled runs $3 again that `stop` cancelled for the
# pull request $1 with the head $2, which conflicts with nothing.
#
# Not where it was pushed to meanwhile: a run started again is the newest of its
# group, and would cancel the one of the new head.
resume() {
  local told id attempt
  told="$(told "$1")"
  while read -r id attempt; do
    if grep -qF "$(marker "$2" "$id" "$attempt")" <<< "$told"; then
      if [ "$(gh api "$REPO/pulls/$1" --jq .head.sha)" != "$2" ]; then
        echo "#$1 has a new head: leave $id"
        return
      fi
      echo "#$1 conflicts with nothing now: start $id again"
      gh api --silent -X POST "$REPO/actions/runs/$id/rerun"
    fi
  done <<< "$3"
}

pulls="$(open_pull_requests)"
if [ -z "$pulls" ]; then
  exit
fi
refs=("+refs/heads/$BASE:refs/void/base" "+refs/heads/gh-readonly-queue/$BASE/*:refs/void/queue/*")
# A fetch fails for one ref that is not there, and GitHub can take hours to show
# that of a new pull request: the others do not wait for it.
shown="$(git ls-remote origin 'refs/pull/*/head' | cut -f2)"
while read -r number _; do
  if grep -qxF "refs/pull/$number/head" <<< "$shown"; then
    refs+=("+refs/pull/$number/head:refs/void/pull/$number")
  fi
done <<< "$pulls"
# GitHub turns a fetch away now and then.
for pause in 5 20 0; do
  if git fetch --quiet --prune --no-tags origin "${refs[@]}"; then
    break
  elif ((pause == 0)); then
    exit 1
  fi
  sleep "$pause"
done
live="$(runs queued pending in_progress)"
cancelled="$(runs cancelled)"

while read -r number head; do
  # Pushed to since, or not shown yet: a later run looks at it.
  if [ "$(git rev-parse --quiet --verify "refs/void/pull/$number")" != "$head" ]; then
    continue
  fi
  running="$(on_head "$head" "$live")"
  stopped="$(on_head "$head" "$cancelled")"
  if [ -z "$running$stopped" ]; then
    continue
  fi
  with="$(obstacle "$number" "$head")"
  if [ -n "$with" ] && [ -n "$running" ]; then
    stop "$number" "$head" "$with" "$running"
  elif [ -z "$with" ] && [ -n "$stopped" ]; then
    resume "$number" "$head" "$stopped"
  fi
done <<< "$pulls"
