#!/bin/bash
# build2.sh <name>=<rev> x3: on the client machine, which builds the first, while the first two nodes build the others.
set -euo pipefail
cd /root; export DEBIAN_FRONTEND=noninteractive; H="10.77.0.11 10.77.0.12 10.77.0.13 10.77.0.14"
cloud-init status --wait >/dev/null || true
for h in $H; do ssh -o StrictHostKeyChecking=accept-new root@$h 'cloud-init status --wait >/dev/null; mkdir -p bins /tmp/led'; done
apt-get update -q >/dev/null; apt-get install -yq redis-tools python3 >/dev/null
curl -fsSL https://nodejs.org/dist/v24.24.0/node-v24.24.0-linux-x64.tar.xz | tar xJ -C /usr/local --strip-components=1
(cd kit/signer && npm ci --silent)
for h in 10.77.0.11 10.77.0.12; do scp -q kit/one.sh kit/diag.patch root@$h:; done; cp kit/diag.patch .
ssh root@10.77.0.11 bash one.sh "$2" & there=$!
ssh root@10.77.0.12 bash one.sh "$3" & also=$!
bash kit/one.sh "$1"
. ~/.cargo/env; (cd kit/fire && cargo build --release 2>&1 | tail -1 && cp target/release/fire /root/bins/)
wait $there; wait $also
scp -q root@10.77.0.11:bins/${2%%=*} bins/; scp -q root@10.77.0.12:bins/${3%%=*} bins/
for h in $H; do scp -q bins/* root@$h:bins/ & all="${all:-} $!"; done
for p in $all; do wait $p; done
echo BUILT
