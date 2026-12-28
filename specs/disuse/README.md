# `disuse`: deleting old versions of apps

When can the body of an old version of an app be deleted from the meta shard?

A `cft` shard logs only the digest of each version of its apps. The bodies are in the meta shard,
and whoever runs a call fetches the body from there. A replica that starts again runs its log from
its last _image_ on, with the versions of that time. If one of those bodies were gone, the replica
would wait for it for ever.

So the meta shard needs to know how far back each replica may go. Each change of the versions a
space keeps gets a _stamp_, one more than the last. A shard logs the versions together with their
stamp. Each replica reports the stamp in the image on its disk. A body that was left at a stamp is
deleted once every replica's image is of that stamp or later.

This is a design. The code does not delete bodies yet: it keeps every one, in
[`bodies.rs`](../../crates/meta/src/apps/bodies.rs). The model is [`disuse.qnt`](disuse.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `runnable` | every member can get each body that its log may run, also after it starts again |
| `installable` | the version that the records name can be had whole |
| `joinable` | there is always a member from whose image a new one can start |

## Rules behind this

- A report is of the image on the disk, not of the current state. After a restart, only the image
  counts.
- A shard skips versions with a stamp that is not newer than its own. A leader may log late what it
  read before the last change, and that body may be gone.
- The reports of a shard count only when all members of one membership report that same membership.
  Otherwise a new member, which started from an old image, could be overlooked.
- The shards that reported must cover all keys. Otherwise a shard that has just split off could be
  overlooked.
- A node taken into a shard always starts from the image of a member. A node that was left out and
  comes back may still have its old log, and the bodies for that may be gone. It drops that log
  ([`raft`](../raft/README.md)).
- A change of members leaves one that has started, for new members to start from. In the code, the
  voters that commit the change hold the log up to it.
- A body stays while another kept body is packed over it.
- While a new version goes to [some people first](../rollout/README.md), the app runs two versions,
  and both bodies stay. One that is stopped was left at that moment, like any other.

## What it leaves out

- A member that is down holds back the deletion until it returns or is replaced. That is on
  purpose: bodies kept too long cost space, and a body deleted too early stops a replica.
- A quiet shard rarely writes an image. It needs to write one when it holds a body back.
- Restoring a space to a past moment. The archive has to keep its own copies of the bodies.
- An app's kept versions are only those it runs. The rule is the same for those before it.
- That the replicas agree on their log is checked by [`raft`](../raft/README.md).

CockroachDB does something similar inside one group of replicas. It keeps large files beside the
log, and deletes them when the log is
[truncated](https://github.com/cockroachdb/cockroach/blob/v20.2.0/docs/RFCS/20170601_raft_sstable_sideloading.md).
Here the bodies are shared by all shards, so the shards have to report.

Instance `two` has three nodes, of which two are members at first, three bodies, and one shard that
may split once.
