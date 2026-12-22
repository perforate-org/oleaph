#!/usr/bin/env bash
# Builds the Express app the tests call into tests/js-node.wasm, with the SDK
# of crates/procedures/js.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here"
(cd ../../../js && npm ci --no-audit --no-fund)
npm ci --no-audit --no-fund
npx oleaph-js build app.ts ../js-node.wasm --files public
