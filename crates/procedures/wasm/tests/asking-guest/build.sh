#!/usr/bin/env bash
# Builds the app into tests/asking.wasm, and the engine that the tests have
# it carry into tests/asked.wasm.
#
# Needs the wasm32-unknown-unknown target of the pinned toolchain and
# wasm-tools (`cargo install wasm-tools --locked`). A small stack and
# initial memory keep each call's instances small.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
cd "$here"
build() {
  RUSTFLAGS="-C link-arg=-zstack-size=16384 -C link-arg=--initial-memory=131072" \
    cargo build --release --target wasm32-unknown-unknown \
    --target-dir "$here/target" --features "$1"
  wasm-tools component new \
    "$here/target/wasm32-unknown-unknown/release/oleaph_asking_guest.wasm" \
    -o "$here/../$2.wasm"
}
build app asking
build engine asked
