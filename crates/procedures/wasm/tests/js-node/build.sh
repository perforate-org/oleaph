#!/usr/bin/env bash
# Builds the Express app the tests call into tests/js-node.wasm, with the SDK
# of crates/procedures/js.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here"
# npm installs what a linked package needs in no other package's stead.
for package in ../../../../access/data/js ../../../js; do
  (cd "$package" && npm ci --no-audit --no-fund)
done
npm ci --no-audit --no-fund
npx oleaph-js build app.ts ../js-node.wasm --files public
