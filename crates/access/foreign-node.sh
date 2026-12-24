#!/usr/bin/env bash
# Lays out in a directory what runs a node built for glibc on a Linux without
# it, such as Alpine: the node, the libraries it is linked to, and a script
# `oleaph` that starts it with them.
#
#     crates/access/foreign-node.sh target/release/oleaph <directory>
set -euo pipefail

node=$1
room=$2
mkdir -p "$room"
cp "$node" "$room/node"
ldd "$node" | grep -o '/[^ ]*' | xargs -I{} cp -L {} "$room/"
loader=$(basename "$(ldd "$node" | grep -o '/[^ ]*ld-linux[^ ]*')")
cat > "$room/oleaph" <<SCRIPT
#!/bin/sh
here=\$(dirname "\$(readlink -f "\$0")")
exec "\$here/$loader" --library-path "\$here" "\$here/node" "\$@"
SCRIPT
chmod +x "$room/oleaph"
