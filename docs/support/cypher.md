# What works in Cypher

A query that begins with the word `CYPHER` is read as Cypher, and every other as [GQL](gql.md).
It may come in by [any way that takes GQL](../queries.md#where-to-ask-from), and both ask the same
graph. The word may be followed by a version, as in `CYPHER 25 MATCH …`; Oleaph reads one
language whichever it says.

Of the 3,897 scenarios of the
[openCypher Technology Compatibility Kit](https://github.com/opencypher/opencypher/tree/main/tck),
3,560 answer as it says. What the others need is under [what differs](#what-differs).

A test runs every example of this page on its own, after these statements and with `$age` at 30, on
a simulated cluster of three nodes. So the page stays true: what it says works must not fail, and
what it says does not must be refused.

```cypher
CYPHER CREATE (a:Person {name: 'Ada', age: 36})-[:KNOWS {weight: 2}]->(b:Person {name: 'Bo', age: 28})-[:KNOWS {weight: 3}]->(:Person {name: 'Cy'});
CYPHER CREATE (:Team {name: 'Math'});
CYPHER MATCH (p:Person), (t:Team) WHERE p.age > 30 CREATE (p)-[:IN]->(t);
```

## Patterns

| Feature | Works | Example |
| --- | --- | --- |
| Nodes and edges, in either direction | yes | `CYPHER MATCH (a:Person)-[:KNOWS]->(b) RETURN b.name` `CYPHER MATCH (a)<-[k:KNOWS {weight: 2}]-(b) RETURN b.name` |
| Edges without brackets | yes | `CYPHER MATCH (a)-->(b) RETURN b.name` `CYPHER MATCH (a)--(b) RETURN b.name` |
| One of several labels or types | yes | `CYPHER MATCH (n:Person\|Team) RETURN n.name` `CYPHER MATCH (a)-[:KNOWS\|IN]->(b) RETURN b.name` |
| Repeated edges | yes | `CYPHER MATCH (a {name: 'Ada'})-[:KNOWS*]->(b) RETURN b.name` `CYPHER MATCH (a)-[k:KNOWS*1..2]->(b) RETURN size(k)` `CYPHER MATCH (a)-[:KNOWS*0..]->(b) RETURN b.name` |
| `shortestPath` and `allShortestPaths` | yes | `CYPHER MATCH p = shortestPath((a {name: 'Ada'})-[:KNOWS*]->(b {name: 'Cy'})) RETURN length(p)` `CYPHER MATCH p = allShortestPaths((a {name: 'Ada'})-[:KNOWS*]->(b {name: 'Cy'})) RETURN p` |
| Paths with a name | yes | `CYPHER MATCH p = (a)-[:KNOWS]->(b) RETURN length(p), nodes(p), relationships(p)` |
| Patterns as conditions | yes | `CYPHER MATCH (n:Person) WHERE (n)-[:IN]->(:Team) RETURN n.name` `CYPHER MATCH (n:Person) WHERE NOT (n)-[:KNOWS]->() RETURN n.name` |
| Patterns as lists | yes | `CYPHER MATCH (n:Person) RETURN [(n)-[:KNOWS]->(m) \| m.name]` |

## Clauses

| Feature | Works | Example |
| --- | --- | --- |
| `MATCH`, `OPTIONAL MATCH` and `WHERE` | yes | `CYPHER MATCH (n:Person) WHERE n.age > $age OPTIONAL MATCH (n)-[:IN]->(t) RETURN n.name, t.name` |
| `WITH`, and a `WHERE` after it | yes | `CYPHER MATCH (n)-[:KNOWS]->(m) WITH n, count(m) AS c WHERE c > 0 RETURN n.name, c` `CYPHER MATCH (n:Person) WITH *, n.age + 1 AS next RETURN n.name, next` |
| `RETURN`, with `DISTINCT` or `*` | yes | `CYPHER MATCH (n:Person) RETURN DISTINCT n.age` `CYPHER MATCH (n:Person) RETURN *` |
| `ORDER BY`, `SKIP` and `LIMIT` | yes | `CYPHER MATCH (n:Person) RETURN n.name ORDER BY n.age DESC SKIP 1 LIMIT 1` |
| `SKIP` and `LIMIT` by a computed number | no | `CYPHER MATCH (n:Person) RETURN n.name LIMIT toInteger(ceil(1.7))` |
| `UNWIND` | yes | `CYPHER UNWIND [1, 2] AS x RETURN x` |
| `UNION` and `UNION ALL` | yes | `CYPHER MATCH (n:Person) RETURN n.name AS x UNION MATCH (t:Team) RETURN t.name AS x` `CYPHER RETURN 1 AS x UNION ALL RETURN 1 AS x` |
| `EXISTS { … }` | yes | `CYPHER MATCH (n:Person) WHERE EXISTS { MATCH (n)-[:IN]->(t) WHERE t.name = 'Math' } RETURN n.name` |
| `WITH` inside `EXISTS { … }` | no | `CYPHER MATCH (n) WHERE EXISTS { MATCH (n)-->(m) WITH n, count(*) AS c WHERE c = 1 RETURN true } RETURN n.name` |
| `CALL` of a procedure | no | `CYPHER CALL db.labels() YIELD label RETURN label` |

## Changes

| Feature | Works | Example |
| --- | --- | --- |
| `CREATE` | yes | `CYPHER CREATE (n:Person {name: 'Di'}) RETURN n.name` `CYPHER MATCH (a {name: 'Ada'}), (b {name: 'Cy'}) CREATE p = (a)-[:KNOWS]->(b) RETURN length(p)` |
| `MERGE`, with `ON CREATE` and `ON MATCH` | yes | `CYPHER MERGE (n:Person {name: 'Ada'}) ON CREATE SET n.age = 0 ON MATCH SET n.age = n.age + 1 RETURN n.age` `CYPHER MATCH (a {name: 'Cy'}) MERGE (a)-[:IN]->(t:Team {name: 'Art'})` |
| `MERGE` of an edge without a direction | no | `CYPHER MATCH (a {name: 'Ada'}), (b {name: 'Cy'}) MERGE (a)-[:KNOWS]-(b)` |
| `SET` and `REMOVE` | yes | `CYPHER MATCH (n:Person) SET n.age = 1, n:Admin` `CYPHER MATCH (n:Person) REMOVE n.age` |
| `SET` from a map | yes | `CYPHER MATCH (n {name: 'Cy'}) SET n += {age: 5}` `CYPHER UNWIND [{name: 'Di', age: 1}, {name: 'Ed'}] AS row CREATE (n:Person) SET n = row` `CYPHER MATCH (a {name: 'Ada'}), (c {name: 'Cy'}) SET c = properties(a)` |
| `DELETE` and `DETACH DELETE` | yes | `CYPHER MATCH ()-[k:KNOWS]->() DELETE k` `CYPHER MATCH (n {name: 'Cy'}) DETACH DELETE n` |
| `DELETE` of a path | no | `CYPHER MATCH p = (:Person)-[:IN]->() DETACH DELETE p` |

## Expressions

| Feature | Works | Example |
| --- | --- | --- |
| Arithmetic | yes | `CYPHER RETURN 7 / 2, 7 % 4, 2 ^ 3, 'a' + 1, [1] + 2` |
| Comparison, also chained | yes | `CYPHER RETURN 1 < 2 <= 3, 1 = 1.0, 1 <> 2` |
| `AND`, `OR`, `XOR`, `NOT`, `IN` and `IS NULL` | yes | `CYPHER RETURN true XOR false, NOT 1 IN [1, 2], null IS NULL` |
| `STARTS WITH`, `ENDS WITH`, `CONTAINS` and `=~` | yes | `CYPHER MATCH (n:Person) WHERE n.name STARTS WITH 'A' AND n.name ENDS WITH 'a' AND n.name CONTAINS 'd' RETURN n.name` `CYPHER RETURN 'Ada' =~ 'A.*'` |
| Lists and maps | yes | `CYPHER RETURN [1, 2, 3][-1], [1, 2, 3][0..2], {a: 1}.a, {a: 1}['a']` |
| List comprehensions, `reduce`, `all`, `any`, `none` and `single` | yes | `CYPHER RETURN [x IN range(1, 4) WHERE x % 2 = 0 \| x * x]` `CYPHER RETURN reduce(s = 0, x IN [1, 2] \| s + x), all(x IN [1] WHERE x > 0), any(x IN [1] WHERE x > 0), none(x IN [1] WHERE x > 0), single(x IN [1] WHERE x > 0)` |
| `CASE` | yes | `CYPHER RETURN CASE 2 WHEN 1 THEN 'a' ELSE 'b' END, CASE WHEN true THEN 1 END` |
| Aggregates | yes | `CYPHER MATCH (n:Person) RETURN count(*), count(DISTINCT n.age), sum(n.age), avg(n.age), min(n.age), max(n.age), collect(n.name), stDev(n.age), percentileCont(n.age, 0.5)` |
| Nodes and edges: `labels`, `type`, `keys`, `properties`, `startNode`, `endNode` and `id` | yes | `CYPHER MATCH (a)-[k:KNOWS]->(b) RETURN labels(a), type(k), keys(a), properties(k), startNode(k).name, endNode(k).name` |
| Texts: `toUpper`, `toLower`, `trim`, `split`, `substring`, `replace`, `reverse`, `left` and `right` | yes | `CYPHER RETURN toUpper('a'), toLower('A'), trim(' a '), split('a,b', ','), substring('abc', 1, 1), replace('ab', 'b', 'c'), reverse('ab'), left('ab', 1), right('ab', 1)` |
| Lists: `size`, `head`, `last`, `tail`, `range` and `reverse` | yes | `CYPHER RETURN size([1, 2]), head([1, 2]), last([1, 2]), tail([1, 2]), range(1, 3), reverse([1, 2])` |
| `toInteger`, `toFloat`, `toBoolean`, `toString` and `coalesce` | yes | `CYPHER RETURN toInteger('12'), toFloat('1.5'), toBoolean('true'), toString(3), coalesce(null, 1)` |
| `rand` | no | `CYPHER RETURN rand()` |

## Dates and times

| Feature | Works | Example |
| --- | --- | --- |
| From a text, from a map and now | yes | `CYPHER RETURN date('2026-12-28'), localdatetime({year: 2026, month: 12, day: 28, hour: 9}), datetime('2026-12-28T09:00+09:00'), duration('P1DT2H')` `CYPHER RETURN date(), datetime(), localtime(), time(), localdatetime()` |
| Their parts | yes | `CYPHER RETURN date('2026-12-28').year, date('2026-12-28').week, duration('P1DT2H').days` |
| Cut off: `truncate` | yes | `CYPHER RETURN date.truncate('month', date('2026-12-28'))` |
| Between two of them | yes | `CYPHER RETURN duration.between(date('2026-12-01'), date('2026-12-28')), duration.inDays(date('2026-12-01'), date('2026-12-28'))` |
| Arithmetic | yes | `CYPHER RETURN date('2026-12-28') + duration({months: 1}), duration('P2D') * 2` |
| The clock itself: `realtime` | no | `CYPHER RETURN datetime.realtime()` |

## What differs

- There are no procedures to `CALL`, and no `rand()`.
- A zone is kept as its offset from UTC, without the name: `datetime` in
  `Europe/Oslo` tells `+01:00`.
- Where a duration is divided or compared, a day has 24 hours and a month 30 days.
- Values of kinds that have no order between them, such as a number and a text, cannot be sorted
  together, nor be given to `min` and `max` together.
- Dividing by zero is an error, also for floating-point numbers. So is what would give `NaN`.
- A change that sets one property of a node to two values is an error, where Neo4j keeps the last.
- `MERGE` looks for properties that are written out, as in `{name: row.name}`, and not for a map.
- A map whose names are computed can be written to a node only if the query or its parameters have
  these names somewhere.
- Some mistakes that Cypher refuses before it runs a query are found only when a row comes to them,
  or not at all where none does.
