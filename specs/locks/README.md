# `locks`: locks that applications agree on

Do connections to different nodes ever hold the same `pg_advisory_lock` at once?

Whoever holds the lock has a key of its own beside those of others who share it, all on one shard.
A second key, on any shard, says that this holder is still there. That key expires unless it is
renewed, so a node that dies or is cut off keeps nobody waiting for long.

To take the lock, a connection reads who holds it, asks which of them are still there, and puts its
own key in place of those that are gone, unless somebody changed the holders since. It may ask
outside the transaction, because a holder that is gone never comes back: a connection that takes a
lock later counts as another holder.

A connection counts its term from before it asked for it to be renewed, so it never believes in its
lock for longer than others do. A transaction that began with the lock commits only if the key is
still there at that moment.

The code is `connection/locks/` in `crates/access/doors/postgres`, and `Transaction::rely` in
`crates/access/query`. The model is [`locks.qnt`](locks.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `oneAtATime` | no two connections believe at once that they hold a lock that they cannot both hold |
| `nonePast` | no transaction that began with the lock commits while somebody else holds it |
| `knownIsHeld` | a connection that believes that it holds the lock does |

Who gives up when several wait for each other is not modelled: that is about being served, not about
safety. Instance `four` has two connections that exclude each other and two that share the lock.
