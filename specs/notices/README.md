# `notices`: what transactions tell those who listen

On a `bft` space, does everyone who listens hear only what transactions that committed said, once
and in one order?

A client of PostgreSQL has others told something with `NOTIFY`. On a `cft` space the node that the
client is connected to tells the others once the transaction is committed. On a `bft` space nobody
believes a single node. There the message travels inside the transaction, and the shard that decides
the transaction tells it as it decides. Each member of that shard tells every node, and a node
believes what `f + 1` members tell alike, as one of them at least is honest.

The model is [`notices.qnt`](notices.qnt). In the code, a transaction takes a message with it in
[`Basis::tell`](../../crates/access/client/src/direct/basis.rs), and where it is decided is chosen
in [`across.rs`](../../crates/access/client/src/across.rs). The members collect what was told at a
height in [`posts.rs`](../../crates/replication/bft/src/replica/rules/apps/posts.rs), and a node
decides whom to believe in [`vouching.rs`](../../crates/net/src/bft/vouching.rs). What apps publish
goes the same way from the members on.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `onlyCommitted` | nobody hears what no committed transaction said, though a member lies |
| `atMostOnce` | nobody hears anything twice |
| `inOrder` | everyone hears things in the order in which their transactions committed, so no two hear them in different orders |

## Rules that are easy to miss

- **Whoever tells something decides its transaction on the same shard as all others**: the one with
  the space's catalog, even if the transaction changes nothing there. Were it the shard of the data,
  two nodes could hear two shards in different orders.
- **Only the shard that decides tells.** The other shards of a transaction hear of the decision
  later, each at a moment of its own.
- **Something may be lost**, as on any `LISTEN`. A node hands out a later message as soon as enough
  members tell it, and an earlier one that only then gets enough comes too late. Members that missed
  a copy can cause that, and so can one that lies, by being quick with the later message. It cannot
  make a message up or move one.

## What it leaves out

- How the members agree on an order ([`dag`](../dag/README.md)), and how a transaction across shards
  commits ([`txn`](../txn/README.md)).
- Changes of the committee, and shards that many spaces share.
- That a node which is a member itself hears its own replica instead of the others.

Instance `two` has two shards, four members of which one lies, two nodes, and three transactions:
one that changes something at home, one elsewhere, and one on both.
