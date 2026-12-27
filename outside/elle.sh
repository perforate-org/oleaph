#!/usr/bin/env bash
# Puts the Go port of Elle that TiPocket has into ./elle, unchanged but for
# its drawings, which take a C library, and its maker of transactions. The rest
# of TiPocket is left out: its dependencies are Kubernetes and more, and no
# longer resolve.
set -euo pipefail
cd "$(dirname "$0")"

version=v1.0.1-0.20220414120457-dfd9850dffa3
sum=h1:NjoDO93exB+/Yjj4Pw02nOgLiQX2vj54vltwnRaI8rU=

# Go says in what it prints, not on stderr, why a download failed; one that
# the proxy only stumbled over is there a few seconds later.
for wait in 5 20 0; do
  got=$(cd / && go mod download -json "github.com/pingcap/tipocket@$version") && break
  echo "elle.sh: TiPocket did not come: $got" >&2
  [ "$wait" -gt 0 ] || exit 1
  sleep "$wait"
done
field() { sed -n "s/^\t\"$1\": \"\(.*\)\",*$/\1/p" <<<"$got"; }
if [ "$(field Sum)" != "$sum" ]; then
  echo "elle.sh: TiPocket $version is not what it was: $(field Sum)" >&2
  exit 1
fi

rm -rf elle
mkdir -p elle/pkg
cp -r "$(field Dir)/pkg/elle" elle/pkg/elle
chmod -R u+w elle
cp "$(field Dir)/LICENSE" elle/LICENSE
rm -r elle/pkg/elle/histories elle/pkg/elle/images elle/pkg/elle/list_append/viz.go \
  elle/pkg/elle/txn/wr_txn.go
find elle -name '*_test.go' -delete
cat >elle/go.mod <<'EOF'
module github.com/pingcap/tipocket

go 1.24

require (
	github.com/juju/errors v1.0.0
	github.com/ngaut/log v0.0.0-20221012222132-f3329cba28a5
)
EOF
