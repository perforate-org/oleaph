# oleaph

OleaphDB's client for Python. It talks to the nodes themselves, over the same
Rust client the `oleaph` commands use, so a read takes one round trip to the
leader that holds the key, and what a Byzantine fault tolerant shard answers
is checked against its committee before it is handed over.

```python
import asyncio

import oleaph
from oleaph import Batch, Guarded, Map, keys, values

scores = Map.named("scores", keys.tuple(keys.text, keys.u32), values.i64)


async def main() -> None:
    peers = ["1=10.0.0.1:7000,<key>"]
    async with await oleaph.connect("client", peers=peers) as cluster:
        db = await cluster.namespace("default")

        await db.write(Batch().put(scores, ("alice", 1), 120))
        await db.get(scores, ("alice", 1))  # 120
        await db.range(scores, ge=("alice", 0), lt=("bob", 0))  # [(("alice", 1), 120)]

        # Checked by the shard as it writes: taken only while from 0 to 1000 stays.
        await db.run(Guarded().add_within(scores, ("alice", 1), -20, range(1001)))

        # Read, decided here, and written while the value read still stands.
        await db.change(scores, ("alice", 1), lambda held: (held or 0) * 2)


asyncio.run(main())
```

A namespace has a graph as well, of nodes and labeled edges between them:

```python
from oleaph import EdgeLabel, NodeLabel, Property, Step, fixed

PERSON = NodeLabel(0)
FOLLOWS = EdgeLabel(0)
RATED = EdgeLabel(1, fixed.f32)  # edges that carry a float
AGE = Property(0, fixed.u32)

graph = db.graph()
alice = await graph.add_node(labels=[PERSON])
bob = await graph.add_node(labels=[PERSON], near=[alice])
await graph.add_edge(alice, bob, FOLLOWS)
await graph.add_edge_with_value(alice, bob, RATED, 4.5)
await graph.set_property(alice, AGE, 31)
await graph.neighbors(alice, FOLLOWS)  # [bob]

# Reads that agree with each other, and a walk of two hops made of them.
now = graph.snapshot()
await now.follow([alice], [Step(FOLLOWS), Step(FOLLOWS)])
```

A node is a plain integer, and `keys.node` makes it the key of a `Map`: what a
program keeps about its nodes.

Queries in GQL ask the graph by names, so its labels are given some first:

```python
from dataclasses import dataclass

from oleaph import Node


@dataclass
class Followed:
    b: Node
    n: int


await graph.name_label(PERSON, "Person")
await graph.name_label(FOLLOWS, "FOLLOWS")

query = (
    "MATCH (a:Person)-[:FOLLOWS]->(b) WHERE element_id(a) = $a RETURN b, count(b) AS n"
)
answer = await db.gql(query, a=alice)
answer.columns  # ("b", "n")
answer.into(Followed)  # [Followed(b=Node(id=bob, ...), n=1)]
```

`answer.rows` holds the values as they came. `answer.into` makes each row a
dataclass, and checks every value against the type of its field. Dates and
times come to the nanosecond, as `oleaph.chrono` has them, and `into` gives
`datetime`'s where a field asks for one.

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

- `dir`, the first argument of `connect`, keeps the client's secret, made when
  there is none. `oleaph.client_key(dir)` is the public key a node lets it in
  by (`oleaph run --client <key>`).
- `charters` names the charter files of Byzantine fault tolerant namespaces.
- A call that fails raises an `OleaphError`, of the class in `oleaph.errors`
  that says what kind of failure it was: `except errors.Taken`.
- `range` reads a whole range at once; `entries` reads it a page at a time.
- It runs on Linux, macOS and Windows.
- A cluster is used on the event loop it was joined on: asyncio's own or
  uvloop. A process that forks joins after it did.

`oleaph-data` lays keys and values out alike in every language: Rust,
TypeScript and Python programs read each other's.

## Working on it

Keys and values become bytes in Python, and a call hands the native half one
`bytes` and awaits one. `oleaph/_frame.py` and `driver/src/frame.rs`, in the
crate every language's client shares, are the two sides of those bytes.

```sh
cargo build -p oleaph-node
uv sync
uv run maturin develop   # or with `--release`, for speed
uv run ruff format --check && uv run ruff check && uv run pyright
uv run pytest
```

The tests start a node of their own from `target/debug/oleaph`, or from
`OLEAPH_BIN`.
