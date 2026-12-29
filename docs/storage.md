# Oleaph Storage

Oleaph Storage keeps files in buckets and speaks the S3 protocol. The list of objects is kept in a
space, so it is as fault tolerant as the space is, and an app can change it in the same
transaction as the rest of its data.

```sh
echo 'my-id default a-secret-of-16-bytes-or-more' > s3.keys
oleaph run … --s3 127.0.0.1:9000 --s3-keys s3.keys
```

Each line of the file is an access key: its id, the space whose buckets it reaches, and the
secret. The node reads the file when it starts. [What works in the S3 protocol](support/s3.md) lists
the requests that it answers.

Objects of up to 16 KiB are kept in the space itself. The bodies of larger ones are cut into
chunks of 1 MiB, which are stored separately, as described below. To copy buckets elsewhere, see
[Copies outside the cluster](copies.md).

## Where chunks are stored in a `cft` space

Offer disk space with `--room <GiB>`, and say where the node stands with
`--place <region>/<data center>`. The leader picks a code by the number of such nodes, and seats
the pieces of a chunk so that no more of them share a region or a data center than may be lost.

| Nodes with room | How a chunk is kept | Disk used | Nodes that may be lost |
| --- | --- | --- | --- |
| up to 2 | whole, on each replica of the shard | once for each replica | a minority of the replicas |
| 3 to 5 | whole, three times | 3 times | 2 |
| 6 to 8 | 4 pieces and 2 spare | 1.5 times | 2 |
| 9 to 13 | 6 pieces and 3 spare | 1.5 times | 3 |
| 14 or more | 10 pieces and 4 spare | 1.4 times | 4 |

- A write returns once enough pieces are on disk to make the chunk again after a minority of the
  shard's replicas is lost. The rest arrive afterwards. If that takes more than half a second, the
  replicas keep the chunk whole and the pieces are made later.
- A read makes the chunk from the pieces of any nodes that answer. If too few do, it asks them all
  again for about nine seconds before it fails, as a node may be out of reach for a moment only.
- When nodes come or go, pieces move to their new places first, and the old ones are deleted once
  everyone holds theirs.
- The console's `rooms` lists who keeps what, and `dismiss <id>` gives up a node that is gone for
  good.
- If you use [`--archive`](backup.md), pass it to every node with `--room`.

## Where chunks are stored in a `bft` space

The committee of the shard keeps the pieces, with nothing to configure. A write returns once a
quorum received the whole chunk and checked its hash. Each member then cuts its own piece, and
deletes the whole chunk once all members have theirs. The chunk can still be read when as many
members as the committee tolerates are dishonest and one more loses its disk. A member trusts only
pieces that it cut itself. While a member is down, the whole chunks stay.

| Committee | How a chunk is kept | Disk used |
| --- | --- | --- |
| up to 3 | whole, on each member | once for each member |
| 4 | 2 pieces and 2 spare | 2 times |
| 7 | 4 pieces and 3 spare | 1.75 times |
| 10 | 6 pieces and 4 spare | 1.67 times |
| 13 | 8 pieces and 5 spare | 1.63 times |

## Audits

Nodes check that the others still have their pieces. Once an hour each node picks 16 chunks at
random of which it holds a piece, and asks every other holder to show 1 KiB of theirs, with a proof
that leads to the hash of the piece. A piece that could not be shown twice, a day or more apart,
counts as failing.

- `oleaph_audits_failing{node="<id>"}` on the `--metrics` page is the number of failing pieces. If
  it stays above zero, check the node's disk, or take the node out with `dismiss` or by changing
  the committee. Nothing is taken out automatically.
- `oleaph_audits_total` counts the questions and how they were answered.
- With six nodes, each is asked for about 1,900 places a day. A node that lost 1% of its pieces is
  almost certainly found, and one that lost 0.1% is suspected within a day with a probability of
  about 85%.
- An audit does not catch a member of a `bft` committee that threw its pieces away and fetches them
  from the others whenever it is asked.
