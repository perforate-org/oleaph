# oleaph

Oleaph DB's client for Python. It talks to the nodes themselves, over the same
Rust client the `oleaph` commands use, so a read takes one round trip to the
leader that holds the key, and what a Byzantine fault tolerant shard answers
is checked against its committee before it is handed over.

**Warning:** this is an alpha of a database in early development. The API changes
between versions, the database's file formats change without a migration, and
nobody outside the project has audited it. Do not keep data in it that you cannot
lose.

## Start

You need Python 3.12 or later, and a node of Oleaph DB of the same version as
this package: [Getting a node](https://github.com/perforate-org/oleaph/blob/main/docs/install.md)
says where from. With `oleaph` on your `PATH`, make your program a key, and
start a node that lets it in:

```sh
pip install oleaph
CLIENT=$(oleaph key data/client)
oleaph run --id 1 --dir data/node --listen 127.0.0.1:7001 --client "$CLIENT" --found
```

Once it says `ready at oleaph://…`, open another terminal in the same directory. That URL is what a
program connects to, and `--secret` prints the key it goes by:

```sh
export OLEAPH_URL=$(oleaph key data/node --url 127.0.0.1:7001)  # the same URL
export OLEAPH_KEY=$(oleaph key data/client --secret)
```

Then run this:

```python
import asyncio

import oleaph
from oleaph import Map, t

greetings = Map("greetings", t.text, t.text)


async def main() -> None:
    async with oleaph.connect() as cluster:
        db = await cluster.space()
        await db.put(greetings, "en", "Hello")
        print(await db.get(greetings, "en"))  # Hello


asyncio.run(main())
```

Larger programs are in [`examples`](https://github.com/perforate-org/oleaph/tree/main/examples).

## Keys and values

```python
import asyncio
from datetime import timedelta

import oleaph
from oleaph import Batch, Map, Transaction, t

users = Map("users", t.text, t.json)
scores = Map("scores", t.tuple(t.text, t.u32), t.i64)
sessions = Map("sessions", t.text, t.text)
orders = Map("orders", t.node_id, t.text)


async def main() -> None:
    async with oleaph.connect("oleaph://<id>@db.example:7000", key=key) as cluster:
        db = await cluster.space()

        await db.put(users, "alice", {"name": "Alice", "visits": 0})
        await db.get(users, "alice")  # {"name": "Alice", "visits": 0}, or None
        await db.insert(users, "alice", {})  # raises AlreadyExistsError
        await db.delete(users, "bob")

        # Entries in key order.
        await db.range(scores, prefix=("alice",))
        await db.range(scores, ge=("alice", 1), lt=("alice", 10))
        await db.range(scores, prefix=("alice",), reverse=True, limit=1)  # the last

        # The shard adds, and only if what is left is enough.
        await db.add(scores, ("alice", 1), 120)  # 120
        await db.add(scores, ("alice", 1), -20, min=0)  # 100

        # Read, decided here, and written unless another write came between:
        # then again.
        await db.update(scores, ("alice", 1), lambda held: (held or 0) * 2)

        await db.update(scores, ("alice", 1), lambda held: held or oleaph.DELETE)

        # A value that is gone half an hour after it is written.
        await db.put(sessions, id, "alice", expires_in=timedelta(minutes=30))

        # Several writes, all or none.
        batch = Batch().delete(scores, ("alice", 1)).put(scores, ("alice", 2), 100)
        await db.write(batch)

        # Reads and writes of any keys, as one: if another write comes between,
        # it runs again.
        async def pay(tx: Transaction) -> None:
            keys = [("alice", 2), ("bob", 2)]
            alice, bob = await tx.get_many(scores, keys)
            if (alice or 0) < 30:
                raise ValueError("not enough")  # nothing is written
            tx.put(scores, ("alice", 2), (alice or 0) - 30)
            tx.put(scores, ("bob", 2), (bob or 0) + 30)

        await db.transact(pay)

        # So are the graph and queries over it: the node and the key come together.
        async def order(tx: Transaction) -> None:
            id = await tx.graph.add_node(["Order"], {"of": "alice"})
            found = await tx.gql(
                "MATCH (o:Order {of: $of}) RETURN count(*) AS n", of="alice"
            )
            if found.rows == [{"n": 11}]:
                raise ValueError("ten at most")  # nothing is written
            tx.put(orders, id, "alice")

        await db.transact(order)


asyncio.run(main())
```

`expires_in`, a `timedelta`, is an option of every `put` and `insert`, and of
`update`. It counts by the clock of the database from the moment the value is
written, which for a transaction is when it commits. A later `put` without it has
the value last. An `update` without it, and an `add`, leave the value its end.
In a Byzantine fault tolerant space that nobody writes to, it may be read for some
seconds longer.

`get_with_expiry` reads a value with how much longer it is there, in one round trip:

```python
session = await db.get_with_expiry(sessions, id)
if session and session.expires_in:
    print(f"{session.value} is signed in for {session.expires_in} more")
```

`expires_in` is `None` for a value that lasts. In a Byzantine fault tolerant space it
counts by the clock of your machine.

`t.json` gives what `json.loads` does. `t.json(User)` gives a `User`, and checks
that it is one:

```python
from dataclasses import dataclass


@dataclass
class User:
    name: str
    visits: int = 0


users = Map("users", t.text, t.json(User))
```

What is no `User` is not written, and fails as a `DecodeError` when read. `User`
may be a dataclass whose fields are what JSON can say or dataclasses again, or a
model of Pydantic, for dates, limits and the like. Give a field that you add
later a default, for the values from before to read. A field that `User` does not
have goes when an `update` writes the value back.

## Graph

A space has a graph as well: nodes with labels and properties, and edges
between them, each with a label and properties of its own.

```python
from oleaph import Step

graph = db.graph
alice = await graph.add_node(["Person"], {"name": "Alice", "age": 31})
bob = await graph.add_node(["Person"], near=[alice])
await graph.set_properties(bob, {"name": "Bob", "nick": None})  # None takes one away
await graph.add_edge(alice, bob, "FOLLOWS", {"since": 2020})

await graph.get_node(alice)  # Node(id=alice, labels=["Person"], properties={...})
await graph.neighbors(alice, "FOLLOWS")  # [bob]
await graph.edges(bob, direction="in")  # [Edge(label="FOLLOWS", from_=alice, ...)]

# Two hops from Alice.
await graph.traverse([alice], [Step("FOLLOWS"), Step("FOLLOWS")])

# Through whom Alice reaches Bob: a Path of nodes and edges, or None.
await graph.shortest_path(alice, bob, "FOLLOWS")

# One person signed up twice: Alice gets the edges of the other node, which goes.
await graph.merge_nodes(alice, alice_again)

# It fails if Bob, or someone whom Bob mentors, mentors Alice already.
await graph.add_edge(alice, bob, "MENTORS", acyclic=True)

# A part of the graph, with the same methods: those who are public, and whom they follow.
open_part = graph.sub_graph(nodes={"Person": {"public": True}}, edges=["FOLLOWS"])
await open_part.neighbors(alice)

# Reads that agree with each other.
now = graph.snapshot()
await now.get_node(alice), await now.degree(alice)
```

A node's id is a plain integer, and `t.node_id` makes it the key of a `Map`:
what a program keeps about its nodes.

## Queries

Queries in GQL ask the same graph, by the same names:

```python
from dataclasses import dataclass

from oleaph import Node


@dataclass
class Followed:
    b: Node
    n: int


query = (
    "MATCH (a:Person)-[:FOLLOWS]->(b) WHERE element_id(a) = $a RETURN b, count(b) AS n"
)
result = await db.gql(query, a=alice)
result.rows  # [{"b": {"id": bob, ...}, "n": 1}]
result.into(Followed)  # [Followed(b=Node(id=bob, ...), n=1)]
```

`result.rows` holds the values as they came. `result.into` makes each row a
dataclass, and checks every value against the type of its field. Dates and
times come to the nanosecond, as `oleaph.temporal` has them, and `into` gives
`datetime`'s where a field asks for one. A JSON document is what `json.loads`
makes of it, and is given to a query as `Json(value)`.

Queries change the graph too, each making all of its changes or none:

```python
await db.gql("INSERT (:Person {name: $name})", name="Carol")
await db.gql("MATCH (a:Person) WHERE a.name = $name SET a.age = 30", name="Carol")
```

The same graph answers SQL, in which each label is a table. The parameters are
`$1`, `$2` and so on:

```python
await db.sql("INSERT INTO person (name, age) VALUES ($1, $2)", "Dan", 41)
older = await db.sql("SELECT name FROM person WHERE age > $1", 30)
```

### As one of your users

A client owns the space, so its queries see and change everything. What
`for_user` returns sees and changes only what `GRANT` gave one user:

```python
from oleaph import principal_of

# Once: everyone sees the posts that are theirs, and the titles of those.
await db.gql("""
    GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Post
    FOR (p:Post) WHERE p.owner = MSG_CALLER() TO PUBLIC
""")
await db.gql("GRANT READ ON GRAPH CURRENT_GRAPH NODES Post {title} TO PUBLIC")

# For each request:
owner = principal_of(session.user_id)
await db.gql(
    "INSERT (:Post {title: $title, owner: $owner})", title="Hello", owner=owner
)
result = await db.for_user(owner).gql("MATCH (p:Post) RETURN p.title AS title")
```

- `principal_of` makes a principal of your own id of a user, the same one each
  time, and `MSG_CALLER()` is that text. A user who signs requests with
  `@oleaph/signer` has a principal already.
- `for_user(None)` is someone who did not sign in.
- It has `gql`, `sql` and `graph`. Maps know no permissions.
- What a user may not see is not there. A change that was not granted raises an
  `errors.RejectedError`, and so does every change to a Byzantine fault tolerant
  space.
- Until the space grants anything, users see all of the graph and change nothing.

[Permissions](https://github.com/perforate-org/oleaph/blob/main/docs/queries.md#permissions)
says what can be granted.

## Answers of any length

`gql` and `sql` answer with all rows at once, up to about a million of them.
`db.stream` gives them to a loop as they come, however many there are:

```python
async for row in db.stream.gql("MATCH (o:Order) RETURN o.id AS id, o.item AS item"):
    writer.writerow([row["id"], row["item"]])
```

- It has `gql` and `sql`, for queries that change nothing, and
  `db.for_user(...).stream` has them too.
- `.into(Order)` gives them as a dataclass, as it does those of a `QueryResult`.
- All rows are of the moment at which the loop began, whatever others change
  meanwhile.
- `break` ends it, and so does cancelling its task.
- Rows are read ahead, about 16 MiB of them. Shards remember a moment for a while
  only, so a loop that takes much longer than that raises an
  `errors.SnapshotExpiredError` if the space changes a lot. Then write the rows
  down first, and work on them after.
- What a query has to gather before its first row, for `ORDER BY`, `DISTINCT` or
  a sum, still has to fit into the [memory of one query](https://github.com/perforate-org/oleaph/blob/main/docs/protection.md).

## Copies of what is read often

`db.cached` reads maps as `db` does, and keeps a copy of what it read in the
program. The next read of the same key takes microseconds, and asks no node:

```python
settings = await db.cached.get(tenants, tenant_id)
```

- A copy goes as soon as the shard tells that somebody wrote the key, wherever
  they did. Word of that takes about as long as an answer does, so a read in that
  moment may still get the value before. While a shard cannot be reached, its
  copies are good for 20 seconds.
- What your program wrote through the same `cluster`, it reads at once.
- `db.get`, `update` and `transact` never use a copy. Use those where you write by
  what you read.
- The copies of a cluster take up to 16 MiB, or the `cache_bytes` that `connect` is
  given. Past that, those go that are used the least for their size.

It has `get` and `get_many`. Read what changes about as often as it is read with
`db.get`: a copy that is never used only costs.

## Answers that keep up

`db.live` asks the same as the methods of `db`, and gives the answer again
whenever it changes:

```python
query = "MATCH (o:Order {open: true}) RETURN o.item AS item"
async for result in db.live.gql(query):
    show(result.rows)  # first as it is now, then each time it is another
```

- It has `get`, `get_many`, `range`, `gql` and `sql`, and `db.for_user(...).live`
  has the queries.
- No change is missed, wherever it is made: the shards tell of it, and nothing
  is asked again and again. A loop that takes longer than the changes do goes on
  with the newest answer.
- `break` ends it, and so does cancelling its task or `asyncio.timeout`. While no
  node can be reached it waits; a question that has no answer raises.

Ask for the `changes` of a query to hear what became of each row, and not go
through all of them. Name the columns that say which row is which:

```python
from oleaph import Added, Modified, Removed

query = "MATCH (o:Order {open: true}) RETURN o.id AS id, o.item AS item"
async for orders in db.live.gql(query).changes("id"):
    for change in orders.changes:
        match change:
            case Added(row) | Modified(row):
                show(row)  # what a modified one was is change.before
            case Removed(row):
                hide(row["id"])
```

- At first every row is `Added`. A loop that is slow hears what became of the rows
  since its last turn, not each step between.
- `orders.rows` is the whole answer still, in its order. A row that did not change
  is the same object as before. Where rows only changed places, `changes` is empty.
- Without a column, a row with another value is one `Removed` and one `Added`.
- Rows are of a dataclass after `into`, as in
  `db.live.gql(query).into(Order).changes("id")`.
- `db.live.range(map).changes()` tells the same of a map's entries, by their keys:
  each `row` is `(key, value)`.

Only what changed is sent, whether you ask for `changes` or not.

`live.all` follows several questions as one. Their answers are always of the same
moment, so they fit together:

```python
room = db.live.get(rooms, id)
said = db.live.range(messages, prefix=(id,), reverse=True, limit=50)
async for name, last in db.live.all(room, said):
    draw(name, last)
```

For web pages there is
[`@oleaph/live`](https://github.com/perforate-org/oleaph/blob/main/docs/live.md).

## Without asyncio

`oleaph.sync` is the same client for scripts, notebooks, and servers that give
each request a thread, as Flask and Django do. Its calls return their answers:

```python
import oleaph
import oleaph.sync
from oleaph import Map, t

greetings = Map("greetings", t.text, t.text)

with oleaph.sync.connect() as cluster:
    db = cluster.space()
    db.put(greetings, "en", "Hello")
    for greeting in db.live.get(greetings, "en"):
        print(greeting)
```

- Every method is there under the same name: leave out `async` and `await`. Maps,
  types, batches and errors are those of `oleaph`.
- Join once and share `cluster` and `db` among the threads. Other threads run
  while a call waits.
- `with oleaph.sync.timeout(0.5):` limits the calls of its thread that are within,
  together, as `asyncio.timeout` does, and they raise a `TimeoutError`. Ctrl-C ends
  a wait too.
- Each read in `transact` is a round trip: `get_many` takes one for many keys.
- Where there is an event loop, as in FastAPI, use `oleaph.connect`. These calls
  would hold it up.

## What it tells OpenTelemetry

With `pip install 'oleaph[opentelemetry]'`, or `opentelemetry-api` 1.30 or later
installed otherwise, each call is a span, such as `get users`, and its duration
goes to the metric `db.client.operation.duration`. Both are named as the
[conventions for database clients][semconv] ask, and go where your program sends
its own; until it sets an SDK up, nothing is recorded.

A call that is tried again is one span. So is each run of the function that
`transact` or `update` takes, with what it reads and its commit inside. A query's
text has a `?` for each value that is written in it, and neither keys, values,
parameters nor the messages of errors are told. What `live` follows is no call,
and has no span.

[semconv]: https://opentelemetry.io/docs/specs/semconv/db/database-spans/

## Good to know

- `t` holds the types of keys and values: `text`, `bytes`, `bool`, the integers
  `u8` to `u128` and `i8` to `i128`, `json` for values, and `tuple`, `node_id`
  and `raw` for keys.
- Without a URL, `connect` takes the one in the environment variable
  `OLEAPH_URL`, and without a key the one in `OLEAPH_KEY`. The URL holds nothing
  secret; the key is one.
- The URL is `oleaph://<id>@<host>:<port>`, where `<id>` is of the node's own
  key, so that no other machine can answer in its place. More nodes may follow,
  each after a comma, and are asked too: any one that is up is enough. A space
  may end it, as in `…:7000/games`, which `cluster.space()` is then.
- `oleaph.generate_key()` makes a client's `key`, and the `public_key` that a node
  lets it in by (`oleaph run --client <key>`). With `key_dir` in place of `key`,
  the client keeps its key in that directory, made when there is none;
  `oleaph.public_key(key_dir=...)` is its public half.
  A node that was not given it turns the client away, which raises an
  `errors.UnauthenticatedError`.
- A client talks to nodes of other releases too, as long as they know the
  version of what it says. One of a trial version such as `0.1.0-alpha.1`
  talks only to nodes of the very same. Others raise an `errors.IncompatibleReleaseError`.
- `charters` names the charter files of Byzantine fault tolerant spaces. The
  client follows their committees as they change. Only one with a `key_dir`
  remembers that between runs; others start from the charter each time.
- A call that fails raises an `OleaphError`, of the class in `oleaph.errors`
  that says what kind of failure it was: `except
  errors.AlreadyExistsError`.
- Time limits are asyncio's own, on every call: `async with asyncio.timeout(0.5):`.
  A long read is stopped. A write given up may still apply, as one that fails
  with an `errors.UnknownResultError`, so give up a write only if you can look
  what became of it.
- `range` reads a whole range at once; `scan` reads it a page at a time.
- A batch with an `insert` or an `add` must keep to one shard. Keys of a map
  `in_plot` always share one.
- It runs on Linux, macOS and Windows.
- A cluster is used on the event loop it was joined on: asyncio's own or
  uvloop. A process that forks joins after it did.

`oleaph-data` lays keys and values out alike in every language: Rust,
TypeScript and Python programs read each other's.

## Working on it

`oleaph/sync` is made of the modules beside it: change those, then run
`uv run python scripts/sync.py`. Only what the two do each in its own way is
written twice, `_await.py` and `_connect.py`.

Keys and values become bytes in Python, and a call hands the native half one
`bytes` and awaits one. `oleaph/_frame.py` and `driver/src/frame.rs`, in the
crate every language's client shares, are the two sides of those bytes.

```sh
cargo build -p oleaph-node
uv sync
uv run maturin develop   # or with `--release`, for speed
uv run python scripts/sync.py --check
uv run ruff format --check && uv run ruff check && uv run pyright
uv run pytest
```

The tests start a node of their own from `target/debug/oleaph`, or from
`OLEAPH_BIN`.
