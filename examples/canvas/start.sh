#!/usr/bin/env bash
# Builds the node and the app, then runs four nodes and the room to break
# them in, until Ctrl+C. `OLEAPH_BIN` names a built `oleaph`; without it, one
# is built.
set -euo pipefail
cd "$(dirname "$0")"

for tool in cargo node npm; do
  command -v "$tool" >/dev/null || { echo "$tool is needed: see README.md" >&2; exit 1; }
done
if ! node -e 'const [major, minor] = process.versions.node.split("."); process.exit(major > 22 || (major == 22 && minor >= 18) ? 0 : 1)'; then
  echo "Node.js 22.18 or later is needed, and this is $(node --version)" >&2
  exit 1
fi

if [ -z "${OLEAPH_BIN:-}" ]; then
  cargo build --release -p oleaph-node
  target=$(cargo metadata --no-deps --format-version 1 | grep -o '"target_directory":"[^"]*"' | cut -d'"' -f4)
  OLEAPH_BIN=$target/release/oleaph
fi
# The app is a program of its own, of a target that Rust adds once.
if command -v rustup >/dev/null; then (cd app && rustup target add wasm32-wasip2); fi
(cd app && cargo build --release --target wasm32-wasip2 --target-dir target)
[ -d node_modules ] || npm ci --omit=dev --no-audit --no-fund
exec node main.ts --oleaph "$OLEAPH_BIN" --app app/target/wasm32-wasip2/release/oleaph-canvas.wasm "$@"
