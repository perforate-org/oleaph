# `messages`: messages between apps

Is a message between apps handled at most once?

An app's message is stored on its shard together with the rest of the call. The shard's leader sends
it to the other shard again and again until a reply comes back. The other shard remembers each
message it handled until an hour after the message expires. If the message comes again, it returns
the first reply and runs nothing.

The code is `outcall/message.rs` and `Received` in `crates/storage`, and the outcall chore in
`crates/node`. The model is [`messages.qnt`](messages.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `atMostOnce` | no message runs twice |
| `toldTruly` | a reply means that the message ran; "expired" means that it did not, and never will |
| `oneMoment` | at any one moment the two shards fit together: nothing ran that was not sent yet, and nothing was answered that did not run yet |

A message that arrives after the other shard has forgotten it gets the answer "unknown". That
promises nothing.

The clocks of the two shards may differ by any amount. `oneMoment` matters for restoring a cluster
to a past moment. It is true because a shard that hears from another moves its own clock forward to
that time if it was behind.

Instance `m2` has two messages. Messages between `bft` shards are in
[`letters`](../letters/README.md).
