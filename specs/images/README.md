# `images`: a leader's state, taken in pieces

Does a replica that takes its leader's state in pieces, over an older one, end up with just that?

A `cft` leader forgets the start of its log. A replica that was away for longer than that gets the
leader's _image_: the state of the shard at some moment. An image can be large, so it comes in
_chunks_. The leader parts it into _spans_ of about the same size, and the replica fetches the spans
side by side, each from its first chunk to its last.

The replica may have some of it. The leader may take a newer image before the older one is in, and
most chunks of the two are the same. The replica may also have been away for a short time, and then
its own state has most of them. So as it asks, it names what it has by hashes, and the leader sends
only the hash of a chunk that is among them.

The chunks go into a _stage_, beside the state of the replica. Once every span is done, the stage
takes the place of the state. A key left over from an older image, or one that was lost between two
chunks, would then be there for good.

The code is `crates/replication/cft/src/image.rs` and the files in `image/`, and the stage of a
shard is `ShardStage` in `crates/replication/raft`. The model is [`images.qnt`](images.qnt).

## What it checks

| Invariant | Meaning |
| --- | --- |
| `whole` | a state that the replica took is the leader's image, key by key |
| `settled` | what the replica counts as done is in the stage as in the image, before it is whole too |
| `noted` | the chunks that the replica says are in the stage are there, or what is left of those that the image cut into |

## What it leaves out

- Whether an image gets whole in the end. Messages may be lost here, and nobody asks again after a
  while. The test `an_image_that_is_whole_is_the_leaders` in `image/tests.rs` checks that, on the
  code itself.
- The first chunk, which holds what is not a key, and comes before all others.
- Two chunks with the same hash and different content.
- The log after the image, which [`raft`](../raft/README.md) covers.

`k5` has five keys, for the scenarios, and `k4` has four, for the random runs. Both have three
images. Runs are not replayed against the code.
