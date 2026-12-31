#!/usr/bin/env bash
# Checks that each commit between $1 and $2 is signed off by who wrote or
# committed it, as CONTRIBUTING.md asks of a pull request from a fork. Merges
# are left out: they bring in no work of their own.
set -euo pipefail

if (($# != 2)); then
  echo "usage: $0 <base> <head>" >&2
  exit 2
fi

commits="$(git rev-list --no-merges "$1..$2")"
unsigned=0
for commit in $commits; do
  signers="$(git show -s --format='%(trailers:key=Signed-off-by,valueonly)' "$commit" |
    sed -n 's/.*<\(.*\)>.*/\1/p')"
  author="$(git show -s --format=%ae "$commit")"
  committer="$(git show -s --format=%ce "$commit")"
  if ! grep -qixF -e "$author" -e "$committer" <<< "$signers"; then
    git show -s --format='not signed off by its author or committer: %h %s' "$commit" >&2
    unsigned=1
  fi
done
if ((unsigned)); then
  echo "CONTRIBUTING.md says how: git rebase --signoff $1" >&2
fi
exit "$unsigned"
