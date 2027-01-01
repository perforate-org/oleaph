# Sharing a shard

A shard for every small space costs something even while nobody uses it. Many spaces can
share one [`bft`](bft.md) shard instead, and you can let anyone open one, limit what each uses, and
charge for it.

## Set it up

You need two kinds of shards, each with a charter:

- a **directory**, which knows which space is on which shard. Its charter has a line
  `steward <principal>`: who may add shards to it (`oleaph key <dir> --caller` prints the
  principal).
- one or more **shared shards**. Their charter has a line `shared <directory's shard id>`.

Then:

1. Have the shared shard's committee accept the directory's `vouchers`, with `amend` in the
   console. Once is enough, even if a committee changes later.
2. If they run on different nodes, give each node the other side's charter with `--charter`, and
   the keys of the other side's nodes with `--client`.
3. The steward runs `tenant 90 share 91` in the console of a node of the directory, here shard 90.
   New spaces can now go to shard 91.

The directory then also records the committee of shard 91 and its addresses, and follows it when it
changes. So clients need only the directory's charter. The shared shards learn each other's
committees from the directory too: every ten seconds, or every second while a space is on its
way. So whoever runs the directory also decides which committees they believe.
`tenant 90 shards` lists the shards that the directory may use, with their epochs.

If you ran `share` with the wrong charter, correct it with `tenant 90 stand 91` before the shard
holds a space. Once it holds one, not even the steward can replace its committee. Also run
`stand` once for each shard that was shared before the directory recorded committees.

To let anyone in, start the nodes of both with `--guests <n>`. They then accept up to `<n>`
connections from clients whose keys they do not know. Such a guest can read the directory, and
open, read and write a space of its own, and nothing else. All guests together get at most 512
MiB of memory and half of the cores. One IPv4 address, or one IPv6 /64, gets 32 connections and 64
MiB.

## Use a space

```sh
oleaph space --dir me --charter directory open shop
oleaph client --dir me --charter directory --space shop put apple red
oleaph space --dir me --charter directory erase shop
```

- The space belongs to the key in `--dir`. Only that key reads, writes and erases it. `erase`
  deletes everything in it for good.
- It holds keys and values, transactions within the space, and [apps](#run-apps). Graphs and
  transactions with other spaces do not work in one yet.
- A value with an expiry cannot be read after it expires. It counts as stored until the members
  delete it, and that deletion is free.

## Run apps

The owner of a space installs [apps](apps.md) in it:

```sh
oleaph apps --dir me --charter directory --space shop install till till.wasm
curl 'http://127.0.0.1:8080/shop/till/price?arg=apple'
```

- Anyone may call the apps of a space over HTTP, at a node that has the directory's charter, and need
  not sign. An app that has to know [who calls](apps.md#who-calls) asks for a signature itself. The
  data can still be read and written directly by the owner alone.
- An app reads and writes the keys of its own space only.
- A signed call that may write runs once, however often the request is sent. Its reply is kept until
  two minutes after the request expires, and counts as stored.
- What a call burns counts as units of the space: one, and one more for each 100,000 of fuel. A call
  that only reads counts for nothing. An app of some MiB takes more units than a space has in a second,
  so installing it can take a little longer.
- What the apps are made of counts as stored by the space.
- When a space moves to another shard, its apps move with it, and so do their timers. They answer as
  before.
- An app may set timers. A timer counts as stored until it fires, and firing it costs what a call
  does. One that comes due while the space has no units left, holds as much as it may, or has not been
  paid for waits until it may run.
- An app may send messages to the other apps of its space, and is told what they replied. A message
  waits like a timer, for an hour at most, and costs what the two calls do that it makes.
- What an app publishes reaches the WebSockets of its own space that listen, at every node, and goes
  on to after the space moved. What is published within seconds of the move may be missed. A message
  costs 3 units, and 10 more for each KiB of it.
- An app may call out over HTTP, and gets the response that `f + 1` members agree on. The rest is as
  in [other `bft` spaces](apps.md#call-out-over-http), and the owner lists the places with `oleaph apps
  --space shop outcalls api.example.com`. Besides:
  - An address inside a private network is refused even if you list it, and so is a port below 1024
    other than 80 and 443.
  - A request counts as stored until it is answered. A space may wait for 64 at a time: a call that
    asks for more fails with `429` and writes nothing.
  - The app is told `TimedOut` after a minute.
  - Each answer that a member gets costs 5 units, and 1 more for each KiB of it.
  - A request carries the same `Idempotency-Key` wherever its space moves.
- What the space [changes](changes.md) is not kept, and `oleaph changes` cannot follow it yet.
- [Daemons](daemons.md#apps-of-a-bft-space) of other spaces call the apps once the owner lets them
  in. The replies to the message that a daemon works on count as stored, and may take 1 MiB, not the
  16 MiB of elsewhere.
- An app may [ask something of a daemon](daemons.md#requests-from-a-bft-space) of another space, once
  the owner lets that in, and is told its response as elsewhere. Besides:
  - A request counts as stored until it is answered, and waits for that like a timer. There is no
    other limit to how many wait.
  - A request that waits goes along when the space moves, and is answered once all the same.
  - A daemon that the owner lets in no more gets none of them. The app is told `unknown` at once.
- [A CI service, or a machine of your own](apps.md#let-a-ci-service-publish-an-app), may put versions
  in place too, once the owner names it with `oleaph apps … --space shop publishers add till …`. A
  publisher puts versions of one app of the space in place without the owner's key. Besides what holds
  in other `bft` spaces:
  - The jobs are jobs of GitHub Actions on github.com or GitLab CI on gitlab.com, not of a GitLab of
    your own.
  - Pull requests are not shown, and the app has no files in a bucket.
  - A space has 16 publishers at most, which count as stored.
  - A step that a CI job takes costs the space what the owner's own would.
  - The publishers move with the space.
- The owner reads [what an app printed](apps.md#read-its-logs) with `oleaph logs`, as in other `bft`
  spaces, and nobody else does but the operator of a node, at its console. A node keeps up to 64 MiB
  for all the apps of such a space together, and at most 64 KiB a second. When the space moves, what
  its apps printed before stays on the nodes of the shard it was on, for 7 days, and `oleaph logs`
  shows that too.
- [`oleaph forward`](apps.md#send-the-logs-elsewhere) sends the logs of such a space on too. It
  goes on when the space moves, and sends what was logged before that and not sent by then.
- [Migrations](apps.md#change-the-data-an-app-keeps) work as in other `bft` spaces. The shard's
  members rewrite the data of an app that changed its format bit by bit, and each step costs what a
  call does. A step waits like a timer. A space that moves meanwhile goes on where it was.
- [A new version can go to some people first](apps.md#give-a-new-version-to-some-people-first), and
  its shard has it go on or back by itself, as in a shard of its own. How far it is moves with the
  space, and counts as stored.
- The space keeps the [history](apps.md#see-who-published-what) of its apps itself, the last 32
  changes of each. It moves with the space, counts as stored, and `oleaph apps history <app>` shows
  it to the owner.
- `fuel`, `read-fuel` and `memory` can be lowered but not raised.

## Tag the names

Without more, the first who asks for a name has it, and a name is free again once its space is
erased. Among people who do not know each other, add the line `names tagged` to the directory's
charter. It then puts a tag after every name:

```sh
oleaph space --dir me --charter directory open shop
# ok: shop-r6f6zyk is open
oleaph client --dir me --charter directory --space shop-r6f6zyk put apple red
```

- Everybody can open a `shop`, and each gets a different tag. Use the whole name from then on. If you
  lost it, `open shop` again: you get the space you have, not another.
- No tag is ever given twice. So whoever still uses the name of an erased space reaches nobody else's.
- A tag is seven letters and digits, without vowels and without those that look alike. It is made
  from the number of the space, which anyone can see in the directory: it is not a secret.
- The name you ask for has at most 55 characters.
- Decide this before the first space is opened, and write it in every member's charter.

## Limits

A write costs one unit, and one more for each KiB. Calls of apps [cost more](#run-apps). Every
space may use 100 units a second, and beyond that what is left of 1,000 units a second that all
share. When those are used up too, the write is refused, and works again the next second. So one
busy space does not hold up the others.

| What | Unless given | In the `shared` line |
| --- | --- | --- |
| Units a second for each space | 100 | 1st number |
| Units a second that all share | 1,000 | 2nd number |
| Size of a space | 256 MiB | 3rd, such as `64MiB` |
| Size of all together | 1 GiB | 4th, such as `2GiB` |

The line is `shared <directory> <each> <all> <size of each> <size of all>`, the same for all
members. A full space can still read and delete.

## Where spaces go

New spaces go to the shard that has the fewest, among those filled to less than 85%. After that
the directory's nodes move them by themselves:

- **From a busy shard.** When 80% of the shared units were used over a minute, the space that
  used the most of them moves to the shard with the most to spare, unless that would hardly help,
  as when it is busy all by itself. A few minutes pass before the next move.
- **From a full shard.** Above 90%, one space after another moves away: the smallest that
  brings the shard below 80%, if the other shard stays below 80% too.
- While a shard is above 90%, the largest size allowed shrinks with the space that is left: by half
  at 95%, and to nothing at 100%. Writes stop for the largest spaces first.

A steward can move one at any time:

```sh
oleaph space --dir steward --charter directory move shop 92
```

Data, owner and usage stay the same, and clients find the new place without a change. The owner can
go on writing. Only while the last changes are brought, usually for less than a second, the
space can be read but not written. If a move is cut short, run it again, or the other nodes
finish it. In the console, `tenant 90 move 3 92` does the same for the space with number 3 in
`tenants 90`.

### Empty a shard

To take a shared shard out of use, or to make changes to its nodes, a steward can have its spaces
moved away:

```text
tenant 90 empty 91
```

- No new space goes to shard 91 after that. The directory's nodes move those that are there to the
  other shared shards, many at a time, but fill none of these to 80% or more. A space that finds no
  room stays where it is until there is some, so share another shard first if they are full.
- The spaces can be used as during any other move.
- `tenants 90` lists what is still on shard 91.
- To undo it, run `tenant 90 share 91`. The spaces that moved stay where they are.

### Give a space a shard of its own

A space that has grown large can have a whole shard to itself. The steward reserves a shard that
holds no other space:

```sh
oleaph space --dir steward --charter directory reserve shop 93
```

- The space moves there as with `move`. After that no other space can be opened on shard 93
  or moved to it, and the nodes do not move this one away by themselves.
- Do not `share` shard 93 first. Running `tenant 90 stand 93` is enough.
- The `shared` line in the charter of shard 93 still sets how much can be written and stored.
- In the console, `tenant 90 reserve 3 93` does the same.
- To undo it, `move` the space to a shared shard, and then run `tenant 90 share 93`.

You do not have to set up shard 93 yourself. With `like`, a new shard starts on the same nodes as a
shared shard you already have, and the space moves there:

```sh
oleaph space --dir steward --charter directory reserve shop 93 like 91
```

- Choose an id that no shard has. It usually takes a minute or two. You can go on writing to the
  space: it is read-only only for a moment at the end. `tenant 90 shards` shows how far it came.
- The new shard has the limits and prices of shard 91.
- To add a shared shard instead, run `tenant 90 share 93 like 91` in the console.
- A new shard costs the operators of shard 91. So a node agrees only if it was started with
  `--founding <n>`, and to at most `<n>` shards. When enough nodes agree, a quorum, the others hold
  the shard too: with fewer nodes it would survive fewer failures.
- The new shard has no charter file. Its nodes remember it in their data directories. To take its state
  out of an archive, use the charter of the shard it was started `like`, and add `--shard 93`
  ([Backup](backup.md#restore-a-bft-space)).

A shard that was started with `like` can be removed again. Its nodes then delete its data and its
keys:

- **One that a single space had to itself** goes by itself within a minute or so after the space
  moved away or was erased.
- **One that spaces share** goes when a steward runs `tenant 90 remove 94` in the console. It has to
  hold no space by then, so [empty it](#empty-a-shard) first. No shard that was started `like` it may
  be left.
- **One that did not start yet**, because too few nodes agreed, is given up with the same command.

The id of a removed shard cannot be used again. If the nodes keep an archive, what it recorded of the
shard stays there until the days to keep are over.

## Take a space back

If an app or a mistake damaged the data of a space, its owner can take the space back to an earlier
moment:

```sh
oleaph space --dir me --charter directory restore shop --at 2026-12-31T15:00:00+09:00
# ok: shop is as it was at 2026-12-31T06:00:00.000000000Z; to undo that, restore it --at 2027-01-01T02:10:07.000000000Z
```

- The space then holds what it held at that moment, and its apps are the versions of then. What was
  written later is no longer in it. Clients need no change, and the other spaces on its shard stay as
  they are.
- Moments are whole seconds: with `--at 15:00:07.5`, the space is as it was when 15:00:07 began, on
  the clock of its shard.
- Another shared shard gets the old contents, and the space moves there once they are complete. Until
  then it can be used as before, and `restore shop --cancel` calls it off.
- To undo it, run the command that it prints. What was written in the last second or two before
  the space moved may be missing then.

It works when:

- A node that held the shard at that moment [keeps an archive](backup.md), and still has that moment:
  the last seven days unless told otherwise. If none does, the space stays as it is, and waits.
- There is another shared shard with room. If its nodes are not the ones that keep the archive, they
  need the keys of those with `--client`, as [above](shared-shards.md#set-it-up).
- The space was open at that moment, and does not have a [shard of its
  own](#give-a-space-a-shard-of-its-own): that one is [restored whole](backup.md#restore-a-bft-space).

Some things do not go back:

- What apps sent to other services. A timer that was set at that moment goes off again, and an app that
  was waiting for an answer to a request is told `TimedOut`.
- Signed calls from the minutes before the space moved. One that has not expired runs again if somebody
  sends it again.
- Values whose expiry has passed since.
- What was paid, and the units used.

## Charge for it

With a line `prepaid <principal> <price> <price> <days>` in the shared shard's charter, spaces
pay in advance, in credits. The prices are for one unit, and for storing 1 GiB for one second. Only
that principal can tell the shard what was paid. If a trillion credits are a dollar,
`prepaid <principal> 270000 54000 43` makes a million writes of one unit cost $0.27, and 1 GB a
month about $0.13.

```sh
oleaph space --dir cashier --charter directory pay shop 5000000000000
oleaph space --dir me --charter directory balance shop
```

- `pay` names the total that was ever paid, so telling it twice does not count twice.
- When what is left covers only `<days>` more of storing what is there, writes are refused. Reading
  and deleting still work, so the owner can take the data out or pay. A space that never paid
  cannot be written.
- Each space counts as 2 KiB even when empty. Use the same prices on all shards of a directory.
- A space that stopped paying stays, unless the line ends with one more number: that many days
  after the balance reached zero, the nodes delete it (`… 43 90` for 90 days). `balance` shows how
  long is left. Paying for what is stored stops the deletion, until it has begun.

Keys are free, so one person could take every name, unless names are
[tagged](#tag-the-names), and fill the shards. Add `opener <principal>` to the directory's
charter, and only that principal opens spaces. This is usually the one that takes the payments,
and it opens a space for the principal of whoever paid. It can neither write nor erase it
afterwards.

```sh
oleaph space --dir cashier --charter directory open-for shop <principal>
oleaph space --dir cashier --charter directory pay shop 5000000000000
```
