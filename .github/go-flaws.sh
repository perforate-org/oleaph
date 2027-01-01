#!/usr/bin/env bash
# Opens a pull request that has apps in Go built with the version of Go that mends the one they are built
# with, or an issue if the edits of `crates/procedures/go/internal/toolchain` do not fit that one.
#
# Usage: .github/go-flaws.sh DIRECTORY
#
# DIRECTORY holds what the job before found: `flaws.md`, which says what is wrong, `change.diff`, empty if
# there is no change to make, and `why.txt`, why there is none.
#
# It needs `gh` and `git` with a token that may write to branches, issues and pull requests,
# GITHUB_REPOSITORY and RUN_URL.
set -euo pipefail
cd "$(dirname "$0")/.."

readonly FOUND="$1" REPO="repos/$GITHUB_REPOSITORY"
# All that a renewal may change: what else the diff has is not taken.
readonly FILES=(crates/procedures/go/README.md crates/procedures/go/internal/toolchain/edits.go)

if [ ! -s "$FOUND/flaws.md" ]; then
  echo "the Go that apps are built with has no flaw that is known"
  exit 0
fi

# tell TITLE WHY: opens an issue, unless one of that title is open.
tell() {
  local number
  number="$(gh api --paginate "$REPO/issues?state=open&per_page=100" \
    | jq -rs --arg title "$1" '[.[][] | select(.title == $title) | .number][0] // empty')"
  if [ -n "$number" ]; then
    echo "#$number tells of it already"
    return
  fi
  gh api --silent "$REPO/issues" -f title="$1" -f body="Apps in Go are built with a version of Go that has flaws:

$(cat "$FOUND/flaws.md")

$2

Run: $RUN_URL"
}

if [ ! -s "$FOUND/change.diff" ]; then
  tell "Apps in Go wait for a mended Go" "\`go run ./internal/toolchain/renew\` in \`crates/procedures/go\` could not take the version that mends them:

\`\`\`text
$(cat "$FOUND/why.txt")
\`\`\`

If an edit no longer fits, change it in \`internal/toolchain/edits.go\` until it does, and run it again."
  exit 0
fi

git apply "${FILES[@]/#/--include=}" "$FOUND/change.diff"
version="$(sed -n 's/^const Go = "\(go[0-9.]*\)"$/\1/p' crates/procedures/go/internal/toolchain/edits.go)"
readonly BRANCH="security/${version:?}"
if git ls-remote --exit-code origin "refs/heads/$BRANCH" > /dev/null; then
  echo "$BRANCH is there already"
  exit 0
fi
git config user.name "github-actions[bot]"
git config user.email "41898282+github-actions[bot]@users.noreply.github.com"
git commit --quiet --message "Build Go apps with $version, which mends flaws of Go" -- "${FILES[@]}"
git push --quiet origin "HEAD:refs/heads/$BRANCH"
if ! gh api --silent "$REPO/pulls" -f title="Build Go apps with $version, which mends flaws of Go" \
  -f head="$BRANCH" -f base=main -f body="$(cat "$FOUND/flaws.md")

CI starts once someone approves it below: it builds the apps of the tests with the new version, and compares what they answer. Once this is merged, publish a patch release of \`oleaph-go\`, so that apps are rebuilt.

Run: $RUN_URL"; then
  # As where the repository lets no workflow open a pull request.
  tell "Apps in Go wait for a mended Go" "The change is on the branch \`$BRANCH\`: open a pull request of it."
fi
