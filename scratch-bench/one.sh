#!/bin/bash
# one.sh <name>=<rev>: builds a node of that revision to /root/bins/<name>.
set -euo pipefail
cd /root; export DEBIAN_FRONTEND=noninteractive; mkdir -p bins
apt-get -o DPkg::Lock::Timeout=300 update -q >/dev/null
apt-get -o DPkg::Lock::Timeout=300 install -yq build-essential pkg-config clang cmake git curl >/dev/null
[ -x .cargo/bin/cargo ] || curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal >/dev/null 2>&1
. .cargo/env
[ -d oleaph ] || git clone -q https://github.com/perforate-org/oleaph
cd oleaph; git checkout -qf "${1#*=}"
if [ "${1%%=*}" = diag ]; then git apply /root/diag.patch; fi
cargo build --release -p oleaph-node 2>&1 | tail -1
cp target/release/oleaph "/root/bins/${1%%=*}"; echo "built $1"
