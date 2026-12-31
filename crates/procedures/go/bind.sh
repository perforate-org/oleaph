#!/usr/bin/env bash
# Writes internal/db, the bindings of the interface oleaph:db/keys, anew: after a change of
# crates/procedures/wasm/wit/db.wit. With --check, fails if they are not up to date.
set -euo pipefail
cd "$(dirname "$0")"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT
mkdir -p "$dir/wit/deps"
cp ../wasm/wit/db.wit "$dir/wit/deps/"
printf 'package local:app;\nworld app { import oleaph:db/keys@0.1.0; }\n' > "$dir/wit/app.wit"
# Not in this module: it would name the interfaces of what the module requires too.
(cd "$dir" && go run github.com/bytecodealliance/componentize-go@v0.5.4 -d wit -w app bindings \
  --output db --pkg-name github.com/perforate-org/oleaph-go/internal/db)
kept=internal/db/imports/oleaph_db_keys
made="$dir/db/imports/oleaph_db_keys"
gofmt -w "$made"
if [ "${1:-}" = --check ]; then
  diff -r "$made" "$kept"
else
  rm -rf "$kept"
  mkdir -p "$(dirname "$kept")"
  cp -r "$made" "$kept"
fi
