# `tenants`: many namespaces on one shard

Can many namespaces share a shard without affecting each other?

A small namespace does not need a `bft` shard of its own. A directory decides which shared shard
holds each namespace. It gives each shard a numbered list of tasks: open a namespace, give it away,
expect it, erase it. The shard does them in order, once each, and only has to remember how many it
did.

The model also covers the share of writes each namespace gets, prepaid credits, and what happens
when the credits run out. The code is `Tenant`, `Shared` and `Errand` in `crates/replication/bft`,
and `Tenants` in `crates/meta`. The model is [`tenants.qnt`](tenants.qnt).
[Shared shards](../../docs/shared-shards.md) explains how to use this.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `kept` | a namespace is in one place from opening to erasing, and loses nothing on the way |
| `asOwnersAsked` | only writes its owner signed for it apply, and each only once |
| `gone` | nothing is left anywhere of a namespace that the directory calls gone |
| `single` | a shard either holds a namespace, expects it, or gave it away |
| `alone` | a reserved shard holds no other namespace |
| `within` | nobody uses more writes than their share and the common reserve allow |
| `credited` | the total paid is what the cashier last signed, also after a move |
| `lasting` | a namespace nobody pays for any more is still covered for `Keep` ticks after its last write |
| `warned` | a namespace ends only after it owed for the whole grace period since the warning |
| `meant` | a namespace is erased only if its owner asked or it ended |
| `found` | the shard that the directory names holds the namespace, once its tasks are done |

## Choices worth knowing

- **Records of past writes stay on the shard** when a namespace moves away. If they moved too, an
  old write could apply again when the namespace comes back.
- **Any proof may be old.** The rules do not depend on why a move was asked for, or on how recent
  the proof for it is.
- **The end of a namespace is final.** After that it accepts no payment. So nothing that was paid
  for is ever erased.

## What it leaves out

- Copying the contents piece by piece. In the model they move in one step.
- Who gets the common reserve first. A lying member can also delay somebody's writes.
- That a proof about one namespace shows nothing of its neighbours. The tests of the state tree
  check that.
- Forgetting the records of old writes. The code does so once the writes have expired.

Instance `s2n3` has two shared shards, three namespaces, three moves and five writes. Runs are not
replayed against the code.
