#!/usr/bin/env bash
# Builds the client that pages and programs at the edge run, as WebAssembly, into
# `web/`, by the cargo profile that it is given: `web` to ship, `dev` to
# try. It needs `cargo install --locked wasm-bindgen-cli`, of the version that
# Cargo.lock has of `wasm-bindgen`.
set -euo pipefail
cd "$(dirname "$0")/.."

profile=$1
target=wasm32-unknown-unknown
cargo build --locked --package oleaph-web-client --target "$target" --profile "$profile"
built=$(cargo metadata --no-deps --format-version 1 | jq --raw-output .target_directory)
# Cargo names the directory of `dev` otherwise.
wasm-bindgen --target web --remove-name-section --out-dir web \
  "$built/$target/${profile/#dev/debug}/oleaph_web_client.wasm"
