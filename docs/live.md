# Live answers

A page or a program can follow an answer: it asks once, and is sent the answer again whenever the
data behind it changes. For pages, it works for the pages and JSON of [Oleaph Apps](apps.md), and
for queries in [GQL and SQL](queries.md), on `cft` and `bft` spaces. The app needs no code for it,
and says nowhere what changed.

## In a web page

[`@oleaph/live`](../crates/access/client/live/js/README.md) follows answers over one WebSocket:

```ts
import { gql, live } from "@oleaph/live";

const stop = live("/default/chat/rooms/7").subscribe((messages) => draw(messages));

gql("default", "MATCH (n:Note) RETURN count(*) AS notes").subscribe(({ rows }) => count(rows));
```

A page that also changes the graph, or asks for typed nodes, follows queries with the
[client](queries.md#in-a-web-page) instead, by the `db.live` of the next section.

It connects again when the connection breaks, and says while it cannot tell whether what the page
shows still stands.

## In a program

The [TypeScript](../crates/access/napi/README.md#answers-that-keep-up) and
[Python](../crates/access/python/README.md#answers-that-keep-up) clients follow what their other
methods read, a map's entries included, with nothing between them and the shards:

```ts
for await (const { rows } of db.live.gql("MATCH (n:Note) RETURN count(*) AS notes")) {
  count(rows);
}
```

```python
async for result in db.live.gql("MATCH (n:Note) RETURN count(*) AS notes"):
    count(result.rows)
```

Each turn has the whole answer, of which only the rows that changed are sent. A loop that wants to
know which ones those are asks for the `changes` too, by the columns that tell one row from
another:

```ts
for await (const { changes } of db.live.gql("MATCH (n:Note) RETURN n.id AS id, n.text AS text").changes("id")) {
  changes.forEach(apply); // { type: "added" | "modified" | "removed", row }
}
```

```python
async for notes in db.live.gql("MATCH (n:Note) RETURN n.id AS id, n.text AS text").changes("id"):
    for change in notes.changes:
        apply(change)  # Added(row), Modified(row, before) or Removed(row)
```

A loop goes on until the program leaves it. What the rest of this page says of connections, limits
and who asks is of pages. A program's answers fit together where it follows them as one, with
`db.live.all`.

## What it promises

- **No change is missed.** A node keeps what an answer was made from: the keys it read, the ranges
  it looked through, and the nodes and edges it came by. The leaders of the shards that hold them
  tell the node of the first change to any of it, and the node makes the answer anew.
- **Answers fit together.** All answers of a connection are of the same moment, as if they had been
  read at once. One that would be the same as before is not sent.
- **It is asked as the same caller each time.** What a person may see is looked up again whenever
  the answer is made, so a `REVOKE` takes effect on answers that are followed too.
- A client is told every few seconds that its answers still stand. When a node cannot tell, as while
  a shard has no leader, it says so, and sends what changed once it can.

An answer that takes in more than the data, such as the time or a call to another service, is made
anew only when the data changes, and once a minute for an app's.

## What can be followed

- `GET` and `QUERY` of an app: its handler, or a procedure that only reads.
- `POST` to `/<space>/_gql` and `/<space>/_sql`, on spaces that `--http-gql` names. A statement that
  writes is refused.

Searches and files of [Oleaph Storage](storage.md) cannot be followed yet.

## On `bft` spaces

No leader is believed there, as any member of a shard may lie. A node reads from as many members as
one honest one takes, `f + 1`, and each of them tells it of changes. When one of them says that
something changed, the node makes the answer anew, from what `f + 1` members say alike. So **a member
that lies cannot keep a change from you**, nor show you a value that nobody wrote. It can have a node
read more often than it needs to, but is asked last once it was alone with that three times in a
minute.

For an app whose [reads one node answers](apps.md#let-one-node-answer-reads), the node that you are
connected to tells of the changes alone.

A signed request goes to the members with its signature, so they do not take a node's word for who
asks. Other than that you trust the node that you are connected to, as with any request over HTTP.

## Who asks

A followed request carries what the browser sent when it connected, such as cookies. A page of
another origin may connect, but its cookies count for nothing, so another site cannot read what a
person sees.

A [signed](apps.md#who-calls) request is followed for as long as its signature lasts, five minutes
at most, or until the passkey's session ends if that is sooner. `@oleaph/live` signs again in time.

## Answers for everyone

When an app answers with `cache-control: public`, one answer serves everyone who follows the same
path on a node, so a thousand people who watch a score cost one call when it changes. The app must
then not look at who asks. Without the header each person's answer is made on its own.

## Limits

| | At most | Past it |
| --- | --- | --- |
| answers that one connection follows | 100 | the next is refused |
| the size of an answer | 1 MiB | `413` |
| what a node holds of answers and requests | a share of its [memory for requests](protection.md#memory-for-requests) | `503` |

To follow counts as one request for the [limits on requests](apps.md#limit-how-often-each-may-ask).
Making an answer anew burns the [fuel](apps.md#limit-how-much-fuel-each-may-burn) of whoever follows
it. When none is left, the answer waits until there is some.

An answer that is costly to make is made anew less often: after it kept a core busy for 10 ms it rests
for 90, and never for longer than a minute. However many answers a node keeps up to date, making them
anew takes about half of it at most, in the long run. While writes that concern many of them go on,
clients hear less often of them instead.

## Without the package

`/_live` is the server's own path at every origin. Open a WebSocket there and send a JSON object for
each request to follow:

```json
{"follow": "room", "path": "/default/chat/rooms/7"}
{"follow": "notes", "method": "POST", "path": "/default/_gql", "body": "{\"query\": \"…\"}"}
{"leave": "room"}
```

The server sends JSON objects too:

| Message | Means |
| --- | --- |
| `{"name", "status", "headers", "body"}` | an answer. Bytes that are no text are in `base64` instead of `body` |
| `{"moment"}` | all answers sent so far, new and old, are of this moment, in milliseconds since 1970. Show new ones now |
| `{"ended", "status", "why"}` | the request is not followed, or no longer |
| `{}` | the server is there, but cannot tell whether the answers still stand |

Where a WebSocket is too much, the same comes as server-sent events:

```sh
curl -N 'http://127.0.0.1:8080/_live?path=/default/chat/rooms/7'
# data: {"name":"/default/chat/rooms/7","status":200,"headers":{…},"body":"…"}
#
# data: {"moment":1798761600000}
```

Repeat `path` to follow more, or `POST` one message to follow a line.
