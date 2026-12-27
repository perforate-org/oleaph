#!/bin/bash
# ceil.sh make | build <name>=<rev> ... | peek | run | fetch | drop: on the machine that has `hcloud`.
# `drop` deletes the machines, the network and the key by the label they carry: nothing else.
set -euo pipefail
cd "$(dirname "$0")"; L=use=oleaph-ceil; KEY=$PWD/key-ceil
S="ssh -i $KEY -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile=$PWD/known-ceil -o BatchMode=yes -o ServerAliveInterval=20 -o ConnectTimeout=8"
at() { echo "root@$(hcloud server ip ceil-$1)"; }
one() { # makes machine $1
  hcloud server create --name ceil-$1 --type cpx32 --location hel1 --image ubuntu-24.04 --ssh-key oleaph-ceil --label $L >/dev/null
  hcloud server attach-to-network ceil-$1 --network oleaph-ceil --ip 10.77.0.1$1
}
up() { # whether machine $1 answers and has its private address, within a minute and a half; restarts one that lacks it
  local i a; a=$(at $1)
  for i in 1 2 3 4 5 6; do
    if $S $a true 2>/dev/null; then
      $S $a 'ip -br -4 addr | grep 10.77.0' 2>/dev/null && return 0
      [ $i = 2 ] && { $S $a reboot 2>/dev/null || true; }
    fi
    sleep 7
  done; return 1
}
case ${1:-} in
make)
  nohup caffeinate -i bash -c "sleep 3420; bash '$PWD/ceil.sh' drop" > timer.txt 2>&1 < /dev/null &
  echo $! > timer.pid
  [ -f key-ceil ] || ssh-keygen -q -t ed25519 -N '' -f key-ceil -C oleaph-ceil
  hcloud ssh-key create --name oleaph-ceil --public-key-from-file key-ceil.pub --label $L
  hcloud network create --name oleaph-ceil --ip-range 10.77.0.0/24 --label $L
  hcloud network add-subnet oleaph-ceil --type cloud --network-zone eu-central --ip-range 10.77.0.0/24
  for n in 0 1 2 3 4; do one $n; done
  for try in 1 2 3; do
    sleep 40; bad=
    for n in 0 1 2 3 4; do up $n || bad="$bad $n"; done
    [ -z "$bad" ] && break
    echo "try $try: not up:$bad"
    for n in $bad; do hcloud server delete ceil-$n; one $n; done; : > known-ceil
  done
  [ -z "$bad" ] && echo READY || echo "NOT READY:$bad"
  hcloud server list -l $L ;;
build) shift
  tar cz --exclude './key-ceil*' --exclude './known-ceil*' --exclude out --exclude node_modules . | $S $(at 0) 'mkdir -p kit bins && tar xz -C kit'
  $S $(at 0) 'cat > .ssh/id_ed25519 && chmod 600 .ssh/id_ed25519' < key-ceil
  $S $(at 0) "nohup bash kit/build2.sh $* > build.txt 2>&1 < /dev/null &" ;;
run) $S $(at 0) 'cd kit; nohup bash go.sh > go.txt 2>&1 < /dev/null &' ;;
peek) $S $(at 0) 'tail -4 build.txt; tail -n 12 kit/go.txt 2>/dev/null | cut -c1-300' ;;
fetch) mkdir -p out; $S $(at 0) 'cat kit/go.txt' > out/go.txt; $S $(at 0) 'cd /root; tar c diag-*.tgz' > out/diag.tar || true; wc out/go.txt ;;
drop)
  [ -f timer.pid ] && [ "${2:-}" = now ] && kill "$(cat timer.pid)" 2>/dev/null || true
  for n in $(hcloud server list -l $L -o noheader -o columns=name); do hcloud server delete "$n"; done
  for n in $(hcloud network list -l $L -o noheader -o columns=name); do hcloud network delete "$n"; done
  for n in $(hcloud ssh-key list -l $L -o noheader -o columns=name); do hcloud ssh-key delete "$n"; done
  rm -f key-ceil key-ceil.pub known-ceil; echo "left:"; hcloud server list -l $L; hcloud network list -l $L; hcloud ssh-key list -l $L ;;
*) sed -n 2,3p "$0"; exit 1 ;;
esac
