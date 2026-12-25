# Breaking real nodes from outside

The tests in `crates/` check OleaphDB from within: its own simulator, its own
models, its own judges. This one takes the `oleaph` binary as a user gets it,
runs three nodes, breaks them while clients work, and asks whether what the
clients were told can be true. It knows nothing but the README's promises, and
the judges are other people's: [Porcupine] for single keys, and the Go port of
[Elle] that PingCAP wrote for TiDB.

[Porcupine]: https://github.com/anishathalye/porcupine
[Elle]: https://github.com/jepsen-io/elle

```sh
cargo build --release -p oleaph-node
cd outside
./elle.sh               # fetches the port of Elle into ./elle
go test ./...           # the judges find what they should
go run . -for 60s       # kill, pause, split
go build -o /tmp/outside .
sudo /tmp/outside -faults kill,pause,part,power,split -durability fast
sudo /tmp/outside -prove
```

It ends with an error when a promise is broken, and leaves the histories and
the nodes' logs in the directory it names first. `-seed` repeats the choices of
faults and operations, though not their timing.

## Promises

| What clients do | What must hold |
| --- | --- |
| `GET`, `SET`, `SET … GET` on one key, through any node | linearizable |
| `MULTI` with `GET` and `APPEND` on a slot's keys, half of them after `WATCH` and reads outside it | serializable, and no acknowledged append is lost |
| `oleaph client` transactions on keys of several shards | serializable |
| any | nodes end only when killed, and all take writes again within 30 seconds of the last fault |

What is not promised, that transactions keep to real time, is told and is no
failure. A write without an answer may have taken effect or not, and the judges
allow for both.

## Faults

| Name | What it does |
| --- | --- |
| `kill` | `kill -9` of one, two or all nodes |
| `pause` | `SIGSTOP`, so that a leader wakes up believing it still leads |
| `split` | cuts a shard in two under load |
| `part` | drops packets between nodes, both ways or one way (root) |
| `power` | kills nodes and takes back everything they had not synced to disk (root) |

`kill` alone never loses what a process wrote and did not sync: the system
still has it. For `power` each node keeps its files on a file system of its own
in an image, and wakes up on what had reached the image.

`-durability` has the nodes keep writes as the namespace's `durability` says.
Under `interval` only one node is killed or loses power at a time: nodes hold
the last second of writes in their processes alone, so two may lose it.

## Do the judges work?

`go test` hands them histories with one answer spoilt, for each kind of
anomaly. `-prove` goes the whole way: it has all nodes lose power under
`interval`, which gives up the last second of writes, and fails unless the
judges say so.

## Limits

- Crash-fault-tolerant namespaces only: no Byzantine members yet.
- Ranges, graphs, search and apps are not touched.
- All nodes run on one machine, with one clock.
- Elle's port tells less of values than of lists: it orders the writes of
  values by the reads that came before them in the same transaction, which is
  why most writes across shards read first.
