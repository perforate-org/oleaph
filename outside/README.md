# Breaking real nodes from outside

The tests in `crates/` check Oleaph DB from within: its own simulator, its own
models, its own judges. This one takes the `oleaph` binary as a user gets it,
runs a few nodes, breaks them while clients work, and asks whether what the
clients were told can be true. It knows nothing but what `docs` promises, and
the judges are other people's: [Porcupine] for single keys, and the Go port of
[Elle] that PingCAP wrote for TiDB.

[Porcupine]: https://github.com/anishathalye/porcupine
[Elle]: https://github.com/jepsen-io/elle

```sh
cargo build --release -p oleaph-node
cd outside
./elle.sh               # fetches the port of Elle into ./elle
go test ./...           # the judges find what they should
go run . -for 60s       # kill, pause, part
go run . -assurance bft -faults kill,pause,part,rewind,twin
go run . -assurance bft -prove
go build -o /tmp/outside .
sudo /tmp/outside -faults kill,pause,part,power,split -durability fast
sudo /tmp/outside -prove
```

`-assurance` chooses the cluster. `cft` is three nodes that keep the default
space. `bft` is four nodes in two committees, each of which keeps a
space, and one of the nodes may lie. Its clients go through the nodes'
own Redis doors and through two `oleaph redis` of their own, which believe
no node.

It ends with an error when a promise is broken, and leaves the histories and
the nodes' logs in the directory it names first. `-seed` repeats the choices of
faults and operations, though not their timing.

## Promises

| What clients do | What must hold |
| --- | --- |
| `GET`, `SET`, `SET … GET` on one key, through any node | linearizable (`bft`: `SET`s through any door, and `GET`s among all that goes through the same `oleaph redis`) |
| `MULTI` with `GET` and `APPEND` on a slot's keys, half of them after `WATCH` and reads outside it | serializable, and no acknowledged append is lost |
| `oleaph client` transactions on keys of several shards, or of both committees | serializable |
| the same, on two committees not introduced to each other yet (`bft`) | refused, and no key stays locked |
| lines on the console of a node whose quorum is gone | each is answered within 40 seconds |
| any | nodes end only when killed, and all take writes again within 30 seconds of the last fault: in a `bft` cluster, without each member in turn |

What is not promised, that transactions keep to real time, is told and is no
failure. A `GET` from a Byzantine committee may show a state of some seconds
ago to one that did not write, so it is not held against the writes others made
elsewhere. A write without an answer may have taken effect or not, and the judges
allow for both.

## Faults

| Name | What it does |
| --- | --- |
| `kill` | `kill -9` of one, two or all nodes |
| `pause` | `SIGSTOP`, so that a leader wakes up believing it still leads |
| `strand` | pauses all nodes but one, until that one gave up on a write and answered its console |
| `part` | drops packets between nodes, both ways or one way |
| `power` | kills nodes and takes back everything they had not synced to disk (root) |
| `split` | cuts a shard in two under load (`cft`) |
| `wipe` | kills one node and leaves it nothing but its secret |
| `rot` | kills one node and changes one bit of the log of each of its shards |
| `rewind` | has one node wake up as it was seconds ago, with no memory of what it signed since (`bft`) |
| `twin` | runs one node twice with the same keys, each speaking to other members, so that it tells them different things (`bft`) |

The last two are lies, which only a `bft` cluster stands, and only from one node:
they always pick the same. Jepsen lied to Tendermint in the same way; [Twins]
is the idea on its own. Honest nodes fail besides.

[Twins]: https://arxiv.org/abs/2004.10617

Nodes know each other by addresses at which the test itself listens and passes
packets on. That is how it cuts the network, and how it leads a member to the
twin of the node it wanted.

`kill` alone never loses what a process wrote and did not sync: the system
still has it. For `power` each node keeps its files on a file system of its own
in an image, and wakes up on what had reached the image.

A disk that lost something counts as a node that failed until the node holds
all of its shards again. So `wipe` and `rot` wait for that, for up to a minute,
before anything else breaks. In a `bft` cluster the node let go of its keys, so
the test has each committee go on under new ones first, as its operators would.

`-durability` has the nodes keep writes as the space's `durability` says.
Under `interval` only one node is killed or loses power at a time: nodes hold
the last minute of writes in their processes alone, so two may lose it.

## Do the judges work?

`go test` hands them histories with one answer spoilt, for each kind of
anomaly. `-prove` goes the whole way: it has all nodes lose power under
`interval`, which gives up the last minute of writes, and fails unless the
judges say so. With `-assurance bft` it runs two of the four nodes twice, one
more liar than such a cluster stands, and the other two are led to commit
different histories, which one of the judges has to notice.

## Limits

- A liar runs the real program: it says two things, or forgets one, but never
  what `oleaph` would not say. `crates/checks/sim` has members that make up
  answers.
- Neither the split of a Byzantine shard nor a change of its committee.
- Ranges, graphs, search and apps are not touched.
- All nodes run on one machine, with one clock.
- Elle's port tells less of values than of lists: it orders the writes of
  values by the reads that came before them in the same transaction, which is
  why most writes across shards read first.
