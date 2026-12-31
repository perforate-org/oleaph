# `mailbox`: what apps ask of a daemon

Is what an app asks of a daemon done once, in order, and never lost?

An app asks by sending a mail. The app's shard stores it together with the rest of the call, and
brings it to the daemon's mailbox. The daemon's program handles one mail at a time. The mailbox then
keeps the result until the app has it.

Either side may repeat any step. The mailbox recognises a mail by its number. Each shard numbers its
mails to a daemon 1, 2, 3 and so on. No clock is involved, so a mail can wait for any length of
time.

A Byzantine fault tolerant shard has no leader that others believe. There the daemon's runner comes
for the mails. A member shows it the front of the shard's outbox with a proof, and the runner brings
all of that to the mailbox in one write. It then sends back what came of each mail. In the code a
runner asks only for the mails behind the last one it brought. The proof covers the whole range from
there, so a member cannot leave one out.

A space that shares its shard numbers its own mails, so that they stay in order when it moves to
another. It keeps each under a key of its own (`Posting` of
[`oleaph-storage`](../../crates/storage/src/command/kept/area/mails.rs)), and a member shows the front
of those keys instead of the outbox.

The model is [`mailbox.qnt`](mailbox.qnt). In the code, `Outbox` of
[`oleaph-storage`](../../crates/storage/src/command/kept/outbox.rs) numbers and keeps the mails, and
[`oleaph-lenticel`](../../crates/access/lenticel/src) has the mailbox (`OleaphMailbox`) and who carries
between the two: `Courier` for a crash fault tolerant shard, and `Fetcher` for a Byzantine fault
tolerant one.

## What it checks

| Invariant | Meaning |
| --- | --- |
| `once` | no mail is done twice, and the app is told once what came of it: a result only after the mail was done |
| `inOrder` | mails sent by calls on the same key arrive in the order they were sent, but for one that its shard gave up |
| `noneLost` | until the app has the result, its shard has the mail; and a mail that the mailbox counts as arrived is waiting or done |

## Rules that are easy to miss

- **The highest number that arrived is not enough.** After a split, two shards share the older
  numbers. If mail 2 comes from one before mail 1 comes from the other, mail 1 would look like an
  old copy and be lost. The mailbox also remembers the numbers beyond the first gap.
- **The new half of a split numbers its mails apart**, in a line of its own. Otherwise both halves
  would give out the same numbers.
- **The mailbox keeps a result until the app's shard says that the mail is gone from its outbox.**
- **A proof of an outbox may be old.** A member may show a moment before a mail was sent or
  answered. So a runner never concludes from it that a mail is gone. It sends the
  result back, and only the shard's answer to that lets the mailbox forget.
- **A shard gives a mail up if no runner comes for it.** The app is then told that nobody knows what
  came of the mail, as a runner may have it.

## What it leaves out

- Whether a mail arrives. The shards repeat each step until it is answered.
- What the result says: a reply, that the daemon gave up, or that the mail's time was over.
- The turn that handles the mail. [`calls`](../calls/README.md) and Lenticel's own specifications
  cover turns.

Instance `b4` has four mails, two keys, one of which moves between two shards, and two splits.
