# `payments`: the keys held while an app awaits a payment

When an app sends a request that cannot be taken back, such as a payment, and awaits the answer, does
what it read stay as it was until it is done?

A call stops at the request and has written nothing. Once the answer came it runs again from its
start. If the keys changed meanwhile, it may come to something else, and the payment was for nothing.
So the leader of the shard holds the keys that the call touched, in its memory, until the call ends.

The data is right in any case, as the last run reads what the keys hold then. What is checked here is
how often a payment is for nothing.

The code is `crates/shard/watches/src/holds.rs` and `called` in
`crates/access/client/src/remote/answering.rs`. The model is [`payments.qnt`](payments.qnt).

The keys of a call may lie on several shards, whose leaders know nothing of each other's holds. Then
the node that the call came to asks each leader to hold its share, and tells them when to let go.
That is [`spread.qnt`](spread.qnt), and `crates/access/client/src/across/paying.rs`.

No member of a Byzantine fault tolerant shard may be trusted to lead, so there the ledger keeps the
call and its keys, and every member comes to the same. That is [`ledger.qnt`](ledger.qnt).

When the keys lie on several such shards, each prepares its part of the call, as of one that is to
commit, and holds it until the answer came. The shard of the call's first key has the payment sent
once it is shown that all did. That is [`apart.qnt`](apart.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `noneForNothing` | a payment is for nothing only when a hold was lost, a call went on for one that waits, or the app read a key before it paid and wrote it only after |
| `noneStuck` | no calls wait for each other in a ring |
| `waitsWithNothing` | one that paid nothing holds nothing while it waits, on any shard |
| `waitsUnprepared` | no shard keeps a part prepared of a call that waits |

`waitsWithNothing` and `waitsUnprepared` are of `spread.qnt` alone. In `ledger.qnt` no hold is ever
lost, and it checks besides that no call is handed what only faulty members say was answered.

In `apart.qnt` whoever makes the call may tell each shard anything about the others. It checks:

| Invariant | Meaning |
| --- | --- |
| `genuine` | no payment is sent, and no call commits, for what the shards did not hold |
| `once` | a call commits once at most |
| `held` | what a call read before it paid stays so until the home lets go of it |
| `noneForNothing` | a call pays again only after that |
| `atomic` | no shard drops what the home committed |
| `apart_` | no two calls hold what only one may |

| Instance | Shows |
| --- | --- |
| `claims` | two buy one seat and write it before they pay: one waits for the other |
| `crossed` | two want the same two keys, the other way about: one goes on |
| `troubled` | the leader changes, or a hold runs out |
| `unclaimed` | two write the seat after they paid: one payment is for nothing |
| `trips` | two book a seat and a room, on a shard each: neither keeps half while it waits |
| `turned` | two want two keys on two shards, the other way about: the later yields |
| `shaken` | the leader of a shard changes as two book |
| `kept` | as `claims`, on a ledger of four members, one of whom may lie |
| `opposed` | as `crossed`, on a ledger |
| `heedless` | as `unclaimed`, on a ledger |
| `booked` | two book a seat and a room, on a Byzantine fault tolerant shard each |
| `entwined` | two paid, and each wants what the other holds: one lets go, and keeps its answer |

## What it leaves out

- What a call touches does not depend on what it reads here. In the code, a call that was tried can
  touch other keys once it applies, if a key it read changed in between.
- Writes that are no app's do not wait: those of clients, queries and timers.
