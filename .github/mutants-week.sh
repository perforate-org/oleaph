#!/usr/bin/env bash
# Puts the tree at the commit whose mutants this week's nights test between
# them, and says which night of the seven this is, from 0, as the step's
# output `night`.
#
# One commit for the week: which mutant falls in which of the parts changes with
# every mutant added before it in its crate, so over a main that moves, seven
# parts of seven commits would leave out a third of them. A miss that a night
# finds may be fixed on main already.
#
# The scripts stay those of the commit that the workflow runs at.
set -euo pipefail

main() {
  cd "$(dirname "$0")/.."
  local evening night monday commit
  # A run is of the evening it was due (18:23 UTC), however late GitHub starts
  # it and its jobs.
  evening="$(date -u -d "${NOW:-now} - 18 hours" +%F)"
  night="$(($(date -u -d "$evening" +%u) - 1))"
  monday="$(date -u -d "$evening - $night days" +%F)"
  # From hours before the first night: a merge takes up to three from its
  # commit's date to land on main.
  commit="$(git rev-list -1 --first-parent --before="${monday}T12:00:00Z" HEAD)"
  git checkout --quiet --detach "$commit"
  git checkout --quiet "$GITHUB_SHA" -- .github
  echo "night $night of the week of $monday: $commit"
  echo "night=$night" >> "$GITHUB_OUTPUT"
}

main
