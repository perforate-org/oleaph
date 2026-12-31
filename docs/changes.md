# Follow what a space changes

`oleaph changes` prints what a space holds, and then every change to it, as lines of JSON. With them
you can keep a copy elsewhere: in a data warehouse, a search engine or a cache.

```sh
# In the console: the space keeps what it changes from now on.
> changes shop kept

# Everything it holds, then each change as it happens.
oleaph changes --dir me --charter cluster.charter --space shop
# Each change from now on.
oleaph changes … --from now
# Each change since the last line that you read.
oleaph changes … --from 2026-12-31T00:00:00.000000000Z
```

In a `bft` space a controller says `kept`, from another machine:
`oleaph apps --dir me --charter cluster.charter --space ledger changes kept`.

It takes some seconds until every shard keeps its changes, and `oleaph changes` waits for that. Then
it goes on until you stop it. Any client that the cluster lets join may follow a space, as it may
read all of it too.

## What a line says

A line tells of one moment, and of all that a transaction changed then:

```json
{"at": "2026-12-31T00:00:00.000000000Z", "changes": [
  {"op": "put", "node": {"id": 1, "labels": ["Person"], "properties": {"name": "Ann"}}},
  {"op": "put", "edge": {"id": "1-7", "from": 1, "to": 2, "label": "KNOWS", "properties": {"since": 2020}}},
  {"op": "delete", "node": {"id": 3}}
]}
```

| Change | What it means |
| --- | --- |
| `put` a `node` | it has these labels and properties from then on, and no others |
| `put` an `edge` | it is there with these properties. One without `from` and `to` was there before |
| `put` a `key` | it holds `value`, until `expires` if that is there |
| `delete` | it is gone |

- A change says all that a thing holds from then on, never only what is new. To do one twice does no
  harm, with one exception: an edge without an `id` is one of several that are alike.
- What Redis clients write comes as `redis` in place of `key`, with the `type` and the `field`,
  `member` or `place` that changed.
- Rows of [tables](tables.md) are nodes and edges, as in [queries](queries.md).
- Bytes that are no text are `{"base64": "…"}`.
- What an [app keeps](app-data.md) comes as keys that begin with `app/`, as the app wrote them.
- Settings, permissions and the apps themselves are not told.

## What it promises

- **Nothing is missed**, though shards split, move or change their leaders.
- **The lines are in the order of their moments, and a transaction is on one line**, whichever
  shards it wrote to.
- **The first copy fits what follows.** It is read in parts while others go on writing. A line with
  `"copying": true` belongs to it. The first line without it says that you have all that the space
  held at that moment.
- **On a `bft` space, a change is told once more members say the same than may lie.** One that lies
  can neither make a change up nor hide one.

## Go on after a stop

Keep the `at` of the last line that you have dealt with, and start again with `--from` and that
moment. While nothing changes, a line without changes comes every ten seconds, so that there is
always a recent moment to go on from.

A copy that was interrupted before it was whole has to start anew, without `--from`.

Each replica keeps what its shard changed for a day, and for less when that takes more than 1 GiB.
If you were away for longer than that, `oleaph changes` says so and stops. Start with a new copy
then.

## What it costs

Nodes write each change to disk once more. A node of four cores that was as busy as it could be
took a tenth fewer small writes a second for it. A space keeps nothing until you say `changes <name>
kept`, and drops what it kept after `changes <name> none`.
