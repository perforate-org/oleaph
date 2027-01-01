#!/usr/bin/env bash
# Builds the Go apps the tests call into tests/go-*.wasm, with the SDK of crates/procedures/go.
#
# Needs what crates/procedures/go/build.sh does.
set -euo pipefail
cd "$(dirname "$0")"
../../../go/build.sh
for app in app space chi echo gin fetch; do
  go tool oleaph-go build "./$app" "../go-$app.wasm"
done
# A program that draws a secret as it is built is refused, by the name of its package.
if said="$(go tool oleaph-go build ./draws /dev/null 2>&1)"; then
  echo "a secret that is the same in every copy was let into an app" >&2
  exit 1
fi
grep -q "crypto/rand" <<< "$said" || { echo "$said" >&2; exit 1; }
