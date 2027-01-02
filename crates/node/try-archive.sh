#!/usr/bin/env bash
# Runs the node of an archive that `pack.sh` made, away from this repository:
# makes a cluster, writes to it, reads that again once the node was stopped and
# started, opens the console's page, and takes the program out of an archive of
# the cluster.
#
#     crates/node/try-archive.sh <archive>
set -euo pipefail

archive=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
room=$(mktemp -d)
cd "$room"
node=
cleanup() {
  touch enough
  if [ -n "$node" ]; then wait "$node" || true; fi
  cd /
  # Windows may hold on to a program for a moment after it ended.
  for _ in {1..20}; do
    if rm -rf -- "${room:?}" 2> /dev/null; then return; fi
    sleep 0.5
  done
  rm -rf -- "${room:?}"
}
trap cleanup EXIT

tar xzf "$archive"
cd oleaph-*/
for needed in LICENSE-APACHE LICENSE-MIT THIRD-PARTY-LICENSES.txt; do test -s "$needed"; done
oleaph=$PWD/oleaph
cd "$room"

said=$("$oleaph" --version | tr -d '\r')
echo "== $said"
case "$(basename "$archive")" in
  "${said/ /-}"-*) ;;
  *) echo "the archive is named otherwise" >&2; exit 1 ;;
esac

listen=127.0.0.1:17101
http=127.0.0.1:18101
console=127.0.0.1:18102
key=$("$oleaph" key node | tr -d '\r')
client=$("$oleaph" key client | tr -d '\r')

# Runs the node, with more options if any, until `stop`.
start() {
  rm -f enough log
  { until [ -e enough ]; do sleep 0.2; done; echo quit; } |
    "$oleaph" run --id 1 --dir node --listen $listen --client "$client" \
      --archive kept --http $http --http-gql default --console $console "$@" > log 2>&1 &
  node=$!
  for _ in {1..150}; do
    if grep -qs ready log; then return; fi
    sleep 0.2
  done
  echo "the node is not up after 30 seconds:" >&2
  cat log >&2
  exit 1
}

stop() {
  touch enough
  wait "$node"
  node=
}

ask() { "$oleaph" client --dir client --peer "1=$listen,$key" "$@" | tr -d '\r'; }

start --found
ask put apple red
stop
start
ask get apple | tee answer
grep -q red answer
curl --fail --silent --show-error "http://$http/default/_gql" --data '{"query": "RETURN 1 + 1 AS two"}' | tee answer
grep -q '\[\[2\]\]' answer
# The page, and a script that it starts with: a node can be built without them.
curl --fail --silent --show-error "http://$console/" > answer
if ! script=$(grep -o '/nsh\.[0-9a-f]*\.js' answer | head -n 1); then
  echo "the node was built without its console" >&2
  exit 1
fi
curl --fail --silent --show-error --compressed "http://$console$script" > answer
test -s answer
for _ in {1..600}; do
  if "$oleaph" program kept | grep -q 'last ran at'; then break; fi
  sleep 0.2
done
stop
"$oleaph" program kept --to taken.exe
program=$oleaph
if [ -f "$oleaph.exe" ]; then program+=.exe; fi
cmp "$program" taken.exe
test "$(./taken.exe --version | tr -d '\r')" = "$said"
echo
echo "== it runs, and keeps what it is given"
