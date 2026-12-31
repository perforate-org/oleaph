#!/usr/bin/env bash
# Builds what oleaph-go carries, which is not kept in the repository, into internal/build/kept: the
# piece in Rust, and the WIT of what an app imports and exports.
#
# Needs the wasm32-wasip1 target of the pinned toolchain, and Go.
set -euo pipefail
cd "$(dirname "$0")"
kept=internal/build/kept
target="${CARGO_TARGET_DIR:-$PWD/piece/target}"
CARGO_TARGET_DIR="$target" cargo build --locked --release --target wasm32-wasip1 --manifest-path piece/Cargo.toml
rm -rf "$kept"
mkdir -p "$kept/wit/deps"
cp "$target/wasm32-wasip1/release/oleaph-go-piece.wasm" "$kept/piece.wasm"
cp wit/app.wit "$kept/wit/"
cp ../wasm/wit/db.wit "$kept/wit/deps/"
# WASI as the bindings of the package wasihttp have it.
go mod download go.bytecodealliance.org/wasi
cp -r "$(go list -m -f '{{.Dir}}' go.bytecodealliance.org/wasi)"/wit/deps/*-0.2.8 "$kept/wit/deps/"
chmod -R u+w "$kept"
