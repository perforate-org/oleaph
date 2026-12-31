#!/usr/bin/env bash
# Checks that nobody but those in .github/authors wrote the commits of a
# branch, or is named in them as a co-author. GitHub lists as contributors
# whoever has the address on their account: a commit by `x <x@x>` once put a
# stranger there, and only a rewrite of main took them off.
#
# Usage: .github/authors.sh BASE HEAD [own|fork]
#
# Looks at the commits of HEAD that BASE does not have. On a branch of this
# repository, `own`, an unknown address fails. From a `fork` everyone is
# welcome, and nothing fails but the history from before that rewrite, which
# would bring the commit back, along with a second copy of each after it.
set -euo pipefail

readonly BEFORE_REWRITE=3fb9aaae42875b8af72bf54160e5bd4928a40938
commits="$(git rev-list "$1..$2")"
known="$(grep -v '^#' "$(dirname "$0")/authors")"
failed=0

if grep -qxF "$BEFORE_REWRITE" <<< "$commits"; then
  echo "::error::This branch holds main as it was before its history was rewritten. Put your own commits on today's main (git rebase --onto origin/main <the main you started from>), and push that."
  exit 1
fi
[ "${3:-own}" = own ] || exit 0

# "commit address" for the author and each co-author of each commit.
while read -r commit address; do
  if [ -n "$commit" ] && ! grep -qxiF -- "$address" <<< "$known"; then
    echo "::error::$commit names $address, whom .github/authors does not have. Correct the commit (git commit --amend --reset-author, or its Co-authored-by line), or add the address if it is right."
    failed=1
  fi
done <<< "$(git log "$1..$2" --format='commit %h%n%ae%n%(trailers:key=Co-authored-by,valueonly)' |
  awk '$1 == "commit" { commit = $2; next } NF { gsub(/.*<|>.*/, ""); print commit, $0 }' | sort -u)"
exit "$failed"
