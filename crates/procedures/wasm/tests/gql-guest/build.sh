#!/usr/bin/env bash
# Builds the app that asks GQL into tests/gql-guest.wasm, and the engine it
# is given to carry into tests/engine.wasm.
#
# Needs the wasm32-unknown-unknown target of the pinned toolchain and
# wasm-tools (`cargo install wasm-tools --locked`).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
"$here/../../../engine/build.sh" "$here/../engine.wasm"
cd "$here"
cargo build --release --target wasm32-unknown-unknown --target-dir "$here/target"
wasm-tools component new \
  "$here/target/wasm32-unknown-unknown/release/oleaph_gql_guest.wasm" \
  -o "$here/../gql-guest.wasm"
