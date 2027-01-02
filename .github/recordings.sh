#!/usr/bin/env bash
# What the nodes of the tests do, recorded, and played again elsewhere: each
# entry has to come to the same (crates/node/tests/console/doors/recording.rs).
#
#   recordings.sh record <folder> [<nextest option>...]
#   recordings.sh play <folder> [<nextest option>...]
#   recordings.sh last <folder> [<nextest option>...]
#
# `last` plays what the last release recorded, which it takes to the folder.
# `play` notes what each entry came to where that is not noted yet.
set -euo pipefail

if (($# < 2)); then
  sed -n '5,7s/^# *//p' "$0" >&2
  exit 2
fi
what=$1
export OLEAPH_RECORDINGS=$2
shift 2
if (($# == 0)); then
  set -- -p oleaph-node --locked
fi

record() {
  mkdir -p "$OLEAPH_RECORDINGS"
  # Left out are a test that looks for what a node without an archive does not
  # tell, one of bodies that an archive keeps longer, one that brings a node
  # another's shards, and one of how long a node with no quorum takes to answer.
  cargo-nextest nextest run "$@" --no-fail-fast -E '
    package(oleaph-node) & (
      (binary(console) - test(/^a_node_serves_its_metrics$|^apps::disuse::|^engine::an_engine_goes_on_from|^quorum::a_node_whose_quorum_is_gone/))
      | test(/commands_that_few_give/))'
}

play() {
  cargo-nextest nextest run "$@" --run-ignored only -E 'package(oleaph-node) & binary(recordings)'
}

# The version that was released last: trial versions go together with no other
# (docs/install.md).
last() {
  local tag
  tag=$(gh api "repos/$GITHUB_REPOSITORY/releases?per_page=100" --jq '
    map(select((.tag_name | startswith("node-v")) and (.draft or .prerelease | not))) | .[0].tag_name // ""')
  if [[ -z $tag ]]; then
    echo "no release but trial versions yet"
    return
  fi
  mkdir -p "$OLEAPH_RECORDINGS"
  gh release download "$tag" --repo "$GITHUB_REPOSITORY" --pattern recordings.tar.zst --output - |
    tar --zstd -xf - -C "$OLEAPH_RECORDINGS"
  play "$@"
}

case "$what" in
  record | play | last) "$what" "$@" ;;
  *) echo "$0: no $what" >&2; exit 2 ;;
esac
