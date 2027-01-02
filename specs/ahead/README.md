# `ahead`: an app's call across `bft` shards

Does an app's call across `bft` shards run once, even if its coordinator lies?

A call may read and write keys on several shards. On `bft` shards nobody may trust the node that
coordinates it. So the coordinator sends every shard a _claim_: the list of all that the call read,
on all shards. Each shard compares its own part with its own data, runs the call itself on the
claim, and prepares only what the call writes there. The shards then decide with proofs about that
same claim, as in [`txn`](../txn/README.md).

The shard of the call's first key is its _home_. It always takes part, and in the same commit notes
the request and the reply. So a request that is sent again gets the first reply, and does not run
twice.

An app may also receive the answer to something it asked for, or a timer. Such an answer is not
signed by a user, and only the home knows which answer its members agreed on. So the other shards
prepare their parts only after a proof that the home prepared its own.

A call may draw random values, which nobody may know ahead, choose, or draw again. So it asks its home
for one. The home gives it one, whoever asked sees it, and from then on the home has the request run
with that value: its members do if nobody else does. The other shards prepare their parts only after
a proof that the home prepared its own, and so with that value.

The code is `Claim` and `KvState::run_ahead` in `crates/storage`, and `across/ahead.rs` in
`crates/access/client`. The model is [`ahead.qnt`](ahead.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `genuine` | a call commits only on what every shard really held at that moment |
| `conserved`, `whole` | calls move amounts between shards without making or losing any, and never by halves |
| `atomic` | no shard commits a call that another aborts for the same claim |
| `once` | a request runs at most once, however often it is sent |
| `answered` | a request sent again gets the reply of its one run |
| `asksOnce` | what a call asks for, such as an HTTP request, is asked for once if it commits and never if it does not |
| `unmoved` | an answer that somebody made up is never prepared |
| `unchosen` | a request that draws runs with the one value that its home gave it |
| `kept` | a request that was given a value is kept until it ran, whoever stops |

## What it leaves out

- When requests expire and their records are forgotten. [`letters`](../letters/README.md) covers
  that for messages.
- Clocks that differ, the version of the app, and the limit on how long a call may run.

There are two shards that hold a number each, and the home, which holds none. `c2` has two calls of
different requests, `r2` two calls of the same request, `a2` a true and a made-up answer, and `d2`
a request that draws, made twice. Runs are not replayed against the code.

## Related work

The home takes part in every phase, because protocols in which some shard joins only at the end can
break when messages are sent again (Byzcuit, arXiv 1901.11218). To keep the reply together with the
write is the idea of RIFL (SOSP '15). The order for answers, where the receiving shard waits for a
proof, is that of Kronos (arXiv 2403.03655).
