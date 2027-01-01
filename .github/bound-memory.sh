#!/usr/bin/env bash
# Moves the process PID of a CI job, and with it all that it starts from then
# on, to a control group of its own, which may take seven eighths of the
# machine's memory and no swap.
#
# A mutant that never stops adding to a list takes all memory long before its
# timeout: an iterator that always has a next item does, wherever a test
# collects it. The kernel then ends the test, and that should be all. But on
# GitHub's machines the runner is in the same group as what it runs, and
# systemd stops a service of which the kernel ended a process for want of
# memory (`OOMPolicy=stop`): the machine was lost, and with it what the shard
# had found. In a group of its own, the test ends alone.
#
# Not a limit for each process (RLIMIT_DATA): a node sets aside gigabytes that
# it never writes to.
#
# Usage: .github/bound-memory.sh PID
set -euo pipefail

pid="$1"
unit="bounded-$pid.scope"
most="$(awk '$1 == "MemTotal:" { printf "%d", $2 * 1024 / 8 * 7 }' /proc/meminfo)"
# Not `systemd-run --scope`, which starts a program of its own as root, or
# without the job's environment.
sudo busctl --quiet call org.freedesktop.systemd1 /org/freedesktop/systemd1 \
  org.freedesktop.systemd1.Manager StartTransientUnit 'ssa(sv)a(sa(sv))' \
  "$unit" fail \
  4 PIDs au 1 "$pid" OOMPolicy s continue MemoryMax t "$most" MemorySwapMax t 0 \
  0
for _ in $(seq 50); do
  if grep -q "/$unit\$" "/proc/$pid/cgroup"; then exit 0; fi
  sleep 0.1
done
echo "process $pid is still in $(cat "/proc/$pid/cgroup"), not in $unit"
exit 1
