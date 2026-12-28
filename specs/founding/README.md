# `founding`: a new shard beside another

Can the committee of one shard start a second, empty shard on the same nodes, only because the
directory asked for it, and can that shard go away again without anybody losing data?

A steward asks the directory for a new shard beside one it knows. That shard's members offer new
keys and agree, the directory says where the new shard stands, and the members start it. A
space moves there only once the new shard is seen to run. When no space is left there, the
directory can remove the shard, and each node deletes its copy when it sees a proof of that.

The code is `oleaph_meta::tenants` in `crates/meta`, and `Founding` in `crates/replication/bft`. The
model is [`founding.qnt`](founding.qnt).

## How it works

- **The directory remembers one wish for each shard** (`ask`, in the code `Ask::Found`). Each wish
  has a number of its own, its round. A new wish replaces the one before, but anybody can still show
  the proof of the old one.
- **A member offers a key for the round** (`post`), and agrees to the new shard with the keys that
  were offered (`consent`). Only nodes whose operators allow it do so, and none that already runs a
  shard with the same id. The new shard has the same members as the old one. Up to `f` of them may
  have offered no key, and they keep the one they have.
- **The directory records the new shard** once a quorum agreed to the wish that stands (`bear`,
  `Ask::Bear`). Each member of the old shard starts the new one when it reads that (`follow`), also
  if its operator did not agree. A shard run by fewer nodes would survive fewer failures.
- **The directory puts a space there** when it sees a proof that the new shard runs (`start`,
  `Ask::Start`). From then on [`tenants`](../tenants/README.md) describes what happens.
- **The directory removes a shard that holds no space** (`remove`, `Ask::Remove`). It keeps the id
  as removed for good and never asks for that id again. A wish that nobody fulfilled yet is only
  dropped (`forget`), because no node can have data for it.
- **A node deletes its copy on a proof of that** (`delete`). It keeps a small note with the id,
  because it reads the record of the birth again when it restarts (`replay`), and would
  otherwise start the shard a second time.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `oneFirst` | all nodes that hold a new shard hold the one the directory recorded, with the same members and keys, so one id never has two histories |
| `apart` | no node runs two shards with the same id, even if one came from where the directory cannot see |
| `keyedOnce` | a key offered for a round is used for one shard only |
| `wished` | every new shard was asked for, and at least `f + 1` honest nodes agreed whose operators allow it |
| `awaited` | the wishes still waiting and the shards already recorded do not contradict each other |
| `runningFirst` | a space goes only to a shard that a quorum started, and that is still there |
| `emptyLast` | a removed shard holds no space, takes none, and is not waited for |
| `goneForGood` | a node deletes only what the directory removed, and never starts it again |

## What it leaves out

- Whether a shard that was asked for ever starts. If too few operators allow it, the wish stands
  until another replaces it.
- A node that already runs a shard with the same id does not start the new one, which then survives
  fewer failures.
- A shard with others founded beside it. The code refuses to remove it before those.
- How a node deletes: the model does it in one step. The code writes the note first, so that a node
  that stops halfway continues when it starts again.
- How committees change ([`tenure`](../tenure/README.md)), and how shards follow the directory
  ([`registry`](../registry/README.md)).
- Replay against the code. `crates/meta/tests/global/founding.rs` tests what the code refuses.

Both instances have four members, of which one lies, two shards to start from, and at most three
wishes. In `n4` some operators do not allow new shards, and in `n4all` all do.
