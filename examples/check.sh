#!/usr/bin/env bash
# Runs every example against a node of its own, and checks what it prints:
# the two languages' are to say the same, as `expected` has it.
#
# Needs what README.md says to install, and no node running already.
set -euo pipefail
cd "$(dirname "$0")"

if [ -e .cluster ]; then
  echo "there is a cluster in $PWD/.cluster: stop its node and remove it" >&2
  exit 1
fi
coproc NODE { exec ./node.sh; }
node=$NODE_PID
exec {told}>&"${NODE[1]}" {said}<&"${NODE[0]}"
trap '{ echo quit >&"$told"; wait "$node"; rm -r .cluster; } 2>/dev/null' EXIT
trap '' PIPE # so that telling a node that is gone fails, and no more
# Its console says so once it is up, and has written once its shard has a leader.
echo "put started yes" >&"$told"
if ! read -r line <&"$said" || ! read -r line <&"$said" || [[ $line != "ok at"* ]]; then
  echo "the node did not start" >&2
  exit 1
fi

for expected in expected/*.txt; do
  name=$(basename "$expected" .txt)
  echo "== $name"
  node "typescript/$name.ts" | diff "$expected" -
  uv run --project ../crates/access/python python "python/${name//-/_}.py" | diff "$expected" -
done
