#!/usr/bin/env bash
# Builds the engine as a component: build.sh <out.wasm>
#
# Needs the wasm32-unknown-unknown target of the pinned toolchain and
# wasm-tools (`cargo install wasm-tools --locked`).
set -euo pipefail
out="$(realpath -m "$1")"
cd "$(dirname "$0")/../../.."
cargo build -p oleaph-engine --profile component \
  --target wasm32-unknown-unknown
target="${CARGO_TARGET_DIR:-target}"
wasm-tools component new \
  "$target/wasm32-unknown-unknown/component/oleaph_engine.wasm" -o "$out"
