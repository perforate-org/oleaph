# `settle`: when a member may delete old state

Can a `bft` member that fell behind always get what it is missing?

Members delete old blocks. One that was away for long needs a copy of the state instead, and it
believes a state only if a quorum signed for it. A quorum may not have signed the newest state yet:
some members lie, and others are behind themselves. If the rest had deleted the older state by then,
nobody could help.

So a member keeps the last state a quorum signed for, and every block after it, until a quorum signs
for a later one. The signatures that end an epoch name its final state too, so that state can be
shown to the members of the next committee.

A large state takes longer to copy than the others need to settle on the next one. So a member also
keeps an older signed state while somebody is still copying it.

A member takes in blocks only while a quorum of its committee says that it is still in the same epoch
([`tenure`](../tenure/README.md)). A member that ended the epoch and waits for others to do so says
yes too. Otherwise the others could not get the last blocks they need to end it.

A split leaves a new shard, which can hold a lot. A member starts to serve it right away and writes
it to disk in the meantime. Until that is done, the member keeps no state of after the split on
disk. If it stops, it starts again from before the split and makes the new shard once more.

The code is `dag::Member`, `Depot` and `Transfer` in `crates/replication/bft`. The model is
[`settle.qnt`](settle.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `helped` | somebody can always send a member that is behind its next block, or a signed state, however many epochs it missed; if members of its committee are an epoch behind it, they are helped first |
| `provable` | a member can show the state it settled on to somebody who knows only the first committee |
| `handedOn` | a member that stops at any moment starts again from before a split, or with the new shard on disk |

`helped` says that help exists. That the member asks for it and receives it is not checked.

## What it leaves out

- How members agree on blocks ([`dag`](../dag/README.md)) and who may hold which key
  ([`tenure`](../tenure/README.md)).
- What the new shard of a split decides. A member that was behind at the split waits until a quorum has
  signed for the new shard's first state.

Four seats, three epochs and six heights. In `n4c1` one member lies. In `n4c0` nobody of the old
committee sits in the next one. In `n4s1` a height splits the shard. Runs are not replayed against
the code.
