#!/usr/bin/env bash
# Checks and makes the web app, into `dist`, which the crate builds in.
#
# Usage: build.sh
#
# It needs Node 22, and gets NSH itself: this release of it, into the user's
# cache, unless `NSH` names the program.
set -euo pipefail
cd "$(dirname "$0")"

VERSION=0.11.1

# hash_of FILE: its SHA-256. macOS names the tool `shasum`.
hash_of() {
  if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

# get NAME SHA256: downloads and unpacks a part of the release into `$own`.
# A plain `--retry` does not try again after a reset connection.
get() {
  curl -fsSL --retry 4 --retry-all-errors -o "$own/$1" \
    "https://github.com/longbridge/nsh/releases/download/v$VERSION/$1"
  if [ "$(hash_of "$own/$1")" != "$2" ]; then
    echo "build.sh: $1 is not the file that this script expects" >&2
    exit 1
  fi
  tar -xzf "$own/$1" -C "$own"
  rm "$own/$1"
}

if [ -z "${NSH:-}" ]; then
  own="${XDG_CACHE_HOME:-$HOME/.cache}/oleaph/nsh-$VERSION"
  NSH="$own/nsh/bin/nsh"
  if [ ! -e "$own/whole" ]; then
    mkdir -p "$own"
    case "$(uname -sm)" in
      "Linux x86_64")
        get nsh-linux-x86_64.tar.gz 2458511b198e31e2c561a5ca4ac34bc84d0f4bcf3359eff6980d3c23385087b5
        ;;
      "Darwin arm64")
        get nsh-macos-arm64.tar.gz d9256eac09a4ace10a65efadf1b0251a7bd8da655676c7fa828d42bcad7ecbbd
        ;;
      "Darwin x86_64")
        get nsh-macos-x86_64.tar.gz e55aea7dc651340f83a15d0a3e35955ccd40bd8e31e25bb5a3bed71bae8aa607
        ;;
      *)
        echo "build.sh: install NSH $VERSION from https://nsh.dev and set NSH to it" >&2
        exit 1
        ;;
    esac
    get nsh-web.tar.gz ff93fe790e0443219fe157598dee6bf35bc5cd7c7b6cfbd9a352f2ad72d613f3
    touch "$own/whole"
  fi
fi

npm ci --no-audit --no-fund --prefix ../../../access/http/js
npm ci --no-audit --no-fund
npm run check
npm run host
"$NSH" check
"$NSH" test --web-host tests/node.js
made="$(mktemp -d)"
trap 'rm -rf "$made"' EXIT
"$NSH" package App.tsx --target web --out "$made"
find dist -mindepth 1 ! -name .gitignore -delete
cp -R "$made"/*/. dist/
# What highlights code and sets formulas, which the console shows none of.
rm -f dist/nsh-syntaxes.* dist/nsh-math.*

# The licenses of what is in there, for whoever passes the node on: a file
# that is no part of the site, by its name.
while read -r file what; do
  printf '\n%s\n%s\n%s\n\n' "$(printf '=%.0s' {1..80})" "$what" "$(printf '=%.0s' {1..80})"
  cat "$file"
done > dist/LICENSES << END
fonts/LICENSE Geist, the console's typeface
components/console/LICENSE-lucide Lucide, the console's icons
lib/ui/LICENSE The console's components
../../../../LICENSE-APACHE NSH $VERSION, which draws the console
$(echo dist/browser.*/LICENSES.txt) What NSH carries
$(for file in ../../../access/http/js/node_modules/@noble/*/LICENSE; do
  package="$(dirname "$file")"
  echo "$file @noble/$(basename "$package"), with which the console signs"
done)
END
