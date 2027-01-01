# What works in GQL

What of GQL (ISO/IEC 39075) works, whichever way a query [comes in](../queries.md#where-to-ask-from).
[GQL and SQL](../queries.md) tells how to use it. Graph patterns inside SQL are the same, in
[`GRAPH_TABLE`](sql.md#graph).

A test runs every example of this page on its own, after these statements and with `$age` at 30, on
a simulated cluster of three nodes. So the page stays true: what it says works must not fail, and
what it says does not must be refused. That cluster has no vector indexes, so for `SEARCH` the test
only sees that one is asked; another runs it on a node.

```gql
INSERT (a:Person {name: 'Ada', age: 36})-[:KNOWS {since: CAST('2020-01-01' AS DATE), weight: 2}]->(b:Person {name: 'Bo', age: 28})-[:KNOWS {weight: 3}]->(:Person {name: 'Cy'});
INSERT (:Team {name: 'Math'});
MATCH (p:Person), (t:Team) WHERE p.age > 30 INSERT (p)-[:IN]->(t);
CREATE VECTOR INDEX likes FOR (p:Person) ON (p.likes) OPTIONS {dimensions: 2};
CREATE TEXT INDEX bio FOR (p:Person) ON (p.bio);
CREATE VECTOR INDEX bios FOR (p:Person) ON (p.bio);
```

## Patterns

| Feature | Works | Example |
| --- | --- | --- |
| Nodes by label and by property | yes | `MATCH (p:Person {name: 'Ada'}) RETURN p.age` |
| Label expressions | yes | `MATCH (n:Person\|Team) RETURN n.name` `MATCH (n:Person&!Admin) RETURN n.name` `MATCH (n:%) RETURN n.name` |
| Edges in either direction | yes | `MATCH (a:Person)-[k:KNOWS]->(b) RETURN b.name` `MATCH (a:Person)<-[k:KNOWS]-(b) RETURN b.name` `MATCH (a:Person)-[k:KNOWS]-(b) RETURN b.name` |
| Edges without brackets | yes | `MATCH (a)->(b) RETURN b.name` `MATCH (a)-(b) RETURN b.name` |
| Undirected edges (`~`) | yes | `MATCH (a)~[k:KNOWS]~(b) RETURN b.name` |
| Several patterns, and the same name twice | yes | `MATCH (a:Person)-[:KNOWS]->(b), (b)-[:KNOWS]->(c) RETURN c.name` |
| Cycles | yes | `MATCH (a)-[:KNOWS]->(b)-[:KNOWS]->(a) RETURN a.name` |
| Conditions inside a pattern | yes | `MATCH (a:Person WHERE a.age > 30)-[k:KNOWS WHERE k.since IS NOT NULL]->(b) RETURN b.name` |
| Repeated edges | yes | `MATCH (a:Person)-[:KNOWS]->{1,3}(b) RETURN b.name` `MATCH (a:Person)-[:KNOWS]->{2}(b) RETURN b.name` |
| Repeated edges without an upper bound, in a `TRAIL` | yes | `MATCH TRAIL (a:Person)-[:KNOWS]->*(b) RETURN b.name` `MATCH TRAIL (a:Person)-[:KNOWS]->+(b) RETURN b.name` `MATCH TRAIL (a:Person)-[:KNOWS]->{1,}(b) RETURN b.name` |
| Repeated edges without an upper bound, otherwise | no | `MATCH (a:Person)-[:KNOWS]->*(b) RETURN b.name` |
| An edge that may be missing (`?`) | yes | `MATCH (a:Person)-[:KNOWS]->?(b) RETURN b.name` |
| Repeated parts of a path | yes | `MATCH (a)((u)-[e:KNOWS]->(v)){1,2}(c) RETURN c.name` |
| The edges of a repetition as a list | yes | `MATCH (a:Person)-[k:KNOWS]->{1,3}(b) RETURN SIZE(k)` |
| Alternatives | yes | `MATCH (a)-[:KNOWS]->(b) \| (a)-[:IN]->(b) RETURN b.name` `MATCH (a)-[:KNOWS]->(b) \|+\| (a)-[:IN]->(b) RETURN b.name` |
| Path variables, of patterns that repeat an edge | yes | `MATCH p = (a:Person)-[:KNOWS]->{1,3}(b) RETURN PATH_LENGTH(p)` |
| Path variables, of other patterns | yes | `MATCH p = (a:Person)-[:KNOWS]->(b) RETURN p` |
| `WALK` and `TRAIL` | yes | `MATCH WALK (a)-[:KNOWS]->{1,3}(b) RETURN b.name` `MATCH TRAIL (a)-[:KNOWS]->{1,3}(b) RETURN b.name` |
| `SIMPLE` and `ACYCLIC` | yes | `MATCH SIMPLE (a)-[:KNOWS]->{1,3}(b) RETURN b.name` `MATCH ACYCLIC (a)-[:KNOWS]->{1,3}(b) RETURN b.name` |
| [Shortest paths](../queries.md#shortest-paths) | yes | `MATCH ANY SHORTEST (a)-[:KNOWS]->*(b) RETURN b.name` `MATCH ALL SHORTEST (a)-[:KNOWS]->{1,3}(b) RETURN b.name` `MATCH SHORTEST 2 (a)-[:KNOWS]->*(b) RETURN b.name` `MATCH SHORTEST 2 GROUP (a)-[:KNOWS]->{1,3}(b) RETURN b.name` |
| [Cheapest paths](../queries.md#cheapest-paths), by what each edge costs | yes | `MATCH ANY CHEAPEST (a)-[k:KNOWS COST k.weight]->+(b) RETURN b.name, SUM(k.weight)` `MATCH ALL CHEAPEST (a)-[k:KNOWS WHERE k.weight > 2 COST k.weight]-{1,3}(b) RETURN b.name` `MATCH ANY CHEAPEST TRAIL (a)-[k:KNOWS COST k.weight]-+(a) RETURN a.name` `MATCH CHEAPEST 2 ACYCLIC (a)-[k:KNOWS COST k.weight]-+(b) RETURN b.name` `MATCH CHEAPEST 2 GROUPS (a)-[k:KNOWS COST k.weight]->+(b) RETURN b.name` |
| Cheapest paths of several parts | no | `MATCH ANY CHEAPEST (a:Person)-[k:KNOWS COST k.weight]->+(b)-[i:IN COST 1]->(t) RETURN t.name` |
| `ANY` and `ALL` paths | yes | `MATCH ANY (a)-[:KNOWS]->(b) RETURN b.name` `MATCH ALL PATHS (a)-[:KNOWS]->(b) RETURN b.name` |
| Conditions of each edge of a repetition | yes | `MATCH (a:Person)-[k:KNOWS WHERE k.weight > 0]->{1,3}(b) RETURN b.name` `MATCH (a:Person)((u)-[:KNOWS]->(v) WHERE u.age < v.age){1,3}(b) RETURN b.name` `MATCH ANY SHORTEST (a:Person)((u)-[:KNOWS]->(v) WHERE u.age < v.age)+(b) RETURN b.name` |
| Repetitions of several edges | no | `MATCH (a:Person)(()-[:KNOWS]->()-[:KNOWS]->()){1,2}(b) RETURN b.name` |
| Shortest paths of several edges | yes | `MATCH ANY SHORTEST (a:Person)-[:KNOWS]->(b)-[:IN]->(t) RETURN t.name` `MATCH ALL SHORTEST (a:Person)-[:KNOWS]->*(b)-[:IN]->(t) RETURN b.name, t.name` |
| `DIFFERENT EDGES` and `REPEATABLE ELEMENTS` | yes | `MATCH DIFFERENT EDGES (a)-[:KNOWS]->(b)-[:KNOWS]->(c) RETURN c.name` `MATCH REPEATABLE ELEMENTS (a)-[:KNOWS]->(b)-[:KNOWS]->(c) RETURN c.name` |
| `KEEP` | yes | `MATCH (a)-[:KNOWS]->(b) KEEP WALK RETURN a.name` |
| `YIELD` after a pattern | yes | `MATCH (n:Person) YIELD n RETURN n.name` |

Two dashes begin a comment in GQL, as in SQL. Cypher's `(a)-->(b)` therefore ends the query after
`(a)`: write `(a)->(b)`, or begin the query with the word `CYPHER` to write [Cypher](cypher.md).

## Statements

| Feature | Works | Example |
| --- | --- | --- |
| `WHERE` and `FILTER` | yes | `MATCH (n:Person) WHERE n.age > 30 RETURN n.name` `MATCH (n:Person) FILTER n.age > 30 RETURN n.name` |
| `OPTIONAL MATCH` | yes | `MATCH (n:Person) OPTIONAL MATCH (n)-[:IN]->(t) RETURN n.name, t.name` |
| `OPTIONAL` with a block | yes | `MATCH (n:Person) OPTIONAL { MATCH (n)-[:IN]->(t) } RETURN t.name` |
| `LET` | yes | `MATCH (n:Person) LET next = n.age + 1 RETURN next` |
| `FOR`, with `ORDINALITY` or `OFFSET` | yes | `FOR x IN [1, 2] RETURN x` `FOR x IN ['a', 'b'] WITH ORDINALITY i RETURN x, i` `FOR x IN ['a', 'b'] WITH OFFSET i RETURN x, i` |
| `ORDER BY`, `LIMIT` and `OFFSET` | yes | `MATCH (n:Person) RETURN n.name ORDER BY n.age DESC NULLS LAST OFFSET 1 LIMIT 1` |
| `ORDER BY` and `LIMIT` before `RETURN` | yes | `MATCH (n:Person) ORDER BY n.age LIMIT 1 RETURN n.name` |
| `RETURN DISTINCT` and `RETURN *` | yes | `MATCH (n)-[:IN]->(t) RETURN DISTINCT t.name` `MATCH (n:Person) RETURN *` |
| `FINISH`, which gives no rows | yes | `MATCH (n:Person) SET n.age = 1 FINISH` |
| `GROUP BY` | yes | `MATCH (n)-[:IN]->(t) RETURN t.name, COUNT(*) GROUP BY t.name` |
| `HAVING` | yes | `MATCH (n)-[:IN]->(t) RETURN t.name, COUNT(*) AS c GROUP BY t.name HAVING COUNT(*) > 1` |
| `NEXT` | yes | `MATCH (n:Person) RETURN n.age AS age NEXT RETURN MAX(age) AS oldest` |
| `UNION`, `INTERSECT` and `EXCEPT` | yes | `MATCH (n:Person) RETURN n.name AS x UNION MATCH (t:Team) RETURN t.name AS x` `MATCH (n:Person) RETURN n.name AS x UNION ALL MATCH (t:Team) RETURN t.name AS x` `MATCH (n:Person) RETURN n.name AS x EXCEPT MATCH (t:Team) RETURN t.name AS x` `MATCH (n:Person) RETURN n.name AS x INTERSECT MATCH (t:Team) RETURN t.name AS x` |
| `OTHERWISE` | yes | `MATCH (n:Nobody) RETURN n.name AS x OTHERWISE MATCH (t:Team) RETURN t.name AS x` |
| `CALL` with a query | yes | `MATCH (t:Team) CALL (t) { MATCH (n)-[:IN]->(t) RETURN COUNT(*) AS c } RETURN t.name, c` |
| `OPTIONAL CALL` | yes | `MATCH (t:Team) OPTIONAL CALL (t) { MATCH (n)-[:IN]->(t) RETURN n.name AS who } RETURN t.name, who` |
| `CALL` of a procedure | no | `CALL db.labels() YIELD label RETURN label` |
| `SELECT` after a pattern | yes | `MATCH (n:Person) SELECT n.name` |
| `SELECT … FROM` | yes | `SELECT n.name FROM CURRENT_GRAPH MATCH (n:Person)` |
| `USE` another graph | no | `USE other MATCH (n) RETURN n` |
| `VALUE` before a query | yes | `VALUE x = 1 MATCH (n:Person) RETURN n.age + x` |

## Expressions

| Feature | Works | Example |
| --- | --- | --- |
| Arithmetic, and joining texts | yes | `RETURN 7 / 2, MOD(7, 2), -1 * 2, 'a' \|\| 'b'` |
| `%` | no | `RETURN 7 % 2` |
| Comparison, `AND`, `OR`, `XOR` and `NOT` | yes | `MATCH (n:Person) WHERE NOT n.age = 3 AND (n.age > 1 XOR n.age > 40) RETURN n.name` |
| `IN` a list | yes | `MATCH (n:Person) WHERE n.name IN ['Ada', 'Bo'] RETURN n.name` |
| `IS NULL` and `IS TRUE` | yes | `MATCH (n:Person) WHERE n.age IS NULL RETURN n.name` `MATCH (n:Person) WHERE (n.age > 3) IS NOT TRUE RETURN n.name` |
| `EXISTS` | yes | `MATCH (n:Person) WHERE EXISTS { (n)-[:IN]->(:Team) } RETURN n.name` `MATCH (n:Person) WHERE EXISTS { MATCH (n)-[:IN]->(t) WHERE t.name = 'Math' RETURN t } RETURN n.name` |
| `VALUE { … }` as a value | yes | `MATCH (n:Person) RETURN n.name, VALUE { MATCH (n)-[:KNOWS]->(m) RETURN COUNT(*) } AS c` |
| `CASE`, `COALESCE` and `NULLIF` | yes | `MATCH (n:Person) RETURN CASE WHEN n.age > 30 THEN 'old' ELSE 'young' END` `MATCH (n:Person) RETURN CASE n.age WHEN 36 THEN 'a' ELSE 'b' END` `MATCH (n:Person) RETURN COALESCE(n.age, 0), NULLIF(n.age, 36)` |
| `CAST` | yes | `RETURN CAST('1' AS INT64), CAST(1 AS STRING), CAST('2026-12-28' AS DATE)` |
| `IS TYPED` | no | `MATCH (n:Person) WHERE n.age IS TYPED INT64 RETURN n.name` |
| `IS LABELED` | yes | `MATCH (n) WHERE n IS LABELED Person RETURN n.name` |
| `IS SOURCE OF`, `IS DESTINATION OF` and `IS DIRECTED` | yes | `MATCH (a)-[k:KNOWS]-(b) WHERE a IS SOURCE OF k RETURN a.name` `MATCH (a)-[k:KNOWS]-(b) WHERE a IS DESTINATION OF k RETURN a.name` `MATCH (a)-[k:KNOWS]->(b) WHERE k IS DIRECTED RETURN a.name` |
| `SAME`, `ALL_DIFFERENT` and `PROPERTY_EXISTS` | yes | `MATCH (a:Person), (b:Person) WHERE ALL_DIFFERENT(a, b) RETURN a.name` `MATCH (a:Person), (b:Person) WHERE SAME(a, b) RETURN a.name` `MATCH (n:Person) WHERE PROPERTY_EXISTS(n, age) RETURN n.name` |
| Lists | yes | `RETURN [1, 2, 3]` |
| Indexing and slicing a list | yes | `RETURN [1, 2, 3][0]` `RETURN [1, 2, 3][0..2]` |
| Records | yes | `RETURN {a: 1, b: 'x'}` `LET r = {a: 1} RETURN r.a` |
| Parameters | yes | `MATCH (n:Person) WHERE n.age > $age RETURN n.name` |
| Nodes and edges as values | yes | `MATCH (n:Person)-[k:KNOWS]->(m) RETURN n, k, m` |
| `ELEMENT_ID` | yes | `MATCH (n:Person) RETURN ELEMENT_ID(n)` |
| `PATH [ … ]` | yes | `MATCH (a)-[e:KNOWS]->(b) RETURN PATH [a, e, b]` |

## Aggregates

| Feature | Works | Example |
| --- | --- | --- |
| `COUNT`, `SUM`, `AVG`, `MIN` and `MAX`, with `DISTINCT` | yes | `MATCH (n:Person) RETURN COUNT(*), COUNT(DISTINCT n.age), SUM(n.age), AVG(n.age), MIN(n.age), MAX(n.age)` |
| `COLLECT_LIST` | yes | `MATCH (n:Person) RETURN COLLECT_LIST(n.name)` |
| `STDDEV_POP` and `STDDEV_SAMP` | yes | `MATCH (n:Person) RETURN STDDEV_POP(n.age), STDDEV_SAMP(n.age)` |
| `PERCENTILE_CONT` and `PERCENTILE_DISC` | yes | `MATCH (n:Person) RETURN PERCENTILE_CONT(n.age, 0.5)` `MATCH (n:Person) RETURN PERCENTILE_DISC(n.age, 0.5)` |
| Aggregates over the edges of a repetition | yes | `MATCH (a:Person)-[k:KNOWS]->{1,3}(b) RETURN SUM(k.weight)` |

## Functions

| Feature | Works | Example |
| --- | --- | --- |
| Numbers: `ABS`, `MOD`, `FLOOR`, `CEIL`, `SQRT`, `POWER`, `EXP`, `LN`, `LOG`, `LOG10` | yes | `RETURN ABS(-1), MOD(7, 2), FLOOR(1.5), CEIL(1.5), SQRT(9.0), POWER(2, 3), EXP(1.0), LN(2.0), LOG(2.0, 8.0), LOG10(100.0)` |
| Numbers: `SIN`, `COS`, `TAN`, `ASIN`, `ACOS`, `ATAN`, `DEGREES`, `RADIANS` | yes | `RETURN SIN(1.0), COS(1.0), TAN(1.0), ASIN(1.0), ACOS(1.0), ATAN(1.0), DEGREES(1.0), RADIANS(1.0)` |
| Texts: `UPPER`, `LOWER`, `TRIM`, `LEFT`, `RIGHT`, `CHAR_LENGTH`, `BYTE_LENGTH` | yes | `RETURN UPPER('a'), LOWER('A'), TRIM(' a '), LEFT('abc', 2), RIGHT('abc', 2), CHAR_LENGTH('abc'), BYTE_LENGTH(X'00')` |
| Texts: `BTRIM`, `LTRIM`, `RTRIM` | yes | `RETURN BTRIM('xax', 'x'), LTRIM('xa', 'x'), RTRIM('ax', 'x')` |
| `NORMALIZE` | yes | `RETURN NORMALIZE('a')` |
| Texts: `STARTS WITH`, `ENDS WITH`, `CONTAINS` | yes | `MATCH (n:Person) WHERE n.name STARTS WITH 'A' RETURN n.name` `MATCH (n:Person) WHERE n.name ENDS WITH 'a' RETURN n.name` `MATCH (n:Person) WHERE n.name CONTAINS 'd' RETURN n.name` |
| Lists: `SIZE`, `CARDINALITY` | yes | `RETURN SIZE([1, 2]), CARDINALITY([1, 2])` |
| Lists: `TRIM` | yes | `RETURN TRIM([1, 2, 3], 1)` |
| Paths: `PATH_LENGTH` and `ELEMENTS` | yes | `MATCH p = (a:Person)-[:KNOWS]->{1,3}(b) RETURN PATH_LENGTH(p), ELEMENTS(p)` |
| Dates and times: the current ones, and from a text | yes | `RETURN CURRENT_DATE, CURRENT_TIMESTAMP, LOCAL_TIMESTAMP` `RETURN CAST('2026-12-28' AS DATE), CAST('2026-12-28T01:02:03' AS TIMESTAMP), CAST('P1D' AS DURATION)` |
| Dates and times: literals and constructors | yes | `RETURN DATE '2026-12-28'` `RETURN DURATION 'P1D'` `RETURN DATE('2026-12-28')` `RETURN ZONED_DATETIME({year: 2026, month: 12, hour: 9})` `RETURN DATE()` |
| `DURATION_BETWEEN`, from the first to the second | yes | `RETURN DURATION_BETWEEN(DATE '2026-12-01', DATE '2026-12-28')` `RETURN DURATION_BETWEEN(DATE '2025-12-01', DATE '2026-12-28') YEAR TO MONTH` |
| Adding a duration | yes | `RETURN CAST('2026-12-28' AS DATE) + CAST('P1D' AS DURATION)` |
| Reading inside a `JSON` value | yes | `LET doc = CAST('{"title": "x"}' AS JSON) RETURN doc.title` |
| `UUID` | yes | `RETURN CAST('00000000-0000-0000-0000-000000000001' AS UUID)` |
| `INET` and `CIDR`, addresses of the Internet and their networks | yes | `RETURN CAST('10.1.2.3/8' AS INET), CAST('10.0.0.0/8' AS CIDR)` |

## Changes

| Feature | Works | Example |
| --- | --- | --- |
| `INSERT` of nodes and edges | yes | `INSERT (:Person {name: 'Di'})` `INSERT (:Person {name: 'Ed'})-[:IN]->(:Team {name: 'Art'})` `MATCH (a:Person {name: 'Ada'}), (b:Person {name: 'Cy'}) INSERT (a)-[:KNOWS {weight: 1}]->(b)` |
| Reading what was inserted | yes | `INSERT (n:Person {name: 'Di'}) RETURN n.name` |
| `SET` and `REMOVE` of properties and labels | yes | `MATCH (n:Person) SET n.age = 1` `MATCH (n:Person) SET n:Admin` `MATCH (n:Person) REMOVE n.age` `MATCH (n:Admin) REMOVE n:Admin` |
| `SET` of all properties | yes | `MATCH (n:Person {name: 'Cy'}) SET n = {name: 'Cy', age: 5}` |
| `DELETE` of edges, and of nodes with `DETACH` | yes | `MATCH (a)-[k:KNOWS]->(b) DELETE k` `MATCH (n:Person {name: 'Cy'}) DETACH DELETE n` |
| `ON CONFLICT` | yes | `INSERT (n:Person {name: 'Ada'}) ON CONFLICT DO NOTHING` |
| `MERGE` | yes | `MERGE (n:Person {name: 'Ada'}) RETURN n.name` |
| [Making two nodes one](../queries.md#making-two-nodes-one) with `merge_nodes` | yes | `MATCH (a {name: 'Ada'}), (b {name: 'Bo'}) CALL merge_nodes(a, b)` |
| [Edges that close no cycle](../queries.md#edges-that-close-no-cycle) | yes | `MATCH (a {name: 'Cy'}), (b {name: 'Di'}) OPTIONAL MATCH back = ANY SHORTEST (b)-[:KNOWS]->*(a) CALL refuse_cycle(back) INSERT (a)-[:KNOWS]->(b)` |
| `CREATE`, without the word [`CYPHER`](cypher.md) | no | `CREATE (n:Person {name: 'Di'})` |

## Definitions and sessions

| Feature | Works | Example |
| --- | --- | --- |
| `CREATE INDEX` and `DROP INDEX` | yes | `CREATE INDEX ages FOR (n:Person) ON (n.age)` `CREATE INDEX since FOR ()-[k:KNOWS]->() ON (k.since)` |
| `CREATE CONSTRAINT … IS UNIQUE` | yes | `CREATE CONSTRAINT names FOR (n:Person) REQUIRE n.name IS UNIQUE` |
| `GRANT` and `REVOKE` to read | yes | `GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Person TO PUBLIC` |
| `GRANT` and `REVOKE` to write | yes | `GRANT CREATE ON GRAPH CURRENT_GRAPH NODES Person {name} TO PUBLIC` `GRANT UPDATE ON GRAPH CURRENT_GRAPH NODES Person {age} TO PUBLIC` `GRANT DELETE ON GRAPH CURRENT_GRAPH EDGES KNOWS TO PUBLIC` |
| `GRANT` with a condition | yes | `GRANT MATCH ON GRAPH CURRENT_GRAPH NODES Person FOR (p:Person) WHERE p.name = MSG_CALLER() TO PUBLIC` |
| `EXPLAIN ACCESS`, which tells what someone sees and why (not in the standard) | yes | `EXPLAIN ACCESS FOR PUBLIC MATCH (n:Person) RETURN n` `EXPLAIN ACCESS FOR PUBLIC` |
| `CREATE GRAPH` and `CREATE GRAPH TYPE` | no | `CREATE GRAPH g ANY` `CREATE GRAPH TYPE t { NODE Person }` |
| `CREATE SCHEMA` | no | `CREATE SCHEMA /a` |
| `SESSION SET` | no | `SESSION SET TIME ZONE 'UTC'` |
| `START TRANSACTION` and `COMMIT` around one text | yes | `START TRANSACTION READ ONLY MATCH (n) RETURN n COMMIT` |
| `CREATE VECTOR INDEX` and `DROP VECTOR INDEX` (not in the standard) | yes | `CREATE VECTOR INDEX said FOR (p:Person) ON (p.says) WITH [p.age]` `DROP VECTOR INDEX likes` |
| `text_snippet` and `text_highlights`, which show where a text has some words (not in the standard) | yes | `MATCH (p:Person) RETURN text_snippet(p.says, '"red boat" sale', 80), text_highlights(p.says, 'boat')` |
| `SEARCH` by a vector index (not in the standard) | yes | `MATCH (p:Person) SEARCH p IN (VECTOR INDEX likes FOR [1, 0.5] WHERE p.age < $age LIMIT 10) SCORE AS s RETURN p, s` |
| `SEARCH` with `TEXT INDEX` or `RERANK` | yes | `MATCH (p:Person) SEARCH p IN (VECTOR INDEX likes FOR [1, 0.5], TEXT INDEX bio FOR 'chess' WEIGHT 0.3 FUSE BY RANK LIMIT 10) SCORE AS s RETURN p, s` `MATCH (p:Person) SEARCH p IN (VECTOR INDEX likes FOR [1, 0.5] LIMIT 10) RERANK FOR 'chess' ON p.bio SCORE AS s RETURN p, s` |
| `SEARCH` with `EXPAND TO` | yes | `MATCH (p:Person) SEARCH p IN (VECTOR INDEX likes FOR [1, 0.5] LIMIT 10) EXPAND TO (q:Person) LIMIT 5 SCORE AS s RETURN q, s` |
