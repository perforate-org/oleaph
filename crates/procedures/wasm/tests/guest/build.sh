#!/usr/bin/env bash
# Builds the procedures the tests call into tests/guest.wasm.
#
# Needs the wasm32-unknown-unknown target of the pinned toolchain and
# wasm-tools (`cargo install wasm-tools --locked`). A small stack and
# initial memory keep each call's instance small, so that the pool zeroes
# little when it ends.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here"
RUSTFLAGS="-C link-arg=-zstack-size=16384 -C link-arg=--initial-memory=131072" \
  cargo build --release --target wasm32-unknown-unknown --target-dir "$here/target"
wasm-tools component new \
  "$here/target/wasm32-unknown-unknown/release/oleaph_wasm_guest.wasm" \
  -o "$here/../guest.wasm"
