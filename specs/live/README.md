# `live`: answers that follow the data

Is an answer that a page keeps on showing still the one that a read would give?

A node that keeps an answer up to date remembers what it read for it, the grants included. The
leader of each shard _watches_ what was read there, and tells of the first write to it. The node
then reads again. Now and then a leader also says up to which moment nothing changed. A page is
shown the answers of all its queries together, as of a moment at which each is known to stand.

The leader's part is the crate [`watches`](../../crates/shard/watches/src/lib.rs), and the node's is
[`live`](../../crates/access/client/live/src/lib.rs). The model is [`live.qnt`](live.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `shownIsTrue` | what is shown is what every query answers as of one moment |
| `heldStands` | an answer is never taken to stand past a write that changes it |
| `noneMissed` | where nothing is on its way to or from a node, what it holds is what the shards hold |
| `noneForgotten` | a query that is not watched is read again, or asked for again |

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
- The grants are read as the data are. To revoke one is a change like any other.

- When the leader is another, the node of the model may ask it to watch what the former one did. The
  code reads again instead, which the model lets a node do at any time.

## What it leaves out

- How a shard reads as of a moment, which is in [`snapshot`](../snapshot/README.md).
- `bft` shards, whose leaders are not to be believed alone.
- Whether a new answer always comes in the end, and how soon.

There are two shards, three keys, four transactions and two queries. A query reads other keys
depending on what the first ones hold.
