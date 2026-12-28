# `consent`: whether a change of the committee completes

If the members of a `bft` shard want to change their committee, can anybody keep them from it?

They make the change through the shard's own blocks. Each member posts the key it will vote with
next. Once a quorum has, each endorses the change that names those keys. Once a quorum endorsed the
same change, each offers it with their signatures, and the first of those that commits ends the
epoch.

If `f` members are silent, a quorum is all the others. So the change needs the word of every one of
them. But a leader refers only to the blocks it has in time, and the blocks of a member that is far
away may always come too late. After some rounds (`Depth`) they are too old to be taken in at all.

So the members do three things:

- **They repeat it.** A member offers what is not on record yet again every few rounds, whatever else
  it has to send, and keeps some room for that.
- **They hand it on.** What a member posted and nobody committed for a while, it sends to all others,
  and they offer it as well.
- **They keep more than the last word.** The record holds the last few changes that each member
  endorsed. Otherwise a liar could have an old endorsement of an honest member commit again each
  time, in place of its new one.

The code is `dag::member::posts`, `dag::core::posts` and `replica::annals` in
`crates/replication/bft`. The model is [`consent.qnt`](consent.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `soon` | the epoch ends within a number of rounds that depends only on the settings |
| `meant` | only the change that the honest members want is made |

Two scenarios show the hard cases: the leaders never take in a block of one honest member while a
liar repeats old endorsements, and members have more commands than their blocks may carry. `check.sh`
also takes away each of the rules above, one at a time, and requires that a check then fails.

[`changes_complete`](../../lean/README.md) proves the same in Lean for committees of every size.

## What it leaves out

- How the members agree on blocks, and that leader blocks go on to commit
  ([`dag`](../dag/README.md)). Here a leader block commits at least every `Gap` rounds.
- What happens after the change commits ([`tenure`](../tenure/README.md),
  [`settle`](../settle/README.md)).

There are four members with one liar, or seven with two. The runs are random, since the ends of
changes are too many steps away for the model checker.
