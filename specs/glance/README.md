# `glance`: plain reads of the newest value

Does a plain read return the newest value while transactions are finishing?

A client hears that its transaction committed as soon as the primary decided. Another shard may not
know yet, and still hold the old value. A plain read there must not return it. There are two ways to
prevent that:

- **On a `cft` shard the reader asks.** The shard returns the value together with every prepared
  transaction that would change it. The reader asks the primary of each one. If one has committed,
  the reader tells the shard and reads again.
- **On a `bft` shard the client waits.** It remembers which shards it still has to tell about its
  own transactions, and reads those keys only after it told them.

The code is `across/glance.rs` and `across/telling.rs` in `crates/access/client`. The model is
[`glance.qnt`](glance.qnt).

## What it checks

`safety` says that no reader gets a value older than it must. A reader that asks never gets one
older than anybody was told before it started, so plain reads and transactions together are
linearizable. A client that waits always sees its own committed writes. On a `bft` shard, other
clients may see a value that is a little old.

## What it leaves out

- Reads of several keys at once. Each key is the newest on its own shard, but together they need not
  be from one moment.
- Whether a read ends. The code gives up after 96 tries with `Error::Contended`.

Instance `g2` has two shards, two transactions, two readers that ask and one client that waits. In
the simulator, [`glance.rs`](../../crates/checks/sim/tests/sim/isolation/glance.rs) and
[`early.rs`](../../crates/checks/sim/tests/sim/isolation/early.rs) check the same on the real code.
