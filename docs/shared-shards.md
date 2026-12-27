# Sharing a shard

A shard for every small namespace costs something even while nobody uses it. Many namespaces can
share one [`bft`](bft.md) shard instead, and you can let anyone open one, limit what each uses, and
charge for it.

## Set it up

You need two kinds of shards, each with a charter:

- a **directory**, which knows which namespace is on which shard. Its charter has a line
  `steward <principal>`: who may add shards to it (`oleaph key <dir> --caller` prints the
  principal).
- one or more **shared shards**. Their charter has a line `shared <directory's shard id>`.

Then:

1. Have the shared shard's committee accept the directory's `vouchers`, with `amend` in the
   console. Once is enough, even if a committee changes later.
2. If they run on different nodes, give each node the other side's charter with `--charter`, and
   the keys of the other side's nodes with `--client`.
3. The steward runs `tenant 90 share 91` in the console of a node of the directory, here shard 90.
   New namespaces can now go to shard 91.

The directory then also records the committee of shard 91 and its addresses, and follows it when it
changes. So clients need only the directory's charter. The shared shards learn each other's
committees from the directory too: every ten seconds, or every second while a namespace is on its
way. So whoever runs the directory also decides which committees they believe.
`tenant 90 shards` lists the shards that the directory may use, with their epochs.

If you ran `share` with the wrong charter, correct it with `tenant 90 stand 91` before the shard
holds a namespace. Once it holds one, not even the steward can replace its committee. Also run
`stand` once for each shard that was shared before the directory recorded committees.

To let anyone in, start the nodes of both with `--guests <n>`. They then accept up to `<n>`
connections from clients whose keys they do not know. Such a guest can read the directory, and
open, read and write a namespace of its own, and nothing else. All guests together get at most 512
MiB of memory and half of the cores. One IPv4 address, or one IPv6 /64, gets 32 connections and 64
MiB.

## Use a namespace

```sh
oleaph namespace --dir me --charter directory open shop
oleaph client --dir me --charter directory --namespace shop put apple red
oleaph namespace --dir me --charter directory erase shop
```

- The namespace belongs to the key in `--dir`. Only that key reads, writes and erases it. `erase`
  deletes everything in it for good.
- It holds keys and values, and transactions within the namespace. Graphs, apps and transactions
  with other namespaces do not work in one yet.
- A value with an expiry cannot be read after it expires. It counts as stored until the members
  delete it, and that deletion is free.

## Limits

A write costs one unit, and one more for each KiB. Every namespace may use 100 units a second, and
beyond that what is left of 1,000 units a second that all share. When those are used up too, the
write is refused, and works again the next second. So one busy namespace does not hold up the
others.

| What | Unless given | In the `shared` line |
| --- | --- | --- |
| Units a second for each namespace | 100 | 1st number |
| Units a second that all share | 1,000 | 2nd number |
| Size of a namespace | 32 MiB | 3rd, such as `64MiB` |
| Size of all together | 128 MiB | 4th, such as `1GiB` |

The line is `shared <directory> <each> <all> <size of each> <size of all>`, the same for all
members. A full namespace can still read and delete.

## Where namespaces go

New namespaces go to the shard that has the fewest, among those filled to less than 85%. After that
the directory's nodes move them by themselves:

- **From a busy shard.** When 80% of the shared units were used over a minute, the namespace that
  used the most of them moves to the shard with the most to spare, unless that would hardly help,
  as when it is busy all by itself. A few minutes pass before the next move.
- **From a full shard.** Above 90%, one namespace after another moves away: the smallest that
  brings the shard below 80%, if the other shard stays below 80% too.
- While a shard is above 90%, the largest size allowed shrinks with the space that is left: by half
  at 95%, and to nothing at 100%. Writes stop for the largest namespaces first.

A steward can move one at any time:

```sh
oleaph namespace --dir steward --charter directory move shop 92
```

Data, owner and usage stay the same, and clients find the new place without a change. During the
move the namespace can be read but not written, for less than a second if it is small. If a move is
cut short, run it again, or the other nodes finish it. In the console, `tenant 90 move 3 92` does
the same for the namespace with number 3 in `tenants 90`.

### Give a namespace a shard of its own

A namespace that has grown large can have a whole shard to itself. The steward reserves a shard that
holds no other namespace:

```sh
oleaph namespace --dir steward --charter directory reserve shop 93
```

- The namespace moves there as with `move`. After that no other namespace can be opened on shard 93
  or moved to it, and the nodes do not move this one away by themselves.
- Do not `share` shard 93 first. Running `tenant 90 stand 93` is enough.
- The `shared` line in the charter of shard 93 still sets how much can be written and stored.
- In the console, `tenant 90 reserve 3 93` does the same.
- To undo it, `move` the namespace to a shared shard, and then run `tenant 90 share 93`.

You do not have to set up shard 93 yourself. With `like`, a new shard starts on the same nodes as a
shared shard you already have, and the namespace moves there:

```sh
oleaph namespace --dir steward --charter directory reserve shop 93 like 91
```

- Choose an id that no shard has. It usually takes a minute or two, and the namespace is read-only
  only while it moves. `tenant 90 shards` shows how far it came.
- The new shard has the limits and prices of shard 91.
- To add a shared shard instead, run `tenant 90 share 93 like 91` in the console.
- A new shard costs the operators of shard 91. So a node agrees only if it was started with
  `--founding <n>`, and to at most `<n>` shards. When enough nodes agree, a quorum, the others hold
  the shard too: with fewer nodes it would survive fewer failures.
- The new shard has no charter file. Its nodes remember it in their data directories. You cannot yet
  take it back to an earlier time with `--restore … --at`, or remove it.

## Charge for it

With a line `prepaid <principal> <price> <price> <days>` in the shared shard's charter, namespaces
pay in advance, in credits. The prices are for one unit, and for storing 1 GiB for one second. Only
that principal can tell the shard what was paid. If a trillion credits are a dollar,
`prepaid <principal> 270000 54000 43` makes a million writes of one unit cost $0.27, and 1 GB a
month about $0.13.

```sh
oleaph namespace --dir cashier --charter directory pay shop 5000000000000
oleaph namespace --dir me --charter directory balance shop
```

- `pay` names the total that was ever paid, so telling it twice does not count twice.
- When what is left covers only `<days>` more of storing what is there, writes are refused. Reading
  and deleting still work, so the owner can take the data out or pay. A namespace that never paid
  cannot be written.
- Each namespace counts as 2 KiB even when empty. Use the same prices on all shards of a directory.
- A namespace that stopped paying stays, unless the line ends with one more number: that many days
  after the balance reached zero, the nodes delete it (`… 43 90` for 90 days). `balance` shows how
  long is left. Paying for what is stored stops the deletion, until it has begun.

Keys are free, so one person could take every name. Add `opener <principal>` to the directory's
charter, and only that principal opens namespaces. This is usually the one that takes the payments,
and it opens a namespace for the principal of whoever paid. It can neither write nor erase it
afterwards.

```sh
oleaph namespace --dir cashier --charter directory open-for shop <principal>
oleaph namespace --dir cashier --charter directory pay shop 5000000000000
```
