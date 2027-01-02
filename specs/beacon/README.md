# `beacon`: random values that nobody knows ahead

Can the members of a `bft` shard give a call random values that nobody could tell before the call
had its place in the ledger, and that are the same on every member?

A draw made of the call and its moment is the same on every member, but whoever sends the call can
work it out first, and send only the calls that win. Here the committee makes the value:

1. Members deal secrets ahead of time, many at once. A dealer cuts each secret into shares, of which
   any `F + 1` make it, and gives one to each member. One hash over all the shares, the root, goes
   in the ledger.
2. A dealing is held once `2F + 1` members say in the ledger that they have their shares of it. The
   first `F + 1` dealings held make a batch. At least one of its dealers is honest.
3. A block that asks for a value takes the next place of the batch as it gets its own place in the
   ledger. Only then do honest members show their shares of that place.
4. Whoever has `F + 1` shares of a secret makes all the others from it, and compares the root. If it
   is not the one in the ledger, the secret counts as none, for everyone.
5. A shard that split, or was restored to an earlier moment, starts its batches anew.

A block's value is a hash of the secrets at its place. Each call draws from that value and its own
number, so a block waits once, however much its calls draw.

The model is [`beacon.qnt`](beacon.qnt). The code is the crate
[`oleaph-beacon`](../../crates/replication/beacon/src/lib.rs): `draws.rs` reads the ledger, and
`dealer.rs` deals, keeps and shows the shares.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `unforeseen` | the members that lie, all together, could tell no value before its block had its place |
| `agreed` | whoever opens a value finds the same, whichever shares they have |
| `opens` | honest members can open every value that a block has, though every liar is silent |

## What it leaves out

- How the members agree on the ledger, which is in [`dag`](../dag/README.md).
- The hash and the sharing of secrets, which count as perfect: a secret is known to its dealer, to
  whoever has `F + 1` of its shares, and to nobody else.
- A liar that writes the root of another member as its own. The ledger takes a root once, so the
  other member deals again.
- A liar that takes over more members as time goes on. The members that lie are the same from the
  start.
- A call that fails on purpose when it does not like what it drew. What it wrote is gone then, and
  the caller can try again.
- Whether a batch is always ready in time. A call that finds none fails, and is made again.

The checks are scenarios, random runs, and changes to the model that some check has to catch. The
model checkers that look at every run, Apalache and TLC, did not finish on this model, as it reads a
whole ledger again at every step. So the invariants are tested, not proven. Runs are not replayed
against the code, whose tests run a committee of four members.
