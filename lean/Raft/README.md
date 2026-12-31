# Lean proof of the `cft` consensus

Can a `cft` shard lose a write that it answered?

No, whatever the number of its replicas and however long it runs, even if disks fail while its
members change, as long as every replica writes to its disk before it answers.
[Lean](https://lean-lang.org) checks the proof here. The rules are those of the Raft that Oleaph
wrote for itself ([`specs/raft`](../../specs/raft/README.md)) and of its fast path
([`specs/curp`](../../specs/curp/README.md)).

## What is proved

[`Theorems.lean`](Theorems.lean) states it:

| Theorem | Meaning | In `raft.qnt` |
| --- | --- | --- |
| `never_lost` | every leader, from the one that answered a write on, holds that write | `leaderCompleteness` |
| `one_history` | of what two replicas know committed, at any two times, one is the start of the other | `stateMachineSafety` |
| `one_leader` | a term has at most one leader | `electionSafety` |
| `on_disk` | what was answered was on the disks of a quorum, and each still holds it unless its disk failed since | `durability` |
| `shows` | an append that would cut what is committed shows it, also to a replica that keeps only a snapshot of that | (not stated there) |
| `fast_never_lost` | the same as `never_lost`, for a write answered on the fast path | (in `specs/curp`) |
| `fast_in_order` | nor is it overtaken: a write that clashes with it, and was sent after it was done, comes later | (in `specs/curp`) |

They hold for:

- any number of replicas, terms, entries and changes of members, also changes that swap all of them
- replicas that crash and come back, at any moment and however often
- disks that lose a part of the log, all they held, or the last note of the replica's own state,
  one after the other or all at once
- a network that loses, delays, repeats and reorders messages, for any time

If too many disks are lost, no leader is elected any more. The shard then stops, and says nothing
that is not so.

## What it takes for granted

- **Replicas do not lie.** That is what `cft` means. [`Dag`](../README.md) is about liars.
- **A disk that lost something shows it.** The code writes a checksum with each record, and a mark
  that tells an empty disk from a new one.
- **What a replica answers is on its disk**: the durabilities `sync` and `fast`. Under `interval` and
  `leader` a write is answered sooner, and a crash of several machines may lose the last ones.
- **Nobody tells the shard to forget.** `oleaph cluster forfeit` starts a shard again from what is
  left after a majority of its disks was lost, and may lose writes. It asks first.
- **The rules here are the rules of the code.** Nothing proves this. Two replays test it: the rules
  here follow recorded runs of the Quint model ([`RaftReplay.lean`](../RaftReplay.lean)), and so
  does the Rust code ([`trace.rs`](../../crates/replication/cft/src/core/trace.rs)). The fast path has
  no such replay; tests of the code run it at random with replicas that crash.

It says nothing about how soon a write is answered.

## What the proof showed

- **Time is not needed for safety.** Leases, timeouts and pre-votes only keep the shard going. The
  one clock is the *incarnation*, a number that a replica raises whenever it lost something.
- **What a replica said before its disk failed must not count after.** This was wrong in several
  places: old votes, old requests for votes, and old answers to a writer on the fast path. Each could
  lose a write that was answered. All of them now carry the incarnation. No random run found
  the worst of these, which needs five replicas.
- **A replica that wins an election is not whole for that.** It may still lack what it lost, and must
  not stand in for one that has it.
- **With an even number of replicas, the fast path needs one more.** The published rule is for odd
  numbers. By the same count, three of four replicas had to note a write, and it could be lost with
  the disks of two of them. Now all four must, and five of six.
- **A leader may send its log in pieces, by three rules.** A replica does not let a piece cut its log
  unless the piece has an entry of the leader's own term: its log would end in an earlier term than
  before, and it would vote for a log that lacks what it held. No piece and no snapshot ends among
  the writes that a new leader took back, before its blank entry. And an answer to a piece does not
  show that a replica which lost its disk is whole again: only the end of the leader's log does.
- **A state may reach the disk before its log.** A replica that comes back with more in its state than
  in its log goes on after the state. It must keep in mind where that log ended, as when it takes a
  leader's snapshot, for it may have acknowledged it.
- **Some rules are for speed or comfort alone.** Whatever the proofs do not need is left out of the
  rules here, so that a reader sees what safety rests on.

## How it goes

| File | What is in it |
| --- | --- |
| [`Protocol.lean`](Protocol.lean) | the rules: what a replica, its disk and the network may do |
| [`Fast.lean`](Fast.lean) | the rules of the fast path, on top of those |
| [`Theorems.lean`](Theorems.lean) | the theorems |
| `Invariant.lean` | what holds in every state |
| `Core.lean` | why a later leader holds what an earlier one answered |
| `Kept.lean` | that every step keeps the invariant, and what follows |
| `Lasts.lean` | the same for the fast path |
| `Examples.lean` | a run in which a write is answered, a disk is lost, and the write survives |

To trust the result, read the first three. Lean checks the others.

The heart of it is in `Core.lean`. A leader answers once a quorum has the write on disk, and a later
leader needs the votes of a quorum. The two share a replica. If that one lost nothing in between, it
votes only for a log that has the write. If it lost something, its incarnation is higher, and then
either its answer came after that, or its vote does not count until it has the write again.
