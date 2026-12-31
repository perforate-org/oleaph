# `curp`: `cft` writes in one round trip

Can a `cft` write be complete after one round trip, before the log commits it?

A client sends its write to the leader and to all replicas at once. Each replica acts as a
_witness_: it notes the write, unless it already holds one for the same key. When the leader and
enough witnesses have the write, it is complete. With three or four replicas, all are needed.
With five, four are enough. If too few answer, the client waits for the log as usual.

If the leader fails, the new one asks a majority for their notes, and puts back every write that
could have been complete. This follows the CURP protocol. The code is `Core` and `witness.rs` in
`crates/replication/cft`, and [`curp.qnt`](curp.qnt) is the model.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `doneStays` | a complete write is never lost from the log |
| `doneInOrder` | of two writes to one key, one sent after the other completed comes later |
| `readsSeeDone` | a read sees every write to its key that completed before it |
| `once` | the log has each write once |
| `doneApplies` | every complete write takes effect |
| `givenUpStaysBehind` | a write its client gave up on never takes effect after that client's next write |
| `droppedNotDone` | a write the leader dropped never counts as complete |

## When disks are lost

[`replicas.qnt`](replicas.qnt) is a second, smaller model of the same writes. It gives each replica
a log and a disk of its own, which may lose everything. It checks `doneStays` and `doneInOrder`
through what `curp.qnt` leaves out:

- a replica that lost its notes, and is counted for them;
- a leader that another has replaced, and that goes on;
- an even number of replicas, of which half lose their disks.

`r3`, `r4` and `r5` have three to five replicas, and go up to term 3.

These are small numbers. For any number of replicas, terms and writes, the same two promises are
proved in Lean, from the rules in [`Fast.lean`](../../lean/Raft/Fast.lean).

## Instances

`n3` has three replicas, two writes and one key. `n5` has five replicas, three writes and two keys.
Both go up to term 3.

## What it leaves out

- How the log itself is agreed on. That is [`raft`](../raft/README.md).
- The leader's own check for conflicting writes. Safety does not need it, because the witnesses
  refuse them anyway. The code has it to give up on a fast write sooner.
- The loss of notes, which `replicas.qnt` has. The code writes them to disk and reads them back
  after a restart (`Core::remember`).

## How the code differs

- While the members are changing, a new leader puts back a write if enough of either the old or the
  new voters noted it. That may put back more than needed, which is safe.
- A write that is only in a snapshot may be put back and committed a second time. The state machine
  then ignores it, by the number that each client gives its writes.

Runs are not replayed against the code. The random tests in
[`fast.rs`](../../crates/replication/cft/src/core/tests/fast.rs) mix fast writes with crashes and
check the first two invariants and `once` on `Core`.
