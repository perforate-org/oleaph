#!/usr/bin/env bash
# Builds the HTTP handler the tests call into tests/web-guest.wasm.
#
# Needs the wasm32-wasip2 target of the pinned toolchain.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here"
cargo build --release --target wasm32-wasip2 --target-dir "$here/target"
cp "$here/target/wasm32-wasip2/release/oleaph-wasm-web-guest.wasm" "$here/../web-guest.wasm"
