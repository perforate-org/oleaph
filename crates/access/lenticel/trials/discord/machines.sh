#!/bin/sh
# Sets up the machines of HOSTS for trial.mjs: Ubuntu 24.04 on x86-64, reached as root over SSH.
#   HOSTS=192.0.2.1,192.0.2.2,192.0.2.3 OLEAPH=<a Linux build of oleaph> ./machines.sh
set -eu
cd "$(dirname "$0")"
NODE=node-v22.24.0-linux-x64
ssh_="ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new ${SSH_KEY:+-i $SSH_KEY}"
started=
for host in $(echo "$HOSTS" | tr , ' '); do
  (
    $ssh_ "root@$host" "mkdir -p trial/node && command -v nft && cd trial &&
      { [ -x node/bin/node ] || curl -fsSL https://nodejs.org/dist/v22.24.0/$NODE.tar.gz | tar xz -C node --strip-components 1; }" 2>&1
    tar cz bot.mjs package.json package-lock.json -C "$(dirname "$OLEAPH")" "$(basename "$OLEAPH")" |
      $ssh_ "root@$host" "tar xz -C trial && cd trial && chmod +x oleaph && PATH=\$PWD/node/bin:\$PATH npm ci --silent && ./oleaph help >/dev/null"
    echo "$host is ready"
  ) &
  started="$started $!"
done
for one in $started; do wait "$one"; done
