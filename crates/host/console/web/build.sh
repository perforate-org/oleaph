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

# get NAME SHA256: downloads and unpacks a part of the release into `$own`.
get() {
  curl -fsSL --retry 4 -o "$own/$1" \
    "https://github.com/longbridge/nsh/releases/download/v$VERSION/$1"
  echo "$2  $own/$1" | sha256sum --check --quiet
  tar -xzf "$own/$1" -C "$own"
  rm "$own/$1"
}

if [ -z "${NSH:-}" ]; then
  own="${XDG_CACHE_HOME:-$HOME/.cache}/oleaph/nsh-$VERSION"
  NSH="$own/nsh/bin/nsh"
  if [ ! -e "$own/whole" ]; then
    if [ "$(uname -sm)" != "Linux x86_64" ]; then
      echo "build.sh: install NSH $VERSION from https://nsh.dev and set NSH to it" >&2
      exit 1
    fi
    mkdir -p "$own"
    get nsh-linux-x86_64.tar.gz 2458511b198e31e2c561a5ca4ac34bc84d0f4bcf3359eff6980d3c23385087b5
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
cp -r "$made"/*/. dist/
# What highlights code and sets formulas, which the console shows none of.
rm -f dist/nsh-syntaxes.* dist/nsh-math.*
