# GQL and SQL

A space holds one graph of nodes and edges, with labels and properties. GQL and SQL ask the same
graph: what one writes, the other reads. In SQL each label is a table. What of each language works
is listed for [GQL](support/gql.md) and for [SQL](support/sql.md).

## Where to ask from

| From | Reads | Changes |
| --- | --- | --- |
| The [TypeScript](../crates/access/napi/README.md) and [Python](../crates/access/python/README.md) clients | yes | yes |
| [PostgreSQL clients](postgresql.md) (SQL) | yes | yes, for `--postgres-writer` |
| An [app](apps.md) | yes | yes, if it is granted `write-graph` |
| The console's `gql <space> <statement>` | yes | yes |
| HTTP | yes | no |

Every query answers as of one moment, whichever shards hold what it reads. A change commits on all
of its shards or on none.

## Over HTTP

A node answers queries for the spaces that `--http-gql` names, once for each. Anyone may ask,
and sees the whole graph until someone runs a [`GRANT`](#permissions), so a node answers `403` for
the other spaces.

```sh
curl -X POST 'http://127.0.0.1:8080/default/_gql' \
  --data '{"query": "MATCH (a:Person)-[:KNOWS]->(b) WHERE a.age > $age RETURN b.name", "parameters": {"age": 30}}'
# {"columns":["b.name"],"rows":[["Ada"]]}

curl -X POST 'http://127.0.0.1:8080/default/_sql' \
  --data '{"query": "SELECT name FROM person WHERE age > $1 ORDER BY name", "parameters": [30]}'
```

Pass values as parameters, never inside the text of the query. A query that is wrong, not supported
or that would change something answers `400`. One that cannot compute with the values it found
answers `422`.

## Tables and labels

In SQL the columns of a node label are its properties. An edge label also has `id`, `src` and
`dst`. Table names ignore case. [Tables](tables.md) tells how to declare what a label must hold.

## Indexes

Clients that may write, and the console, create and drop indexes:

```text
CREATE INDEX ages FOR (n:Person) ON (n.age)
CREATE INDEX since FOR ()-[e:KNOWS]->() ON (e.since)
CREATE INDEX latest FOR (n)-[e:WROTE]->() ON (n, e.at)
CREATE CONSTRAINT names FOR (n:Person) REQUIRE n.name IS UNIQUE
DROP INDEX ages
DROP CONSTRAINT names
```

- The statement returns once the index is complete. Others read and write the graph meanwhile. If it
  is cut short, run it again and it continues from there.
- Queries use an index for conditions such as `n.age = 30` or `n.age >= $low AND n.age < $high`.
- An index on edges finds the edges and both of their ends, whichever way the arrow points.
- An index `ON (n, e.at)` keeps the edges of each node in order, on the node's shard. It serves
  `ORDER BY e.at DESC LIMIT 10` from one node, and reads only as many edges as the answer needs.
  For the edges that come in, write `(n)<-[e:WROTE]-()`.
- With a uniqueness constraint, a statement that makes a second node with the same value fails. If
  two have the same value already, the constraint is not created.
- A value without an order, such as NaN, cannot be written to an indexed property.
- Labels that a program numbered itself through the typed graph API cannot be indexed.

Create the indexes for an app's queries when you install the app.

## Permissions

`GRANT` decides what each person sees. What someone may not see is answered as if it did not exist:
it is in no count and no path, and there is no error about permissions.

```text
GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Person TO PUBLIC
GRANT READ ON GRAPH CURRENT_GRAPH NODES Person {name} TO PUBLIC
GRANT TRAVERSE ON GRAPH CURRENT_GRAPH EDGES * TO PRINCIPAL '<principal>'

GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Purchase FOR (o:Purchase)
  WHERE o.buyer = MSG_CALLER() TO PUBLIC
GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Doc FOR (d:Doc)
  WHERE EXISTS { (d)-[:SHARED]->(t:Team)<-[:IN]-(p:Person) WHERE p.principal = MSG_CALLER() } TO PUBLIC
GRANT TRAVERSE ON GRAPH CURRENT_GRAPH EDGES KNOWS FOR ()-[k:KNOWS]->()
  WHERE k.open = true TO PUBLIC

REVOKE READ ON GRAPH CURRENT_GRAPH NODES Person {name} FROM PUBLIC
```

- `MATCH`, or `TRAVERSE` for edges, shows that a node or an edge exists. `READ` shows properties,
  and has no effect without `MATCH`.
- A node is seen by anyone who may see one of its labels, and shows only those labels. An edge is
  seen when its label and both of its ends are.
- `FOR … WHERE` limits a permission to what meets a condition. `MSG_CALLER()` is the principal of
  whoever asks, and `=` compares it with text or bytes. It equals nothing for someone who did not
  sign. `AND` joins conditions, and a node may have one `EXISTS` that follows one or two edges.
  Something is seen if any one permission shows it.
- A condition looks at the whole graph, whether or not the person may see it. A missing value, or
  one that cannot be compared, does not meet it. A condition with `=` is faster with an index on
  that property.
- Permissions go to `PUBLIC` or to a principal: whoever signed the HTTP request, or the pass of a
  PostgreSQL connection. They add up. `REVOKE` takes back exactly what was granted, and fails if
  there is no such grant.
- **From the first `GRANT` on, a space shows only what is granted.** Revoking everything does
  not open it again: then nobody sees anything.
- A query that starts after a `REVOKE` returned answers under the new permissions
  ([`specs/grants`](../specs/grants/README.md)).
- An app chooses whose permissions a query has. `query.for_caller().gql(…)` in Rust and
  `db.forCaller.gql(…)` in JavaScript read what the caller may see. Plain `gql` reads all that the
  space granted the app.

Permissions do not limit those who may write: the TypeScript and Python clients, and
`--postgres-writer`. How long an answer takes may also hint that something is hidden.
