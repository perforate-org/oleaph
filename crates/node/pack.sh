#!/usr/bin/env bash
# Packs a built node with its licenses, as it is downloaded. Prints the archive,
# `oleaph-<version>-<target>.tar.gz`. Needs cargo-about.
#
#     crates/node/pack.sh target/release/oleaph <target> <directory>
set -euo pipefail

binary=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
if [ -f "$binary.exe" ]; then binary+=.exe; fi
target=$2
mkdir -p "$3"
to=$(cd "$3" && pwd)
cd "$(dirname "$0")/../.."

version=$("$binary" --version | tr -d '\r' | cut -d' ' -f2)
name=oleaph-$version-$target
room=$(mktemp -d)
trap 'rm -rf -- "${room:?}"' EXIT
mkdir "$room/$name"
cp "$binary" LICENSE-APACHE LICENSE-MIT "$room/$name"

# What it links, and then what it carries that is no crate of its own.
web=crates/host/console/web
licenses=$room/$name/THIRD-PARTY-LICENSES.txt
cargo about generate --fail --locked -c crates/node/about.toml -m crates/node/Cargo.toml about.hbs > "$licenses"
while read -r file what; do
  printf '\n%s\n%s\n%s\n\n' "$(printf '=%.0s' {1..80})" "$what" "$(printf '=%.0s' {1..80})"
  cat "$file"
done >> "$licenses" << END
crates/node/LICENSE-lua Lua
$web/fonts/LICENSE Geist, the console's typeface
$web/components/console/LICENSE-lucide Lucide, the console's icons
$web/lib/ui/LICENSE The console's components
END

tar czf "$to/$name.tar.gz" -C "$room" "$name"
echo "$to/$name.tar.gz"
