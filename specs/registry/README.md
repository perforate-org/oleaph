# `registry`: who runs each shard

Can the record of who runs each shard be changed only by those allowed to?

One `bft` shard, `s0`, keeps the registry of the whole network: the operators, their nodes, the
committee of every `bft` shard, and which keys each shard owns. Every change is a typed record that
each replica checks in the same way, and gives the registry a new version. Other shards follow those
versions, with proofs from `s0`.

`s0` changes its own committee too. A shard accepts proofs only from the committee of `s0` that it
believes, and moves on to the next one, one epoch at a time, when the old one signed that it handed
over. It never takes this from the registry: a new committee also proves the version it found, and
that version still names the committee before.

A shard that follows no registry moves on to the next committee of each other shard that it believes
by the same rule. The model has that rule for `s0` alone.

The code is `oleaph_meta::global` in `crates/meta`, and for the shards that follow, `Listed` in
`crates/replication/bft`. The model is [`registry.qnt`](registry.qnt).

## Who must agree to a change

The rule is that whoever bears the risk must sign.

| Change | Who signs |
| --- | --- |
| Create a shard | a quorum of `s0`'s committee, and every member of the new one |
| Change a shard's committee | a quorum of the committee it has now |
| Let a shard believe a `cft` space's coordinator | a quorum of the shard's committee, and the space's operator |
| Let a space's operator import into a shard, or stop it | a quorum of the shard's committee |
| Split a shard | a quorum of its committee |
| Set what committees require of nodes | a quorum of `s0`'s committee |
| Say where a node or region can be reached | its operator |
| Publish the key a node will vote with next | the node |
| Record how far a shard has come | a quorum of a committee the registry knows for it |

New requirements apply to committees seated later. The same members may still change their keys
under stricter ones, because their shard has already made that change. If the registry refused it,
it could never follow that shard again.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `versioned` | every change makes exactly one new version |
| `freshIds` | no shard id and no space name is given out twice |
| `advancing` | an old statement of an operator, or old requirements, cannot be used again |
| `chained` | a committee has one node of each operator, and epochs follow one another without gaps |
| `required` | every committee met the requirements of its time |
| `consentedTo` | every change has the consent of an honest member of the committee that had to sign, and of the operator if that one is honest |
| `followers` | what another shard believes is a version the registry really had |
| `trusting` | the committee of `s0` that another shard believes is one `s0` really had, and never goes back behind the version the shard follows |
| `tiled` | the shards of a space cover all its keys, without overlap |
| `inStep` | a shard that follows owns the keys the registry says, even if it skipped versions |
| `fedByOperator` | a shard accepts imports only from the space's own operator |
| `oneFeed` | an operator imports into one range of a shard at most, from each space |
| `anchored` | the recorded progress of a shard never goes back |
| `seatedOnce` | a new member sits under the key it published, and no key seats anybody twice |

## What it leaves out

- How operators, nodes and `cft` spaces are added. The rules for signing are the same.
- Limits on regions. They work as the limits on data centers do.
- What a recorded state contains.

Instance `n4f1` has four operators, one of whom lies, and five nodes.

## Replay against the code

[`trace.rs`](../../crates/meta/tests/trace.rs) builds each recorded change, has it signed by those
who signed in the model, and gives it to `s0`'s ledger. When a shard follows, the test proves the
version to that shard's ledger. After each step it compares the registry, and what each shard owns
and believes.

A trace contains only changes that were accepted. That the code refuses the others is checked in
[`global.rs`](../../crates/meta/tests/global.rs).

Replay has found two differences so far:

- **In the model.** Shards without a replica could follow the registry. In the code only replicas
  can, and a shard made by a split starts from what its parent followed. The model now does the same
  (`bornStaleTest`, `unbornTest`).
- **In the code.** A new shard could miss a permission that was recorded for it before its parent
  followed the split. The nightly replay found this. The code now takes the permissions from the
  same version of the registry as the split (`bornMixTest`).

The runs in `traces/` are replayed by `cargo test -p oleaph-meta --features bft`. Most were chosen
because together they notice every mutant of the code that 100 random runs do. Five were chosen for
one rule each:

| Run | What happens in it |
| --- | --- |
| `n4f1-born-mix` | a new shard has a permission recorded before its parent followed the split |
| `n4f1-born-feed` | a shard made by a split accepts imports |
| `n4f1-unfeed` | a shard learns that it may no longer accept imports |
| `n4f1-pledge` | a node uses its published key, publishes another, and the committee changes |
| `n4f1-succeeded` | a shard believes the next committee of `s0`, and follows a version that names the one before |

Such runs are found by giving `quint run` an invariant that says they never happen. Traces older
than a field of the model do not have it, and the replay then skips that comparison. For traces
without `trusted`, it first moves the shard on to the committee that the followed version names.
