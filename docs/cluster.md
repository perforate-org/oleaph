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

A running node reads commands from its standard input. These are the ones to start with.
[Commands and options](commands.md#the-console) lists them all.

```text
put <key> <value> | del <key> | get <key> | split <key>    (each may end with: in <space>)
shards | space <name> cft | spaces
status | members | add <id> <addr> <key> | promote <id>
drain <id> | undrain <id> | remove <id> | level | collect | quit
```

- Reads and writes happen on the node that leads the shard of the key. `status` shows who leads
  what.
- Every node holds a replica of the meta shard `s0`, which records where the other shards are.
- `split m` cuts the shard that holds `m` there: `m` and what follows become a new shard. Nodes
  also split shards on their own, once they grow too large (`--split-above`) or too busy
  (`--split-busier`).
- `shards` lists the range, the epoch and the replicas of every shard. It and `split` work from any
  node that has a replica of the meta shard.

To see the cluster in a browser instead, serve [the console there](browser.md) with `--console`.

### What happened to the nodes

Each node notes what happens to it: that it started or stopped, that it took or lost the lead of a
shard, which members came and went, and what is wrong with it.

```text
logs @node --since 1h
```

```text
2026-12-28T08:03:13.120Z node info  leads s4 from now on, in term 7 on n1
2026-12-28T08:41:02.004Z node warn  n3 does not answer on n1,n2
2026-12-28T08:41:50.310Z node info  n3 answers again, after 48.3s on n1
2026-12-28T08:55:31.870Z node warn  9% of the disk is free on n2
```

- It asks every node, and takes the [options of `oleaph logs`](apps.md#read-its-logs) but
  `--follow`. `--level warn` shows only what is wrong.
- These are told of: a shard without a leader for 3 seconds, a replica of a `bft` shard that is
  behind for 10 seconds or holds another state than its committee signed, a replica of a `cft` shard
  that stopped by itself, a `cft` shard no majority of whose replicas holds the same, a disk with
  less than 10% free (an error with less than 5%), a write to the disk that takes a second, a node
  that does not answer for 20 seconds, and a clock more than half a second apart from another
  node's. Each is told once, and once more when it is over.
- A replica of a `cft` shard stops by itself when it cannot do what the others do: its disk failed,
  the log holds what its release does not know, or it came to another state than most of them. The
  others go on without it, and the node [tries it again](#when-a-node-or-a-disk-fails) by itself.
  Put right what the log names.
- What a node tells on its standard error while it runs is there too.
- None of it holds data of a space. A node keeps it for 7 days, as the logs of apps.

## Add and remove nodes

To add a fourth node, start it with the others as `--peer` and without `--found`. Then, on any
node that holds a replica of the meta shard `s0`:

```text
add 4 127.0.0.1:7004 <public key of 4>
```

What `add` does depends on how many nodes vote in `s0`:

- While fewer than three do, the node takes in every shard, without a vote. `promote 4` gives it
  one, and answers `cannot vote yet` until the node has caught up.
- Once three do, the node takes in `s0` alone, and shards move to it on their own. There is
  nothing to promote.

To take a node out, `drain 4`, wait until `shards` no longer lists it, and then `remove 4`. The
other nodes take its replicas over first, so every shard keeps three replicas throughout. To
change your mind, `undrain 4`. A cluster of three nodes or fewer has nowhere to move replicas to,
so there `remove` alone takes the node out of every shard.

## Stop one node after the other

To change something on each machine while the cluster goes on, stop one node, start it again, and go
on to the next once `level` says that it may stop:

```text
level
```

```text
level 1
level 2 waits until these know it: n1, n2, n3
n1 knows level 1, may stop now
n2 knows level 1, may stop now
n3 knows level 1, may not stop: s4 would wait
```

- **May stop now.** Of each shard that the node holds, enough other replicas keep up to go on
  without it.
- **May not stop.** The shards that it names would wait for it, as one of their other replicas is
  down or behind.
- A node that does not answer is not running, or cut off from this one.

### Levels

A later release may do a command of a `cft` shard otherwise than the one before. While nodes of two
releases hold replicas of the same shard, all of them have to do it alike. So the cluster is on one
_level_, which says what each command does, and a release knows two: its own, and the one before.

So far there is one release and one level. This is how it goes up once there are two:

1. Start each node again with the new release, one after the other. The level stays as it is, and
   any node can go back to the release before.
2. A day after the last node told that it knows the next level, the shards go to it. `level raise`
   does not wait for that, and `level hold` keeps the level as it is until `level resume`.
3. Try the new release. What it brought that the one before cannot read is not there yet, so
   `level lower` can still go back to the level before. What was written since stays.
4. `level settle` keeps the new level for good. Nothing does that by itself.

After `level lower`, a node can go back to the release before once its disk holds the shards as they
are since. `level` names the shards that it does not hold so yet.

`level` is about `cft` shards, and the nodes that hold them. The committee of a `bft` shard
[decides on its level](bft.md#levels). A node whose release does not know the level of a shard stops
its replica there, and goes on with it once its release does. It never does a command otherwise than
the others.

## When a node or a disk fails

A `cft` shard goes on while a majority of its replicas run, whichever node fails:

- **A node stops or is cut off.** If it led a shard, the others elect a leader within a fraction of
  a second, and clients go on to it without waiting for the node.
- **A node loses power.** What `sync` or `fast` answered is on the disks of a majority. The node
  goes on from what its disk holds.
- **A disk fails or fills up.** The replicas on it stop, and the others go on. The node tries them
  again after a second, then less and less often, up to every 30 seconds. Other shards of the node
  run on meanwhile.
- **A replica goes wrong.** Memory or a processor can fail without a word, and leave a replica with
  something that nobody wrote. So while a shard is written to, its replicas compare about twice a
  second what all their writes came to. One that came to something else than most of the others
  stops, and takes what it lacks from them, [as after a loss](#when-a-disk-loses-data). Until they
  compared, it may have answered reads with what it held.

### What a failure costs

This is for a `cft` space whose [durability](#durability) is `sync` or `fast`:

| What fails | Answered writes lost | How long new writes wait |
| --- | --- | --- |
| a node that leads no shard | none | they do not |
| the node that leads the shard | none | until another leads: in tests, mostly within 0.3 seconds |
| the network, between the nodes | none | the same, on the side with a majority; on the other side, until it is back |
| the power of all nodes | none | until a majority runs again |
| a disk loses data, while the disks of a majority hold theirs | none | as if its node had stopped |
| the memory or the processor of a node, so that its replica goes wrong | none, while a majority is right | as if its node had stopped |
| disks lose data one after another, each replica whole again before the next | none, however many | as above, each time |
| the disks of a majority lose data at once | none until you type [`forfeit`](#when-a-disk-loses-data), then what only they held | until one is back, or you do |

It stays so while nodes are added and removed. The second column is
[proved](../lean/Raft/README.md) for any number of replicas and any order of failures. Nothing can
prove the third, as it depends on the network and the machines: it is
[measured](../crates/checks/sim/tests/sim/answering/standstill.rs) in simulated clusters of three
and five nodes with a millisecond between them. When we killed the leader of three real nodes on one
machine 40 times, the first write after it was answered within 0.25 seconds half of the time, and
within 0.47 seconds always.

A write that the leader has yet to answer when it stops may get the answer that it may or may not
have applied. The client does not make it again by itself.

Under `interval` and `leader`, a power loss of a majority loses the last writes, and a disk that
loses data may take some with it.

### When a disk loses data

A node checks what it reads back from its disk. If a part of a replica is gone or does not read as
it was written, or if its directory holds nothing but `node.secret`, the replica takes what it lacks
from the other nodes. Until it has it, it does not count for the majority that a write or a new
leader needs: it may have acknowledged writes it no longer knows. So no write that `sync` or `fast`
answered is lost as long as the disks of a majority hold what they held.

`logs @node` tells when a disk lost something and when the replica is whole again, and
`oleaph_replicas_down` on the `--metrics` page counts the replicas of the node that do not run. A
state that did not read, or that was not the others', is kept in `shards/<n>/damaged` until the
replica is whole.

If the disks of a majority are lost at once, the shard waits, as nobody can tell which writes only
they held. If one of the disks can come back, start its node with it. If none can, restore a
[backup](backup.md), or go on with what is left: on each running node whose disk lost its replica,
type the number of the shard.

```text
forfeit 4
```

Once a majority runs again, the replica that holds the most leads. Writes that only the lost disks
held are gone. `status` shows `Lost` for each replica this is about, and a replica that the others
can still help refuses.

In a space that syncs its disks every so often ([`interval`](#durability)), a power loss of a
majority can do the same, as it takes what no disk held yet. It never takes back the split of a
shard or the removal of a node: a majority of the disks hold those before they count, so a node that
you removed may stop as soon as the console says that it left. Nor does it leave a transaction
across shards applied in one shard and not in another, or a message that ran though nobody sent it.

## Where replicas are

In a cluster of four nodes or more, each shard has three replicas, and the nodes decide among
themselves which nodes hold them:

- **A node is lost.** Once it has not answered for 30 minutes, the other nodes copy its shards
  from the replicas that are left. Change how long they wait with `--lost-after <seconds>`, the
  same on every node. If the node comes back later, it drops the replicas it no longer owns and
  takes new ones.
- **Many nodes are silent.** While more than a third do not answer, nothing is copied: the network
  is more likely at fault than the nodes.
- **A disk fills up.** Replicas move from the fullest nodes to those with the most room. No
  replica moves to a node whose disk is more than 80 % full (`--keep-free <percent>` changes
  that). If a shard needs a new replica and no node has room, `oleaph_shards_without_room` on the
  `--metrics` page of the node that leads `s0` is above zero: add a node, or free some disk.
- **Data centers.** Replicas of a shard are spread over as many `--place`s as there are.
- **Many nodes.** In a cluster of more than 12 nodes, each shares shards with about ten others.
  Should three nodes fail for good at once, it is then less likely that some shard had all its
  replicas on them.

The meta shard `s0` has a replica on every node. Three of them vote, or five in a cluster of five
nodes or more.

A replica is copied before the one it replaces goes, and both change places in one step, so a
shard never counts on fewer votes than before.

## Memory

A node keeps the keys of its shards in memory, up to a limit for all its shards together. Past the
limit, the shard that takes the most memory keeps on disk alone the keys that were not used lately.
They come back once they are read again, or all together once there is room for all. The shard goes
on answering meanwhile.

Graphs count too. When the graph of a shard takes the most, the parts of it that were not used
lately stay on disk alone. They come back as they are read.

- A read or a write of a key that is on disk alone is slower.
- The limit is half of the memory the node may use: that of the machine, or of its container if that
  has less. Set another with `--memory <MiB>`. Nodes may differ.
- The limit counts keys with their values, graphs, and in a `cft` space the parts of its files that
  a node keeps in memory to read keys from. The node takes memory for other things too, and the keys
  of the meta shard stay in memory. Keep the limit well below what the machine has.
- To keep a range of a `cft` space on disk alone whatever room there is, [move it to
  pages](commands.md#move-keys).

### When disks are slower than writes

What a shard wrote lately stays in memory until the disk holds it in the files of its keys. In a
`cft` space, once the disks of most of its replicas are behind with that, its leader takes writes
more slowly. Writes then wait a little longer each, and the memory of the nodes stays within bounds.
So it does while its own disk is behind. Another slow disk among three slows nobody down: its
replica takes less at a time, and catches up later.

In a `bft` space each member runs writes more slowly while its own disk is behind, and takes fewer
into its blocks. The others go on without it, as long as more than two thirds of them keep up.

## Disk

A node compresses what it keeps on disk. Text and JSON take a fraction of their size there. Random
bytes, and files that are compressed already, take about what they are.

Beside the keys, a shard keeps a log of the last writes, up to some hundred MiB while it is written
to. A shard that nobody writes to gives back what its log does not need: a `cft` shard about ten
seconds after the last write, and a `bft` shard within about a minute.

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
space payments cft       # make the space payments, on the three nodes with the most room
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

Whatever the setting, a transaction across shards waits for the disks of a majority of each, so that
a power loss never leaves it applied in only some of them. Under `interval` and `leader` it is
therefore not much faster than under `sync`, and the other writes of these shards wait behind it
while the disks are at it.

The same goes for a message from one app to another, for what an app asks of a daemon, and for a
daemon's call of an app. Each goes out only once the disks hold that it was sent, and its answer only
once they hold what it did. So a power loss never leaves a message that ran though nobody sent it, or
an answer to one that did not run. The call that sends it does not wait.

### Transactions across spaces

One transaction may span spaces of the same kind freely. To span a `cft` and a `bft` space,
an operator allows that pair first, with `mix <name> <name>`. Such a transaction is decided on the
`cft` side, so it is only as safe as that side: you trust its operator.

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
[Redis](redis.md) and [PostgreSQL](postgresql.md) clients. Programs that can use HTTP alone, as on
Cloudflare Workers, [ask over HTTPS](https.md#programs).
