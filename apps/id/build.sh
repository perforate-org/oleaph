#!/usr/bin/env bash
# Builds Oleaph ID as an app, into apps/id/app/target/oleaph-id.wasm.
#
# It needs Node 22 and the wasm32-wasip2 target of the pinned toolchain.
set -euo pipefail
cd "$(dirname "$0")"

for package in ../../crates/access/http/js web; do
  npm ci --no-audit --no-fund --prefix "$package"
done
npm run --prefix web check
npm run --prefix web build
(cd app && cargo build --release --locked --target wasm32-wasip2 --target-dir target)
cp app/target/wasm32-wasip2/release/oleaph-id.wasm app/target/oleaph-id.wasm
