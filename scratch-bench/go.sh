#!/bin/bash
# go.sh: on the client machine: main before PR 644 (old) and with PR 658 (new), in turns, then
# 10 ms further apart. The buffers' ceiling is raised for both. What is signed beforehand lives 150 s.
cd "$(dirname "$0")"; ulimit -n 65536; export HOSTS=10.77.0.11,10.77.0.12,10.77.0.13,10.77.0.14; mkdir -p /tmp/led
sw() { timeout 400 python3 sweep.py "$@" 2>&1; }
all() { for h in ${HOSTS//,/ }; do ssh root@$h "$1"; done; }
all 'hostname; sysctl -w net.core.rmem_max=8388608 net.core.wmem_max=8388608'
for b in old new; do sw $b "$b a" 64:16000 256:32000 1024:40000 4096:40000; done
for b in new old; do sw $b "$b b" 256:32000 1024:40000 4096:40000; done
diag() { # diag <connections>:<requests>: where a round and a command spend their time
  sw diag "diag $1" $1
  for i in 1 2 3 4; do scp -q root@10.77.0.1$i:/tmp/led/nlog$i /tmp/led/; done
  for i in 1 2; do echo "node $i"; python3 line.py /tmp/led/nlog$i; done; python3 cross.py; tar cz -C /tmp/led nlog1 nlog2 nlog3 nlog4 > /root/diag-${1%%:*}$2.tgz
}
diag 256:24000; diag 4096:40000
all 'dev=$(ip -o -4 addr show | awk "/10\.77\.0\./{print \$2}"); tc qdisc add dev $dev root netem delay 10ms limit 100000'
for b in old new; do sw $b "$b 10 ms a" 256:12000 1024:32000 4096:40000; done
diag 1024:32000 -10ms
for b in new old; do sw $b "$b 10 ms b" 1024:32000 4096:40000; done
all 'tc qdisc del dev $(ip -o -4 addr show | awk "/10\.77\.0\./{print \$2}") root'
for b in old new; do sw $b "$b c" 1024:40000 4096:40000; done
echo FIN
