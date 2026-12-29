# `tenants`: many spaces on one shard

Can many spaces share a shard without affecting each other?

A small space does not need a `bft` shard of its own. A directory decides which shared shard
holds each space. It gives each shard a numbered list of tasks: open a space, give it away,
expect it, erase it. The shard does them in order, once each, and only has to remember how many it
did.

The model also covers the share of writes each space gets, prepaid credits, and what happens
when the credits run out. The code is `Tenant`, `Shared` and `Errand` in `crates/replication/bft`,
and `Tenants` in `crates/meta`. The model is [`tenants.qnt`](tenants.qnt).
[Shared shards](../../docs/shared-shards.md) explains how to use this.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `kept` | a space is in one place from opening to erasing, and loses nothing on the way |
| `asOwnersAsked` | only writes its owner signed for it apply, and each only once |
| `gone` | nothing is left anywhere of a space that the directory calls gone |
| `single` | a shard either holds a space, expects it, or gave it away |
| `alone` | a reserved shard holds no other space |
| `within` | nobody uses more writes than their share and the common reserve allow |
| `credited` | the total paid is what the cashier last signed, also after a move |
| `lasting` | a space nobody pays for any more is still covered for `Keep` ticks after its last write |
| `warned` | a space ends only after it owed for the whole grace period since the warning |
| `meant` | a space is erased only if its owner asked or it ended |
| `found` | the shard that the directory names holds the space, once its tasks are done |

## Choices worth knowing

- **Records of past writes stay on the shard** when a space moves away. If they moved too, an
  old write could apply again when the space comes back.
- **Any proof may be old.** The rules do not depend on why a move was asked for, or on how recent
  the proof for it is.
- **The end of a space is final.** After that it accepts no payment. So nothing that was paid
  for is ever erased.

## What it leaves out

- Copying the contents piece by piece while the owner writes. In the model they move in one step,
  and [`leaving`](../leaving/README.md) checks the rest.
- The tags a directory may put after names. In the model a name is one space's at a time. The tests
  of `Naming` check that no tag comes twice.
- Who gets the common reserve first. A lying member can also delay somebody's writes.
- That a proof about one space shows nothing of its neighbours. The tests of the state tree
  check that.
- Forgetting the records of old writes. The code does so once the writes have expired.

Instance `s2n3` has two shared shards, three spaces, three moves and five writes. Runs are not
replayed against the code.
