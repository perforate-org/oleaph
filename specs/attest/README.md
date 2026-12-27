# `attest`: certificates of a `bft` shard's state

When can a client believe what one `bft` member says about the shard's state?

A client that asks one member cannot simply trust the answer. So every block a member makes names
the state that member has applied: a height and a hash. When `f + 1` members name the same state,
their signatures make a certificate, because at least one of them is honest. A client believes an
answer that comes with a proof under such a certificate.

The code is `Witnesses` and `Certificate` in `crates/replication/bft`, and `proved` in
`crates/access/client`. The model is [`attest.qnt`](attest.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `trueRoots` | a certificate an honest member holds names the real state at its height |
| `freshAsItSays` | an honest member was at that height at the time the certificate gives, or later |
| `enoughSigners` | a certificate has at least `f + 1` signers |
| `clientsBelieveOnlyTheTruth` | the first two hold for any certificate a client could be given, even one put together by the liars |

## What it leaves out

- How members agree on each height. That is [`dag`](../dag/README.md).
- The change from one committee to the next. That is [`tenure`](../tenure/README.md).

Instance `n4f1` has four members, one of which lies, and two heights. Runs are not replayed against
the code.
