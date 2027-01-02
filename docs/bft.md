# Byzantine fault tolerant spaces

A `bft` space is kept by a committee of operators who need not trust each other. With `3f + 1`
members, the data stays correct and available even if up to `f` of them stop, lie or sign two
different things. It takes writes as long as the other members can reach each other in time. This
part of Oleaph DB is a prototype: no independent operators run it yet.

| Page | About |
| --- | --- |
| This one | starting a committee, changing it, and the registry of all committees |
| [Sharing a shard](shared-shards.md) | many small spaces on one committee, and charging for them |
| [Backup and restore](backup.md#restore-a-bft-space) | taking a `bft` space back to an earlier moment |

## Start a committee

A committee starts from a **charter**: one file, the same for all members, which each node gets
with `--bft <file>` (once for each shard).

```text
shard 40
space 7 ledger
member 1 127.0.0.1:7001 <transport key> <vote key> alice
member 2 127.0.0.1:7002 <transport key> <vote key> bob
member 3 127.0.0.1:7003 <transport key> <vote key> carol
member 4 127.0.0.1:7004 <transport key> <vote key> dave
```

`oleaph key <dir>` prints a node's transport key, and `oleaph key <dir> --vote 40` the key it votes
with. The last word of a `member` line is the operator, who can have only one seat.

The `space` line has the shard hold all keys of a space, here `ledger`. The members that
have a replica of the meta shard record it there. The ids of the shard and of the space must be
new to the meta shard, which gives out higher ones from then on; if it refuses them, the reason is
on standard error. Without the line, the shard is one that clients reach only by its id.

The charter says who the first committee is, and never changes. Later committees are decided by the
ones before them.

**Do not back up `<dir>/votes/` or restore it from a copy.** A node makes a new vote key for each
epoch of each shard and deletes the last one, so that whoever breaks into it later cannot sign a
false history in the name of an earlier committee.

A member that was away takes part again once a quorum of its committee has confirmed that it still
decides. If the committee changed meanwhile, the member follows it to the new one first.

### Other lines

| Line | Meaning |
| --- | --- |
| `keys files` | This node keeps the shard's keys in files from the start, with what changed lately in memory, instead of waiting until [memory](#memory) runs short. Members may differ, and may change it when they restart. |
| `archive <days>` | A node that would keep its [archive](backup.md) longer than this does not start. Deleted data is then gone from the archives after that time and up to one more day. Each node checks only itself, and nothing cleans up after nodes that left or stopped archiving. |
| `level <n>` | The [level](#levels) the shard starts on, 1 if no line says so. |
| `controller <principal>` | Who may install [apps](apps.md). |
| `writer <principal>` | Once there is such a line, only the principals these lines name may write. |

### Memory

`bft` shards share the node's [limit for keys in memory](cluster.md#memory) with its `cft` shards.
Past it, a shard writes keys into files under `<dir>`, and keeps in memory those that were written
lately. The limit counts their hashes too. Members may differ: where a node keeps its keys changes
no hash and no proof.

### Network buffers

A committee under load needs large UDP buffers, and a node asks for 8 MiB. Linux allows about 200
KiB unless told otherwise, and then drops packets when it gets busy. The node says so when it
starts.

```sh
sysctl -w net.core.rmem_max=8388608 net.core.wmem_max=8388608
```

## Read and write

Clients need the charter as well:

```sh
$K client --dir client --peer $P1 --charter ledger.charter --space ledger put a 1
```

A client does not believe the meta shard about a `bft` space, because no committee signs what
it says. It starts from the first committee in the charter, and follows the changes that each
committee signed over to the next. How far it got is kept in `<dir>/anchors/<shard>`. Without a
charter, reads and writes of the space fail.

A node that serves clients itself (`--redis`, `--http`, `--s3`) knows the charters it was given
with `--bft`. Give it those of other `bft` spaces with `--charter <file>`. If the space
will split, also give the charter of the [registry](#the-registry), whose committee proves where
the parts went.

A node that is no member signs what its clients write with its own key, and hands it to `f + 1`
members, so that no single one can change it or make up the answer. If the charter has `writer`
lines, list there what `oleaph key <dir> --caller` prints for that node. When a member stops, the
writes it held go to another once they take much longer than usual, some 0.1 to 0.4 seconds, and
do not fail.

A member that starts again first catches up with the others, which takes some seconds under load.
Until then it counts as one that failed: of four members, stop the next only once it caught up. Its
`--metrics` page says `oleaph_committee_member_behind{shard="<id>"} 0` from then on.

A member that holds nothing of a shard, or was away for long, takes its data from the others, while
the shard goes on. One that stops meanwhile goes on with what it has. A shard of 4 GiB took one to
two minutes, and up to 1.3 GiB of memory, with four members on one machine of four cores.

Leave room on the disk: a member has the data of a shard about twice, as it is and as of its last
checkpoint, and up to three times for a while after a split.

A member on a slower machine may fall behind under load as well. It then hands the writes it is given
to the others, and the page says `1` until it caught up. If that lasts, move it to a faster machine.

### Over HTTPS

A program that speaks no more than HTTP, such as one on Cloudflare Workers, gives the charter to
[`@oleaph/client/http`](../crates/access/napi/README.md#byzantine-fault-tolerant-spaces). It signs
what it asks for each member, and each member signs its answer. Any node that
[answers programs](https.md#programs) passes both on.

- The node in between can change neither what is asked nor what is answered. It can hold them back,
  as it can any connection.
- It does read both, as the members do.
- It has to know the members: it is one of them, or was given the charter by `--charter`.
- Every member is given the program's key by `--client`, as is the node in between.
- [Web pages](queries.md#in-a-web-page) need no charter: they believe the node that they come from.

## When a disk fails

A member checks what it reads from its disk. If files of a shard are damaged or gone, it says so on
stderr and in its log, lets go of the key it voted with, and takes the shard from the others again.
It keeps no other shard and no other member from anything. The damaged files stay in the shard's
directory under `damaged` until it votes again.

It does not vote for now, as it no longer knows what it signed: it counts as one that failed, and
`committees` in its console says `without a vote` beside the shard. It votes again once the
committee knows it by a new key:

- In a shard that follows the [registry](#the-registry) that happens by itself. A standby node takes
  its place, or if there is none, it gets its seat back.
- In any other shard, [change the committee](#change-the-committee) with the same members. In the
  `member` line of the one that lost its files, put the key that `oleaph key <dir> --vote standby`
  prints on its node.

With more members without a vote than the faults it survives, a shard decides nothing. If a disk
was only away, start the node with it again. Otherwise
[restore the space](backup.md#restore-a-bft-space) from an archive.

A member whose disk fails or is full stops, and starts again by itself once it can.

## Change the committee

1. A member runs `renew <shard>` in the console. Each member posts its next vote key, and the
   command prints a draft of the proposal. A member whose key is not there yet appears with its old
   one: wait a little and run it again.
2. Put the operators' names in place of `<operator>`, and edit the `member` lines if someone joins
   or leaves. A new node prints its vote key with `oleaph key <dir> --vote standby`.
3. Each current member runs `endorse <file>`, and the line it prints goes into the file.
4. Once a quorum has endorsed, one of them runs `change <file>`.

```text
shard 40
epoch 1
member 1 127.0.0.1:7001 <transport key> <vote key> alice
...
```

`epoch` is the one after the current, which `committees` shows, and the `member` lines name the
whole new committee. No more members than the faults it survives may keep their old vote key. A new
member starts with the same charter and catches up from the others.

Shards that [believe this one](commands.md#committees) learn of the change by themselves. That takes
some ten seconds, and transactions that span both wait until then.

### Levels

Nodes change to a later release as in [a cluster](cluster.md#levels), one after the other. Each `bft`
shard has a level of its own, as no one decides for all committees. It changes along with the
committee, by a line in the proposal after the one with `epoch`:

| Line | What it does |
| --- | --- |
| `level raise` | tries the next level |
| `level lower` | goes back to the level before. What was written since stays |
| `level settle` | keeps the new level for good. Nothing does that by itself |
| `level hold`, `level resume` | keeps the level from going up by itself, or lets it again |

A node tells the others which level it knows along with its next vote key, a day after it first ran
its release. Once every member told that it knows the next one, `renew` prints `level raise`, and a
committee that [renews its keys by itself](#replacing-members-automatically) goes on to it. Write the
line in yourself to go on sooner, once all operators agree: a member whose release does not know the
level stops, and goes on once its release does. It never does a command otherwise than the others.

`level lower` also holds the level, until `level resume` or `level raise`. A node can go back to the
release before once its disk holds the shard as it is since. If it goes back earlier, its replica
stops, and goes on once the node runs the later release again. `committees` shows each shard's level,
and beside a member the newest level that it told it knows.

A new shard starts on level 1. Where the release of its members does not know that any more, a line
`level <n>` in the charter names the one to start on.

## The registry

Setups with several committees keep one more `bft` shard, the registry, which records operators,
nodes, the committees of all shards, names of spaces, and where to find each. Its charter has a
`registry` line in place of the `space` line:

```text
shard 90
registry
member 1 127.0.0.1:7001 <transport key> <vote key> alice
...
```

With the registry's charter alone, a client finds every space by name, and needs no `--peer`:

```sh
$K client --dir client --charter registry --space ledger put a 1
$K client --dir client --charter registry get a in ledger
```

It checks each record it reads by one member's proof, or by `f + 1` members that agree.

### Record something

Every record goes the same way. Write a registration file that starts with `registry 90`. Those who
must sign it run `vouch <file>` on their nodes and add the lines it prints. Then a member of the
registry runs `register <file>`.

| What | Line | Who signs |
| --- | --- | --- |
| An operator | `operator <key>`, the key from `oleaph key <dir> --caller-key` | a quorum of the registry, and the operator |
| A node | `node <id> <enrolment key> <operator> <region> <data center> <cores> <memory GiB> <Mbit/s>` | the operator |
| A `bft` space | the lines `shard`, `space` and `member` of its charter | all of its first committee, and a quorum of the registry |
| A change of a committee | the proposal with its `endorsement` lines | those who endorsed it |
| A `cft` space | `space <id> <name> <operator>` | the operator |
| Where an operator's meta shard is | `region <operator> <serial>`, and 1 to 16 lines `entry <id> <addr> <transport key>` | the operator |
| Where a node listens | `listen <node> <serial> <addr> <transport key> <operator>` | the operator |
| What committees must meet | `requirements …`, below | a quorum of the registry |

`oleaph key <dir> --enrolment` prints a node's enrolment key, and `--caller` an operator's
principal. A record with a serial replaces the last one only if its serial is higher. Only recorded
nodes can sit on a committee, one for each operator. Region, data center and capacity are what the
operator claims.

If the registry has `writer` lines, list the `--caller` of every node there too: nodes post the
vote key for their next seat themselves.

### Requirements

```text
requirements <serial> <cores> <memory GiB> <Mbit/s> <per region> <per data center>
             <difference %> <least turns> <stopped after> [<split above> [<key period>]]
```

This is one line in the file. A committee that does not meet it is not recorded, except when the
same members only change their keys.

- `<per region>` and `<per data center>` limit the seats in one place: a number, `any`, or `faults`
  for as many as the committee survives.
- The next three say when a member counts as stopped or lagging (50, 8 and 3 unless given).
- `<split above>` is the size at which shards split, such as `4GiB` (the default). A shard also splits
  once its graph alone takes more than 128 MiB, as each checkpoint reads the whole graph. While a
  member is away, a shard grows up to a quarter larger before it splits, as a member that took no part
  in the split has no vote in the new shard at first.
- `<key period>` is how long a committee keeps its vote keys, such as `12h` or `7d` (the default).

### Replacing members automatically

Members of a shard that follows the registry look every ten seconds for one that stopped while the
others kept up. They draw the successor from the standby nodes that meet the requirements, have a
`listen` record and posted a vote key, endorse the change, and carry it out once a quorum agrees.
The registry records the change. It completes even if up to `f` members stop or lie, as long as the
others can reach each other in time. In the same way the members renew their keys when the key period
ends. The registry's own committee is kept up like any other.

- `replacements <shard>` shows who stopped (`stopped`) or lags (`lapsed`), and who would follow.
  `replace <shard>` starts it by hand.
- A member that lost its vote key gets its seat back through the key it posted to the registry.
- Give nodes that keep no replica of the registry its charter with `--charter`, and give the
  registry's nodes their keys with `--client`.

`registry 90` shows the shards' committees, and `find <charter> <name>` looks a space up as a
client would:

```text
find registry ledger   # ledger is sp7, kept by s40 in epoch 0 with members 1@127.0.0.1:7001
find registry logs     # logs is sp5, run by <operator> with region meta 1@127.0.0.1:7101
```
