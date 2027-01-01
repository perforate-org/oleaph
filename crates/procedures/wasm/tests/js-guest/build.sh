#!/usr/bin/env bash
# Builds the JS apps the tests call into tests/js-guest.wasm and tests/js-fetch.wasm, with the SDK
# of crates/procedures/js, whose engine for GQL it builds first.
#
# Needs what crates/procedures/engine/build.sh does.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here"
../../../engine/build.sh ../../../js/engine.wasm
# npm installs what a linked package needs in no other package's stead.
for package in ../../../../access/data/js ../../../js; do
  (cd "$package" && npm ci --no-audit --no-fund)
done
npm ci --no-audit --no-fund
npx oleaph-js build app.ts ../js-guest.wasm --locales en,ja
npx oleaph-js build fetch.ts ../js-fetch.wasm
