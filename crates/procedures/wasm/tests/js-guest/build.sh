#!/usr/bin/env bash
# Builds the JS app the tests call into tests/js-guest.wasm, with the SDK
# of crates/procedures/js, whose engine for GQL it builds first.
#
# Needs what crates/procedures/engine/build.sh does.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here"
../../../engine/build.sh ../../../js/engine.wasm
(cd ../../../js && npm ci --no-audit --no-fund)
npm ci --no-audit --no-fund
npx oleaph-js build app.ts ../js-guest.wasm
