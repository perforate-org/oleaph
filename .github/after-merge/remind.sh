#!/usr/bin/env bash
# Tells a pull request that was just opened of the mutants that ones merged from
# the same branch left, and that are still to be caught.
#
# Usage: .github/after-merge/remind.sh NUMBER BRANCH
#
# tell.sh tells the author on the pull request that is open from the branch
# then. Where none is, it can only do so on the merged one, which nobody watches.
#
# It needs `gh` with a token that may read issues and write to pull requests,
# and GITHUB_REPOSITORY.
set -euo pipefail

readonly NUMBER="$1" BRANCH="$2"
readonly REPO="repos/$GITHUB_REPOSITORY"

# Those that the pull request names already are known to its author. tell.sh
# puts the branch in the body of an issue, between backticks.
left="$(gh api --paginate "$REPO/issues?state=open&labels=missed%20mutants&per_page=100" \
  | jq -rs --arg branch "(\`$BRANCH\`)" --arg own "$(gh api "$REPO/pulls/$NUMBER" --jq '.body // ""')" '
      [add[]
        | select(.user.login == "github-actions[bot]" and (.body // "" | contains($branch)))
        | .number
        | select("#\(.)(?![0-9])" as $named | $own | test($named) | not)
        | "#\(.)"]
      | join(", ")')"
if [ -z "$left" ]; then
  exit
fi
echo "#$NUMBER: $left"
gh api --silent "$REPO/issues/$NUMBER/comments" \
  -f body="**Mutants left**: what was merged from this branch before has mutants that no test catches: $left. Add the tests here or in the next pull request, and say \`Fixes\` and the issue's number."
