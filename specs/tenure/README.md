# `tenure`: the life of a committee's keys

Can keys stolen from an old `bft` committee be used to rewrite history?

The members of a `bft` shard change over time. A client that comes back after a year knows only a
committee of the past. If somebody has since collected that committee's old keys, they could sign a
false history and lead the client to a committee of their own.

Oleaph prevents this with five rules. The model is [`tenure.qnt`](tenure.qnt).

- **A key is for one epoch.** Members publish a new key for the next one.
- **A committee signs its own end.** After the change of committee, each member signs one last
  statement, "this epoch ended with this change", and nothing more in that epoch.
- **A quorum of those statements opens the next epoch.** In the same write to disk that enters it, a
  member erases its old key.
- **A client asks a quorum again from time to time.** Between two checks, `f + 1` members are
  enough. What it learned a long time ago does not count.

- **A member asks a quorum too.** The same keys could forge blocks for a member that was cut off
  while the others moved on. It takes in blocks only while a quorum of its committee said lately
  that it is still there.

The code is `Keyring`, `Closing`, `Succession` and `Stay` in `crates/replication/bft`, and
`client/anchor.rs` in `crates/access/client`.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `oneLine` | nobody can show that an epoch ended with a change its committee did not make |
| `quiet` | once a member entered the next epoch, the old one can decide and sign nothing more |
| `provable` | the way to any epoch a member is in can be shown to everybody else |
| `closes` | once every honest member moved on, `f + 1` old keys are gone |
| `vouched` | the `f + 1` members a client believes include an honest one |
| `guarded` | while a member takes in blocks, a thief holds at most `f` keys of its epoch |
| `lasting` | a thief never holds a quorum of any epoch's keys, however old |

`lasting` is why another shard's ledger, which has no clock to ask again by, accepts only a quorum's
word (`Weight::Quorum`).

## What it assumes

The thief has the keys of all lying members and can read other nodes' disks at any time. It holds at
most `f` keys of a committee until `f + 1` honest members have erased theirs and a further `Window`
has passed. After that it may hold any key that is still on a disk.

## How the code differs

- At most `f` members in all may keep an old key or come back under a key published in the registry
  because they lost theirs.
- A committee hands over to itself from time to time, every seven days by default, even if its
  members stay the same. This limits how long a thief has to collect more than `f` keys. Time alone
  never erases a key.

## What it leaves out

- A disk that is rolled back to an old copy, and keys left in memory or in backups.

Four seats and a fifth node. In `n4c1` one member lies from the start. In `n4c0` the thief chooses
whom to steal from. Runs are not replayed against the code.
