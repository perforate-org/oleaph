# Running a cluster

This page starts three nodes on one machine, reads and writes from the console and from a client,
and explains spaces, which every other page builds on.

## Start three nodes

A node keeps a secret, `node.secret`, in its directory, and derives its other keys from it.
`oleaph key` makes the secret, or reads the one that is there, and prints the public key that other
nodes know the node by.

These commands build the node. With one that you [got otherwise](install.md), set `K` to it.

```sh
cargo build -p oleaph-node
K=target/debug/oleaph
K1=$($K key n1); K2=$($K key n2); K3=$($K key n3)
P1=1=127.0.0.1:7001,$K1; P2=2=127.0.0.1:7002,$K2; P3=3=127.0.0.1:7003,$K3

# Each in a terminal of its own. The one with --found makes the cluster.
$K run --id 1 --dir n1 --listen 127.0.0.1:7001 --peer $P2 --peer $P3 --found
$K run --id 2 --dir n2 --listen 127.0.0.1:7002 --peer $P1 --peer $P3
$K run --id 3 --dir n3 --listen 127.0.0.1:7003 --peer $P1 --peer $P2
```

To start a node again, run the same command without `--found`.

## The console

A running node reads commands from its standard input. These are the ones to start with; an unknown
command lists them all, and [`console.rs`](../crates/node/src/console.rs) explains each.

```text
put <key> <value> | del <key> | get <key> | split <key>    (each may end with: in <space>)
shards | space <name> cft | spaces
status | members | add <id> <addr> <key> | promote <id> | remove <id> | collect | quit
```

- Reads and writes happen on the node that leads the shard of the key. `status` shows who leads
  what.
- Membership changes apply to every shard the node holds, the meta shard `s0` among them.
- `split m` cuts the shard that holds `m` there: `m` and what follows become a new shard. Nodes
  also split shards on their own, once they grow too large (`--split-above`) or too busy
  (`--split-busier`).
- `shards` lists the range, the epoch and the replicas of every shard. It and `split` work from any
  node that has a replica of the meta shard.

To see the cluster in a browser instead, serve [the console there](browser.md) with `--console`.

## Add and remove nodes

To add a fourth node, start it with the others as `--peer` and without `--found`. Then, on the
leader:

```text
add 4 127.0.0.1:7004 <public key of 4>
promote 4
```

`promote` answers `cannot vote yet` until the node has caught up. `remove <id>` takes a node out.

## Spaces

A space is a separate set of keys. When you create one, you choose whom to trust with it. A
shard belongs to one space, and splits stay inside it. The same key, such as `user/1`, is
different data in another space. A key without a space is one of `default`, which every
cluster starts with.

There are two choices, named after the faults they survive:

- `cft` (crash fault tolerant) is for speed. One operator runs all replicas. A shard keeps working
  while a majority of them run, but nothing detects a replica that lies.
- `bft` (Byzantine fault tolerant) is for operators that do not trust each other. Each operator runs
  one replica, and the data stays correct even if fewer than a third of them fail or lie. It is made
  from a file its members agree on, not from the console: see [Byzantine fault tolerant
  spaces](bft.md).

```text
space payments cft       # make the space payments, on the voters of the meta shard
put melon red in payments
get melon in payments        # red
get melon                    # the melon of default, which is other data
spaces
```

A name is 1 to 63 lowercase letters, digits and `-`. It starts with a letter and does not end with
`-`.

### Durability

A `cft` space syncs every write to the disks of a majority before it answers. The console's
`durability <name> …` trades some of that for speed:

| Setting | A write is answered once |
| --- | --- |
| `sync` (the default) | a majority of the disks hold it |
| `interval <ms>` | a majority hold it in memory; disks are synced at most `<ms>` later, and a power loss of a majority in between loses it |
| `leader <ms>` | the leader's log holds it; as `interval` otherwise |
| `fast` | as safe as `sync`, and a write that only sets or removes keys, which no other touched for a while, takes one round trip |

### Transactions across spaces

One transaction may span spaces of the same kind freely. To span a `cft` and a `bft` space,
an operator allows that pair first, with `mix <name> <name>`. Such a transaction commits on the
`bft` side, but it is only as safe as the `cft` side: you trust the operator of that one.

## Clients

A client proves who it is with a key, as a node does. Pass the public keys of the clients a node
trusts as `--client <key>`, once for each. A trusted client can read everything the node holds, but
cannot take part in consensus. To let in clients whose keys the node does not know, see
[Sharing a shard](shared-shards.md).

```sh
C=$($K key client)   # start each node with --client $C
$K client --dir client --peer $P1 put apple red put melon green
$K client --dir client --peer $P1 get apple get melon
```

`oleaph client` runs the operations it is given (`get <key>`, `put <key> <value>`, `del <key>`) as
one transaction, across shards if need be. A key belongs to the space that `in <name>` names
after the operation, or else to `--space <name>`, or else to `default`. The client learns from
its `--peer` where the shards are, and asks each shard's leader directly. `committed at <version>`
means that the writes are final; `aborted` means that another transaction came between, so run it
again.

What was decided about a transaction across shards is forgotten ten minutes after its deadline. The
console's `collect` does so at once.

To write programs, use the clients for [TypeScript](../crates/access/napi/README.md) and
[Python](../crates/access/python/README.md), with [examples](../examples/README.md) for both, or
[Redis](redis.md) and [PostgreSQL](postgresql.md) clients.
