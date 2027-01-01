# `collect`: forgetting decisions

When can shards forget how a transaction was decided?

After a transaction across shards ends, each shard remembers the decision, because a late message
may still ask. That memory must not grow for ever. But a shard that forgets too early could give a
second, different answer.

A collector therefore works in two steps. First it puts up a _fence_ on every shard: from then on
the shard prepares nothing more of the old transactions, and a shard that still holds a part does
not accept the fence. Only when every shard has its fence does any of them forget.

A space may sync its disks only every so often, and a power loss then takes the last steps of a
shard. Here it may come at any moment, and takes them back to the last step that _binds_, which a
majority of the disks held before it was answered. All but one do: telling another shard than the
primary that the transaction committed may be lost, as the shard then holds its part again and is
told again.

The code is `Collector` in `crates/access/client`, and `Locks` and `KvState::decide` in
`crates/storage`, and which steps bind is `Effect` in `crates/replication/raft`. The model is [`collect.qnt`](collect.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `resolvable` | while any shard holds a part, the primary can still say how it was decided |
| `steady` | the primary never gives two different answers |
| `alike` | every shard that ends the transaction does so as the primary did |
| `once` | no shard ends it in two different ways, before and after it forgot |

## What it leaves out

- Splits. Both halves inherit the fence and the range that was forgotten.
- Lying writers. On a `bft` shard any writer may ask it to fence or forget. Every replica there
  refuses to forget anything from the last five minutes, so that whoever holds a part has time to
  ask.

Instance `three` has one transaction on three shards. The code is tested by
[`two_phase.rs`](../../crates/storage/tests/two_phase.rs), and with failures by
[`isolation`](../../crates/checks/sim/tests/sim/isolation) in the simulator.
