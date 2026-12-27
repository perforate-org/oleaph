#!/usr/bin/env bash
# Checks that each crate here is the published one with its patch and nothing
# else. The published crate is the one Cargo.lock has the checksum of.
#
#   vendor/check.sh            checks the crates against their patches
#   vendor/check.sh --write    writes the patches from the crates
#   vendor/check.sh --newest   checks that no newer version was published, and
#                              that the version here was not yanked
#
# Needs curl, jq, patch, diff and sha256sum.
set -euo pipefail

mode="${1:-}"
cd "$(dirname "$0")"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

fail() {
  echo "$1" >&2
  exit 1
}

for directory in */; do
  crate="${directory%/}"
  ours="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$crate/Cargo.toml" | head -n 1)"
  version="${ours%%+*}"

  if [ "$mode" = --newest ]; then
    # The index keeps a crate at the first two and the next two letters of
    # its name, one version a line, in the order they were published.
    curl --fail --silent --show-error --retry 3 \
      "https://index.crates.io/${crate:0:2}/${crate:2:2}/$crate" > "$work/index"
    newest="$(jq -rs 'map(select(.yanked | not)) | last | .vers' "$work/index")"
    [ "$newest" = "$version" ] \
      || fail "$crate $newest is out (or $version was yanked): see vendor/README.md"
    echo "$crate $version is the newest"
    continue
  fi

  checksum="$(grep -A 3 "^name = \"$crate\"\$" ../Cargo.lock \
    | grep -A 2 "^version = \"$version\"\$" \
    | sed -n 's/^checksum = "\(.*\)"$/\1/p')"
  [ -n "$checksum" ] || fail "Cargo.lock has no published $crate $version"
  curl --fail --silent --show-error --location --retry 3 --output "$work/$crate.crate" \
    "https://static.crates.io/crates/$crate/$crate-$version.crate"
  echo "$checksum  $work/$crate.crate" | sha256sum --check --quiet
  mkdir "$work/a"
  tar --extract --gzip --file "$work/$crate.crate" --directory "$work/a" --strip-components 1

  if [ "$mode" = --write ]; then
    cp -r "$crate" "$work/b"
    # diff says 1 where the two differ. Its headers bear times, which would
    # change the patch every time.
    (cd "$work" && diff --recursive --unified --new-file a b || [ $? = 1 ]) \
      | sed -E 's/^((---|\+\+\+) [^\t]*)\t.*/\1/; /^diff /d' > "$crate.patch"
  fi
  patch --quiet --strip 1 --directory "$work/a" < "$crate.patch"
  diff --recursive --brief "$work/a" "$crate" \
    || fail "$crate is not $crate $version with $crate.patch"
  rm -r "$work/a" "$work/b" 2> /dev/null || true
  echo "$crate $ours is $version with its patch"
done
