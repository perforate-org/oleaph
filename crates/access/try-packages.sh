#!/usr/bin/env bash
# Installs the tarballs and the wheel of a directory as a user would, away
# from this repository's sources, and runs the clients' tests on what was
# installed, against the node `OLEAPH_BIN` names.
#
#     OLEAPH_BIN=target/release/oleaph crates/access/try-packages.sh <directory>
set -euo pipefail

packages=$(cd "$1" && pwd)
access=$(cd "$(dirname "$0")" && pwd)
OLEAPH_BIN=$(cd "$(dirname "$OLEAPH_BIN")" && pwd)/$(basename "$OLEAPH_BIN")
export OLEAPH_BIN

room=$(mktemp -d)
trap 'rm -rf -- "${room:?}"' EXIT

echo "== @oleaph/client"
mkdir "$room/node"
cd "$room/node"
mkdir -p ts/http
# The tests import the client by its source: here that is what was installed.
echo 'export * from "@oleaph/client";' > ts/index.ts
echo 'export * from "@oleaph/client/http";' > ts/http/index.ts
cp -R "$access/napi/test" test
# These look inside the client, at what a package does not show.
rm test/frame.test.ts test/query.test.ts
# It needs a runtime that is not on every platform.
rm -r test/edge test/edge.test.ts test/page test/page.browser.ts
echo '{ "private": true, "type": "module" }' > package.json
# Where a virtual environment keeps its programs.
programs=bin
libc=gnu
if [ -f /etc/alpine-release ]; then libc=musl; fi
# As Node says, since a shell on Windows may itself be emulated.
here=$(node -p 'process.platform + "-" + process.arch')
case "$here" in
  linux-*) here+=-$libc ;;
  win32-*) here+=-msvc programs=Scripts ;;
  darwin-*) ;;
  *) echo "no package for this machine" >&2; exit 1 ;;
esac
# Of the platforms' packages the registry would offer, the one that fits: npm
# goes without the others, which are optional.
npm install --no-audit --no-fund \
  "$packages"/oleaph-data-*.tgz \
  "$packages"/oleaph-signer-*.tgz \
  "$packages"/oleaph-client-[0-9]*.tgz \
  "$packages"/oleaph-client-"$here"-*.tgz
npm install --no-audit --no-fund --save-dev typescript@7 @types/node@22 \
  @opentelemetry/{context-async-hooks,sdk-metrics,sdk-trace-base}@2
node_modules/.bin/tsc --noEmit --strict --module nodenext --target es2023 \
  --lib es2023,esnext.array,dom --types node --allowImportingTsExtensions --erasableSyntaxOnly test/*.ts
node --test test/*.test.ts

echo "== oleaph"
mkdir -p "$room/python/access/python" "$room/python/access/data" "$room/python/disk/graph"
cd "$room/python/access/python"
cp -R "$access/python/tests" tests
# The layouts that every language's tests read.
cp -R "$access/data/tests" "$room/python/access/data/tests"
cp -R "$access/../disk/graph/tests" "$room/python/disk/graph/tests"
"$(command -v python3 || command -v python)" -m venv venv
# What the tests use of their own. The client itself brings nothing along.
venv/$programs/python -m pip install --quiet --disable-pip-version-check \
  pytest "pydantic>=2.13" "opentelemetry-sdk>=1.40"
venv/$programs/python -m pip install --quiet --disable-pip-version-check --no-index --find-links "$packages" oleaph
venv/$programs/python -m pytest -q
