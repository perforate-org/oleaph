# `live`: answers that follow the data

Is an answer that a page keeps on showing still the one that a read would give?

A node that keeps an answer up to date remembers what it read for it, the grants included. The
leader of each shard _watches_ what was read there, and tells of the first write to it. The node
then reads again. Now and then a leader also says up to which moment nothing changed. A page is
shown the answers of all its queries together, as of a moment at which each is known to stand.

The leader's part is the crate [`watches`](../../crates/shard/watches/src/lib.rs), and the node's is
[`live`](../../crates/access/client/live/src/lib.rs). The model is [`live.qnt`](live.qnt).

On a `bft` shard, any member may lie, so no leader is believed alone. The node then reads from
`f + 1` members, and each of them watches. That is a model of its own,
[`committee.qnt`](committee.qnt), with one shard and one answer.

A page that a node [keeps](../pages/README.md) while nothing that it read changes is asked for again
each time somebody comes to see it. [`once.qnt`](once.qnt) is a model of that question.

A Redis client that [keeps copies](../../docs/redis.md#copies-that-a-client-keeps) of what it read
is told once when one may be wrong. [`mind.qnt`](mind.qnt) is a model of that. The node's part is
[`tidings`](../../crates/access/client/live/src/tidings.rs) and the door's is
[`tracking`](../../crates/access/doors/resp/src/connection/tracking.rs).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `shownIsTrue` | what is shown is what every query answers as of one moment |
| `heldStands` | an answer is never taken to stand past a write that changes it |
| `noneMissed` | where nothing is on its way to or from a node, what it holds is what the shards hold |
| `noneForgotten` | a query that is not watched is read again, or asked for again |

And of `committee.qnt`, of which one member lies:

| Invariant | Meaning |
| --- | --- |
| `heldStands` | an answer is never taken to stand past a write that changes it, whatever the liar says |
| `noneMissed` | once a node heard all that an honest watcher said, it holds what that one applied |
| `noneForgotten` | an honest member watches, or the node is to read again |

And of `once.qnt`:

| Invariant | Meaning |
| --- | --- |
| `current` | a page that is shown lacks nothing that was answered before its visitor came |

And of `mind.qnt`:

| Invariant | Meaning |
| --- | --- |
| `wrongIsTold` | whoever keeps a wrong copy is told, or the node is still to learn of the change |

## Rules behind this

- A watch is asked for after the read. The leader first looks at what it applied since the moment
  of the read, and tells of a change at once if there was one. If it no longer knows, it says that
  there was.
- A leader tells of a change once and forgets the watch. However many writes follow, the node reads
  once.
- Watches are only in the memory of a leader. The next leader has none, so its word that nothing
  changed counts only for what it was asked to watch itself.
- "Nothing changed" is said only up to the shard's closed time. A transaction that prepared before
  may still commit after it.
- On a `bft` shard, one word that something changed is enough to read again, and nothing changed
  only once every member that was read from says so. A liar can thus cost reads, but neither hide a
  change nor hold an answer back.
- The grants are read as the data are. To revoke one is a change like any other.
- Whether a page is still so is not asked as of a moment, since the clock of the node may be late.
  The leaders tell of all that they applied instead. A transaction that a leader has prepared may
  have been answered already, so the node asks again until those that began before the question
  ended. One that only read on that shard is not waited for, as it changes nothing there.
- When the leader is another, the node of the model may ask it to watch what the former one did. The
  code reads again instead, which the model lets a node do at any time.

## What it leaves out

- How a shard reads as of a moment, which is in [`snapshot`](../snapshot/README.md).
- How a node finds out who lies, to ask it last.
- Whether a new answer always comes in the end, and how soon.

There are two shards, three keys, four transactions and two queries. A query reads other keys
depending on what the first ones hold. `once.qnt` has two shards, two keys, six transactions, one
page and one visitor at a time. `mind.qnt` has one key, two clients and one change of leader. A key
that expires there is one that is written.
