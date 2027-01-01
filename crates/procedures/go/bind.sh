#!/usr/bin/env bash
# Writes internal/db, the bindings of what an app has of oleaph:db, anew: after a change of
# crates/procedures/wasm/wit/db.wit or of wit/db-world.wit. With --check, fails if they are not up to
# date.
set -euo pipefail
cd "$(dirname "$0")"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT
mkdir -p "$dir/wit/deps"
cp ../wasm/wit/db.wit "$dir/wit/deps/"
cp wit/db-world.wit "$dir/wit/app.wit"
# Not in this module: it would name the interfaces of what the module requires too.
(cd "$dir" && go run github.com/bytecodealliance/componentize-go@v0.5.4 -d wit -w app bindings \
  --output db --pkg-name github.com/perforate-org/oleaph-go/internal/db)
rm "$dir"/db/go.mod "$dir"/db/go.sum 2> /dev/null || true
gofmt -w "$dir/db"
# What the exports run is not generated.
if [ "${1:-}" = --check ]; then
  diff -r --exclude export_wit_world "$dir/db" internal/db
else
  rm -rf internal/db/imports internal/db/exports/wit_exports
  cp -r "$dir/db/." internal/db/
fi
