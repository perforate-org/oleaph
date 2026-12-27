#!/usr/bin/env bash
# Runs a cluster of one node for the examples, until it is told `quit` or
# interrupted. What it keeps is in `.cluster`, beside this file: remove that
# to start over.
#
# `OLEAPH_BIN` names a built `oleaph`; without it, one is built.
set -euo pipefail
cd "$(dirname "$0")"

if [ -z "${OLEAPH_BIN:-}" ]; then
  cargo build -p oleaph-node
  target=$(cargo metadata --no-deps --format-version 1 | grep -o '"target_directory":"[^"]*"' | cut -d'"' -f4)
  OLEAPH_BIN=$target/debug/oleaph
fi

listen=127.0.0.1:7001
# A directory each for the secrets of the node and of the client. A node talks
# only to those whose public keys it is given, and a client knows it by its own.
node_key=$("$OLEAPH_BIN" key .cluster/node)
client_key=$("$OLEAPH_BIN" key .cluster/client)
# Where the examples find the node.
echo "1=$listen,$node_key" > .cluster/peer

# --found makes a new cluster, rather than waiting to be let into one.
exec "$OLEAPH_BIN" run --id 1 --dir .cluster/node --listen "$listen" --client "$client_key" --found
