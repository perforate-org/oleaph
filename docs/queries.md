# GQL and SQL

A space holds one graph of nodes and edges, with labels and properties. GQL and SQL ask the same
graph: what one writes, the other reads. In SQL each label is a table. What of each language works
is listed for [GQL](support/gql.md) and for [SQL](support/sql.md). A query that begins with the word
`CYPHER` is read as [Cypher](support/cypher.md), wherever GQL is taken.

## Where to ask from

| From | Reads | Changes |
| --- | --- | --- |
| The [TypeScript](../crates/access/napi/README.md) and [Python](../crates/access/python/README.md) clients | yes | yes |
| [PostgreSQL clients](postgresql.md) (SQL) | yes | yes, for `--postgres-writer` |
| A [web page](#in-a-web-page), for whoever looks at it | yes, as granted | yes, as granted, in a `cft` space |
| An [app](apps.md) | yes | yes, if it is granted `write-graph` |
| The console's `gql <space> <statement>` | yes | yes |
| [HTTP](#over-http) | yes, as granted | yes, as granted, in a `cft` space, if it is signed |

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

Pass values as parameters, never inside the text of the query. A query that is wrong or not
supported answers `400`. Where the text stops making sense, the message ends with the place, such as
`at line 2, column 1`. A query that cannot compute with the values it found, or that would break a
constraint, answers `422`.

A [signed](apps.md) request may also [change what its signer was granted](#changing-the-graph), in
a `cft` space. Such a request takes effect once, however often it arrives. What nobody granted
answers `403`.

An answer has at most 1,048,576 rows. A program takes a longer one row by row with `db.stream` of
the [TypeScript](../crates/access/napi/README.md#answers-of-any-length) or the
[Python](../crates/access/python/README.md#answers-of-any-length) client.

A page or a program can [follow a query](live.md), and is sent its answer again whenever it changes.

## In a web page

A page can ask the graph for whoever looks at it, with no server of yours between, once
[`GRANT`](#permissions) says who sees and changes what:

```ts
import { view } from "@oleaph/client/http";
import { recall } from "@oleaph/signer";

const db = view("social", { signer: await recall("me") });

await db.gql("MATCH (p:Post {id: $id}) SET p.text = $text", { id, text });
for await (const { rows } of db.live.gql("MATCH (p:Post) RETURN p.text AS text")) {
  show(rows);
}
```

- The signer is that of [`@oleaph/signer`](../crates/access/http/js/README.md), as for apps.
  Without one, the page asks as someone who did not sign in.
- It works at every origin of a node, those of apps included, for the spaces that
  `--http-gql` names. Other pages of the web cannot read the answers.
- In a `bft` space a page reads and follows, and changes the graph [through an app](apps.md). The
  node believes what `f + 1` members say alike. The page believes the node, which it came from too.
- **Grant before you open the space.** Until something is granted, everyone sees the whole graph,
  and changes none of it.
- The page signs once every two minutes, and not each request. What it signs is good for that host
  and for five minutes at most.
- A change whose answer is lost is sent again, and is made once.
- A page has the graph only: queries, `db.graph`, `db.stream` and `db.live`. Maps know no
  permissions.

## Shortest paths

`ANY SHORTEST` finds one shortest path between two nodes, and `ALL SHORTEST` every path of that
length. How are Alice and Bob connected, and through whom?

```text
MATCH p = ANY SHORTEST (a:Person {name: 'Alice'})-[:KNOWS]-*(b:Person {name: 'Bob'})
RETURN p, path_length(p)
```

- `-*` takes any number of edges, `-+` at least one, and `-{1,6}` one to six. With an arrow, as in
  `->*`, a path follows the direction of the edges.
- No path is no row. A node is zero edges away from itself with `*`.
- `SHORTEST 3` finds the three shortest paths to each node, and `SHORTEST 2 GROUP` all paths of
  the two shortest lengths. Neither needs an upper bound.
- A path may take an edge again, as when it leads back to where it began. `ANY SHORTEST TRAIL`
  finds one that takes each edge once.
- Edges count alike, unless you [say what each costs](#cheapest-paths). A condition on the edges,
  as `[e:KNOWS WHERE e.since > 2020]`, holds for every edge of the path.
- Name both ends where you can. Oleaph then searches from both, and reads far fewer nodes.

Several edges after the prefix are one path, and it is the whole of it that counts. In which
cities does someone live whom Alice knows, and who is the nearest of them to her?

```text
MATCH ANY SHORTEST (a:Person {name: 'Alice'})-[:KNOWS]->+(b:Person)-[:LIVES]->(c:City)
RETURN c.name, b.name
```

- Each city is one row: paths are compared with those between the same two ends, here Alice and
  the city. Of two people in one city, the nearer to Alice is told.
- A condition on what lies between, as `(b:Person WHERE b.age > 30)`, is part of the pattern: the
  shortest path that meets it is found. A `WHERE` after the pattern drops paths once they are
  chosen.

## Cheapest paths

Where edges differ, as roads do, `COST` says what each adds to a path. `ANY CHEAPEST` finds one
path between two nodes that costs the least in all, and `ALL CHEAPEST` every path that costs as
little. Which way from Rome to Oslo is the shortest by road?

```text
MATCH p = ANY CHEAPEST (a:City {name: 'Rome'})-[r:ROAD COST r.km]->+(b:City {name: 'Oslo'})
RETURN p, SUM(r.km) AS km
```

- A cost is a number that comes of the edge alone: `r.km`, `r.km / r.speed`, or
  `CASE WHEN r.toll THEN r.km * 2 ELSE r.km END`. It goes last in the brackets, after a condition:
  `[r:ROAD WHERE r.open COST r.km]`.
- It is more than zero. A query fails if it comes to an edge that costs zero or less.
- No path takes an edge whose cost is `NULL`, as when it has no `km`.
- Costs are added up as decimal numbers, so that `0.1` and `0.2` make `0.3`.
- `CHEAPEST 3` finds the three cheapest paths to each node, and `CHEAPEST 2 GROUPS` all paths of
  the two lowest costs. Write `CHEAPEST 3 ACYCLIC` for paths that come to no node twice, or the
  second cheapest may be the first with a detour back and forth.
- The path is one edge, or edges of one kind repeated. Paths of several parts do not work yet.
- Name both ends where you can, as for a shortest path.

## Making two nodes one

`merge_nodes(keep, other)` makes one node of two. Say Alice signed up twice, and the second time
as Al:

```text
MATCH (a:Person {name: 'Alice'}), (b:Person {name: 'Al'})
CALL merge_nodes(a, b)
```

- Everyone who knew Al knows Alice now. She has the labels of both nodes, and the properties of Al
  that she lacked: where both have one, hers stays. Al is deleted.
- An edge between the two is deleted too, since it would lead from Alice to herself. Two edges to
  the same friend both stay.
- Several rows may name the same node. If Alice has three accounts, match her with each of the other
  two. If those two differ in a property that she lacks, she gets one of the two values: to choose,
  set it in the same statement. A group in which no node, or more than one, is to be kept is an
  error, and nothing changes.
- A [computed column](tables.md#computed-columns) follows the values that Alice has in the end.
- A statement moves up to 16,384 edges. `mergeNodes` of the clients (`merge_nodes` in Python and
  Rust) moves those of a larger node too, some at a time.
- Someone with [permissions](#permissions) moves what they can see. As with `DETACH DELETE`, the
  edges and properties hidden from them are deleted with the other node.

## Edges that close no cycle

A folder lies in no folder of its own, and no task waits for itself. `addEdge` of the clients and
apps can see to that: it fails, and adds nothing, when the edge would close a cycle of edges of its
label.

```js
await graph.addEdge(folder, inner, "CONTAINS", {}, { acyclic: true });
```

- In Python it is `add_edge(folder, inner, "CONTAINS", acyclic=True)`, and in an app in Rust
  `add_edge_acyclic`.
- It holds when two people add edges at once: if both together would close a cycle, one of them
  fails.
- It says something of the edge that you add. Cycles that were there stay, and an edge that you add
  without `acyclic` may close one.
- It searches for a way back, from both ends. A new node has no edges yet, so to add an edge to
  one costs next to nothing.

In GQL you look for the way back yourself, before the change. This adds nothing where there is one:

```text
MATCH (f:Folder {name: 'Photos'}), (g:Folder {name: 'Trips'})
OPTIONAL MATCH back = ANY SHORTEST (g)-[:CONTAINS]->*(f)
FILTER back IS NULL
INSERT (f)-[:CONTAINS]->(g)
```

With `CALL refuse_cycle(back)` in the place of `FILTER`, the query fails instead.

## Part of a graph

A site shows only what is public, and a team works only on its own tasks. `subGraph` gives a part of
the graph, chosen by label and by properties. It has every method that a graph has.

```js
const open = graph.subGraph({
  nodes: { Person: { public: true }, Post: { score: { gte: 10 } } },
  edges: ["FOLLOWS", "WROTE"],
});

await open.neighbors(alice, { label: "FOLLOWS" }); // those who are public
await open.shortestPath(alice, bob); // through those who are public
await open.gql("MATCH (p:Person) RETURN count(*) AS people"); // how many are public
```

- `nodes` and `edges` each name labels, or labels with conditions. All conditions of a label must
  hold: a property equals a value, or compares with one by `eq`, `ne`, `lt`, `lte`, `gt` or `gte`.
  What you leave out is not limited.
- An edge is in the part only if both of its nodes are. Counts, paths and queries see nothing else.
- It copies nothing. A person who becomes public is in it from then on.
- `subGraph` of a part gives what both of them choose.
- In Python it is `graph.sub_graph(nodes=…, edges=…)`, with `le` and `ge` for `lte` and `gte`.
- In an app in Rust it is `graph.sub_graph(SubGraph::default().nodes(PERSON).edges(FOLLOWS))`. A part
  is itself a `Graph`, so a function that takes a graph takes a part too.

You can change it like the whole graph:

- A node outside of the part is not found, as if it did not exist.
- A change fails if it would leave what it writes outside of the part: a new person who is not
  public, or `public` set to false.
- To remove a node, or to make it one with another, also removes or moves the edges it has outside
  of the part.
- `acyclic` looks for cycles within the part only.

A part of a graph is for your own code. It does not stop a client from asking for the whole graph:
use [permissions](#permissions) for that. Someone with permissions finds in a part only what they
may see.

Conditions are checked on each node that a query comes to. Within a part that has conditions on
nodes, a search for one value is fast with a uniqueness constraint, but goes through the whole label
with a plain index.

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
- One look finds what has any of several values: `n.age IN (30, 40)`, `n.age = 30 OR n.age > 60`, and
  `age = ANY ($1)` in SQL.
- An index on edges finds the edges and both of their ends, whichever way the arrow points.
- An index `ON (n, e.at)` keeps the edges of each node in order, on the node's shard. It serves
  `ORDER BY e.at DESC LIMIT 10` from one node, and reads only as many edges as the answer needs.
  For the edges that come in, write `(n)<-[e:WROTE]-()`.
- With a uniqueness constraint, a statement that makes a second node with the same value fails. If
  two have the same value already, the constraint is not created.
- An infinite number, and a value without an order, such as NaN, cannot be written to an indexed
  property. Elsewhere, an infinity compares and sorts as more, or less, than every other number, and
  a query that compares NaN fails.
- Labels that a program numbered itself through the typed graph API cannot be indexed.

Create the indexes for an app's queries when you install the app.

### Words in texts

`text_score(n.says, 'some words')` tells how well a text goes with some words, for which there must
be an index of the words of that property. GQL and SQL each have a statement that makes one:

```text
CREATE TEXT INDEX said FOR (n:note) ON (n.says)
CREATE INDEX said ON note USING bm25 (says)
```

```text
MATCH (n:note) RETURN n.id ORDER BY text_score(n.says, 'red boat') DESC LIMIT 10
MATCH (n:note)-[:BY]->(p) WHERE text_score(n.says, 'red boat') > 0 RETURN n.id, p.name
```

- The score is a number, 0 for a text with none of the words. A text with any of them has more,
  and the more so the rarer they are among all texts. If the node or the words are `NULL`, so is
  the score.
- Ask for `> 0` to keep only the texts with some of the words. Such a query, and one that takes the
  first few in the order of the score, looks at the index and not at all nodes.
- Words in double quotes are a phrase, which a text must have as it is written: its words next to
  one another, in that order, each in the same form. So `text_score(n.says, '"red boat" sale') > 0`
  keeps only the texts with `red boat`, and those that have `sale` too score higher. Capitals,
  accents, and what stands between two words do not matter. `SEARCH` with a `TEXT INDEX` takes
  phrases the same way.
- `text_snippet(n.says, 'red boat')` gives the piece of a text that says the most of the words, and
  `text_highlights(n.says, 'red boat')` where a text has them, as [below](#words-shown-in-a-text).
- A text counts as soon as it is written. To the transaction that writes it, its score is 0.
- A property without an index of its words, or one that is not complete yet, is an error.
- To someone who does not see every text, the score is as if there were none but those they see: it
  tells nothing of the others. Where a [permission](#permissions) has a condition, have the index keep
  the columns of the condition: `CREATE INDEX said ON note USING bm25 (says) INCLUDE (owner)`. It
  then tells by itself which texts someone sees, where the condition compares these columns with
  `=`, or numbers in any way but `<>`. Without that each search first looks up all the nodes they see.
- In a BFT space each member scores the texts itself, and a score holds once `f + 1` of them give
  the same.
- An app has no such index to ask.
- Only nodes have scores, not edges. The score cannot be used inside `SET`.

### Words shown in a text

`text_snippet(text, words)` cuts an excerpt out of a text around some words, and
`text_highlights(text, words)` tells where in the whole text they are:

```text
MATCH (n:note) LET s = text_snippet(n.says, 'red boat')
RETURN n.id, s.text, s.highlights ORDER BY text_score(n.says, 'red boat') DESC LIMIT 10
SELECT id, text_snippet(says, 'red boat', 80) FROM note WHERE text_score(says, 'red boat') > 0
```

- An excerpt is a record of its `text` and its `highlights`; in SQL it is a `jsonb`. It has at most
  160 characters, or as many as a third argument says, up to 1000, and a `…` where the text goes on.
- Each highlight is a list of two numbers: the character where it starts, from 0, and the one after
  its end. A character is a Unicode code point, as in Python, and not a unit of a JavaScript string:
  `[...text].slice(start, end)` is right there.
- The words are read as `text_score` reads them, with phrases in double quotes. So `boats` in a text
  is marked for `boat`.
- No index is needed, and any text will do. So both work in apps and in BFT spaces too.

### What is nearest to something

`SEARCH` finds the nodes whose vectors are nearest to one, such as the faces that look most like
another or the notes that say the most similar things. It needs a vector index, of a property that
holds either a vector of your own or a text:

```text
CREATE VECTOR INDEX face FOR (p:photo) ON (p.face) WITH [p.owner]
  OPTIONS {dimensions: 512, similarity: 'cosine'}
CREATE VECTOR INDEX said FOR (n:note) ON (n.says)
DROP VECTOR INDEX said
```

```text
MATCH (p:photo) SEARCH p IN (VECTOR INDEX face FOR $vector WHERE p.owner = $me LIMIT 10)
  SCORE AS s RETURN p.id, s ORDER BY s DESC

MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR 'how we got to the lake' LIMIT 10)
  SCORE AS s MATCH (n)-[:BY]->(who) RETURN n.says, who.name
```

- A vector is a list of numbers, or the bytes of as many `float32`, the lowest byte first. With
  `dimensions`, from 1 to 16,000, the index has each node whose property is such a vector, and
  leaves out the others. `similarity` is `'cosine'`, which is the default, `'dot'` or
  `'euclidean'`.
- Without `dimensions` the index is of texts. The nodes turn each into a vector by what it means,
  for which each needs the model that [`--embedder`](search.md) names.
- `WHERE`, and what stands before `SEARCH`, say which nodes to look among. The 10 above are the
  nearest 10 of those with that owner.
- Have the index keep the properties that such conditions compare with `=`, or numbers in any way
  but `<>`: `WITH [p.owner]`. It then goes by these itself. Without that each search first looks
  up all nodes that the conditions are true of.
- `SCORE` is the cosine or the dot product, and more is nearer. With `'euclidean'` it is
  1 / (1 + d²), where d is how far the two are apart. `DISTANCE` is 1 less the cosine, or d.
- What is searched for can come from another node: `MATCH (q:photo {id: 7}) MATCH (p:photo) SEARCH p
  IN (VECTOR INDEX face FOR q.face WHERE p.id <> q.id LIMIT 10) SCORE AS s RETURN p.id`. Each
  row before it then has 10 of its own.
- A vector of your own is found as soon as it is written, and a text once the model has read it. A
  transaction does not find what it writes itself.
- Someone finds the nearest of the nodes they see, and as many as if there were no others.
  [Permissions](#permissions) with a condition are fast where the index keeps what that compares.
- `SEARCH` is for nodes alone. SQL has it within a pattern: `SELECT id FROM GRAPH_TABLE (MATCH
  (p:photo) SEARCH p IN (VECTOR INDEX face FOR [0.6, 0.8] LIMIT 10) SCORE AS s COLUMNS (p.id, s))
  AS t`. An app has no such index to ask.
- In a BFT space `SEARCH` finds vectors of your own, but no texts by what they mean: the members may
  have different models. `RERANK` is not there either.

#### By words as well

Words find a name or a number that says little about what a text means, and the meaning finds what
says the same in other words. `TEXT INDEX` beside the vector index looks for both at once, and
`RERANK` then reads the best of them more closely:

```text
MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR $asks, TEXT INDEX words FOR $asks LIMIT 10)
  RERANK FOR $asks ON n.says SCORE AS s RETURN n.says, s ORDER BY s DESC
```

- The [text index](#words-in-texts) is of nodes with the same label, and may be of another property.
  A node is found by either.
- Each of the two scores is first brought onto a scale from 0 to 1, among the best 50 by each, or as
  many as `LIMIT` says if that is more. Their sum counts 0.6 of what is near and 0.4 of the words.
  `WEIGHT` after either says another number: `TEXT INDEX words FOR $asks WEIGHT 0.2`.
- `FUSE BY RANK`, after the text index, goes by the places in the two rankings in place of the
  scores. Try it where the scores of a vector of your own say little.
- `RERANK` compares the question word by word with the text of each of the best 50, and mixes half
  of that with the score before. `WEIGHT`, from 0 to 1, says another share. The property needs a
  vector index without `dimensions`, and the [model](search.md) a late-interaction head.
- `SCORE` then tells how good each is among those found, from 0 to 1 unless the weights or `FUSE BY
  RANK` say otherwise. It does not compare with that of another search. There is no `DISTANCE`.
- For a condition to be judged by the indexes themselves, both keep what it compares.

#### On to what is linked

What answers a question is often not what is like it, but something linked to several nodes that
are. `EXPAND TO` goes on from what was found along the edges, and gives the best of what it
reaches:

```text
MATCH (n:note) SEARCH n IN (VECTOR INDEX said FOR $asks LIMIT 20)
  EXPAND TO (p:person) LIMIT 5 SCORE AS s RETURN p.name, s ORDER BY s DESC
```

- It goes along edges of every label, either way, and to other shards as well. `(p:person)` is
  what it gives, and may be of the same label as what was searched. It can pass over others on the
  way there.
- It starts from the best 20 that were found, and goes at most 5 edges away. `HOPS 1`, before
  `LIMIT`, stays with what is linked directly, and `HOPS 2` goes one edge further.
- A node counts for more the better what leads to it is, and the more ways lead to it. This is the
  page rank of the graph as seen from what was found, brought onto a scale from 0 to 1. To that
  comes 0.3 if the node is linked directly to one that was found, and, if it was found itself, how
  good it was. `WEIGHTS {pagerank: 0.5, adjacent: 1}`, after `LIMIT`, says other numbers than 1 and
  0.3.
- A node with very many edges is reached, but passes little on to each, so the search ends there
  and does not read them all. So a tag that half of the notes have does not link them.
- Someone is led only along edges, and by way of nodes, that they see.
- `RERANK` may stand before `EXPAND TO`. There is no `DISTANCE`. What the query asks of the nodes
  that it searches has to be a condition that the index can judge.

### Vectors in columns

SQL has the `vector` type of pgvector, with its operators, its functions and its statements:

```sql
CREATE TABLE photo (id INT PRIMARY KEY, owner INT, face vector(512));
CREATE INDEX ON photo USING hnsw (face vector_cosine_ops) INCLUDE (owner);

SELECT id, face <=> $1 AS far FROM photo WHERE owner = $2 ORDER BY face <=> $1 LIMIT 10;
SELECT id FROM photo WHERE id <> 7
 ORDER BY face <=> (SELECT face FROM photo WHERE id = 7) LIMIT 10;
```

- `vector_l2_ops`, which goes without saying, is for `<->`, `vector_cosine_ops` for `<=>` and
  `vector_ip_ops` for `<#>`. An index is read where a query sorts by that operator, the nearest
  first, and wants 1,024 rows at most. Other queries work each distance out.
- `hnsw` and `ivfflat` make the same index, the one that
  [`SEARCH`](#what-is-nearest-to-something) reads too. It takes their options, such as `m` and
  `lists`, and `hnsw.ef_search` and `ivfflat.probes`, which change nothing.
- Conditions on columns of `INCLUDE` are judged by the index, before it picks the nearest. Those on
  others are judged afterwards, and the index is asked for more until there are as many rows as the
  query wants. So a query never has fewer rows for its index.
- A column that is to have an index says how many numbers its vectors have, 16,000 at most.
- A row without a vector comes after all others.

### Words as PostgreSQL finds them

SQL also has the full-text search of PostgreSQL: `to_tsvector` makes a `tsvector` of a text, the
words by which it is found, and `@@` tells whether a `tsquery` matches it.

```sql
CREATE TABLE post (id INT PRIMARY KEY, says TEXT, found TSVECTOR
  GENERATED ALWAYS AS (to_tsvector('english', says)) STORED);
CREATE INDEX ON post USING gin (found);

SELECT id, ts_headline('english', says, q)
  FROM post, websearch_to_tsquery('english', 'red boats -sail') q
 WHERE found @@ q ORDER BY ts_rank(found, q) DESC LIMIT 10;
```

- The index can be of `to_tsvector('english', says)` itself, which saves the column. A query then
  reads it where it says just the same.
- It is read for the words that a text needs to match, also for the start of one, as in `boa:*`. A
  query that only rules out words, such as `!sail`, looks at every row.
- The index is part of the transaction, unlike [one of `bm25`](#words-in-texts): a row is found as
  soon as it is written, also by the transaction that writes it. `ts_rank` goes by the text alone,
  not by how rare a word is, and every match is ranked before the first few are taken.
- `SET default_text_search_config = 'german'` names the language of whatever says none. There are
  those of PostgreSQL 18, and `simple`, which takes words as they are. Japanese is none of them:
  use `bm25` for it.

## Answers that are kept

An app has a node keep the answer to a query with `db.cached.gql(…)` and `db.cached.sql(…)`, and in
Rust with `query.cached().gql(…)` and `.sql(…)`:

```ts
const { rows } = db.cached.gql("MATCH (p:Person) RETURN p.city AS city, COUNT(*) AS people");
```

- The next one who asks the same with the same parameters gets it from memory. The first change to
  anything that the query read drops it, so an answer is as new as without `cached`.
- It pays where a query looks at much more than it answers, as a sum or a count does, and is asked
  more often than that changes.
- Answers are kept for calls that only read. A query that asks for the time runs each time, and one
  that changes the graph fails.
- It asks as the app, never as the caller.

A [`Cache`](app-data.md#cache) keeps what a function of the app makes of several queries or maps.

## See what costs time

`oleaph statements` tells, as a controller of the space, how often each statement was asked on all
nodes together and how long it took:

```sh
oleaph statements --dir ./me --peer 1=10.0.0.1:7000,<key> --space notes --since 2h
```

```text
COUNT  FAILED   ROWS  TOTAL    MEAN    P95  LONGEST     IN  STATEMENT
 1204       0  24080  48.2s  40.0ms  97ms    310ms    sql  SELECT title FROM post WHERE owner = ? ORDER BY at LIMIT ?
90412       3  90409  27.1s   300µs  639µs  21.4ms  redis  get
```

- Statements that differ in values alone are one, with a `?` for each value. No value is kept,
  unless you [ask for it](#see-the-values-for-a-while).
- It shows the 20 of the last day that took the longest all in all. `--by count`, `mean`, `longest`
  or `failed` sorts them otherwise, `--most` shows more, and `--since` goes back 7 days at most, by
  whole hours.
- It counts what [PostgreSQL clients](postgresql.md), [Redis clients](redis.md) and requests over
  HTTP ask. The TypeScript and Python clients run their reads themselves, so nodes only count the
  statements with which those change something. What an [app](apps.md) asks is not counted.
- Redis commands are counted by name. Those of a pipeline share its time evenly, and one that waits
  for others, such as `BLPOP`, counts without its time.
- Each node tells 5,000 statements apart in an hour, and counts all others as `(others)`. A node
  that crashes loses what it counted within the last minute.
- The operator reads the same at the console of a node, with `statements notes` and the same
  options.

### See each one that is slow or fails

Each node keeps the statements that took long or failed one by one, in the logs of `@database`:

```sh
oleaph logs @database --dir ./me --peer 1=10.0.0.1:7000,<key> --space notes --since 1h
```

```text
2026-12-28T08:03:13.120Z sql SELECT title FROM post WHERE body LIKE ? 212 rows request 019b6417-… 310ms on n2
    read   48210 rows without an index
2026-12-28T08:03:14.007Z sql INSERT INTO post (id) VALUES (?) failed request 019b6418-… 4ms on n1
    failed 23505 unique_violation
2026-12-28T08:04:13.552Z sql INSERT INTO post (id) VALUES (?) failed 41 times request 019b6419-… 9ms on n1
    failed 23505 unique_violation
```

- SQL and GQL are slow from 100 ms on, and a Redis command from 10 ms on.
- A slow SQL or GQL statement tells how many rows, or nodes and edges, it read and by which indexes.
  One that reads many more than it returns may want an [index](#indexes). `waited` is how long it ran
  in vain, as others changed the same data and it began again.
- The first failure shows at once. Those of the same statement for the same reason that follow
  within a minute show as one, with their number and the time of the longest.
- The reason is the code and the name that PostgreSQL has for it. It holds no value: only who asked
  is told more. A statement that is misspelt is not shown here.
- A statement that waited a second or more for a lock of `pg_advisory_lock` or its like shows with
  the line `waited for a lock`.
- An answer over HTTP tells the number of its request in the header `oleaph-request`:
  `oleaph logs @database --request <number>` finds what was noted of it.
- A PostgreSQL client that is not let in shows as `login`, with the address it came from.
- The [options of `oleaph logs`](apps.md#read-its-logs) pick some of them, and they are kept as
  long as the logs of an app. The Logs page of [the console in a browser](browser.md) shows them as
  Database.

### See the values for a while

To find out which value makes a statement slow or fail, a controller has every node keep them for up
to an hour:

```sh
oleaph statements --values 30m --dir ./me --peer 1=10.0.0.1:7000,<key> --space notes
```

```text
2026-12-28T08:09:41.870Z sql INSERT INTO post (id) VALUES (?) failed request 019b641b-… 4ms on n1
    info   INSERT INTO post (id) VALUES ($1)
    info   $1 = 7
    failed 23505 unique_violation
```

- It is for the statements in the logs of `@database` alone: those that are slow, and the first of
  those that fail alike. A Redis command shows with its arguments, but `AUTH` and `HELLO` never do.
- `--values off` ends it at once. So does a node that starts again, for itself.
- The logs show who asked for it, and when, as `setting`.
- What was kept meanwhile stays as long as the rest of the logs, and all controllers of the space
  can read it, as can those who run its nodes.
- The operator does the same at the console of a node: `statements notes --values 30m`.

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

GRANT CREATE ON GRAPH CURRENT_GRAPH NODES Post {text, owner} FOR (p:Post)
  WHERE p.owner = MSG_CALLER() TO PUBLIC
GRANT UPDATE ON GRAPH CURRENT_GRAPH NODES Post {text} FOR (p:Post)
  WHERE p.owner = MSG_CALLER() TO PUBLIC
GRANT DELETE ON GRAPH CURRENT_GRAPH NODES Post FOR (p:Post)
  WHERE p.owner = MSG_CALLER() TO PUBLIC

REVOKE READ ON GRAPH CURRENT_GRAPH NODES Person {name} FROM PUBLIC
```

- `MATCH`, or `TRAVERSE` for edges, shows that a node or an edge exists. `READ` shows properties,
  and shows none of a node that is not seen.
- A node is seen by anyone who may see one of its labels, and shows only those labels. An edge is
  seen when its label and both of its ends are.
- `FOR … WHERE` limits a permission to what meets a condition. `MSG_CALLER()` is the principal of
  whoever asks, and `=` compares it with text or bytes. It equals nothing for someone who did not
  sign. `AND` joins conditions, and a node may have one `EXISTS` that follows one or two edges.
  Something is seen if any one permission shows it.
- A condition looks at the whole graph, whether or not the person may see it. A missing value, or
  one that cannot be compared, does not meet it.
- An index that begins with the properties of a condition, all of them compared with `=`, finds
  what else comes after them among only what that person sees: with `CREATE INDEX ON purchase
  (buyer, no)`, someone who sees their own purchases finds one by its `no` without a look at those
  of others. Where several conditions show nodes of a label, each needs such an index. Without one,
  a search looks at all that the person sees, so that its time does not tell what is hidden.
- Permissions go to `PUBLIC` or to a principal: whoever signed the HTTP request, or the pass of a
  PostgreSQL connection. They add up. `REVOKE` in GQL takes back exactly what was granted, and fails
  if there is no such grant; [in SQL](#granting-in-sql) it takes back all that it covers.
- **From the first `GRANT` on, a space shows only what is granted.** Revoking everything does
  not open it again: then nobody sees anything.
- A query that starts after a `REVOKE` returned answers under the new permissions
  ([`specs/grants`](../specs/grants/README.md)).
- An app chooses whose permissions a query has. `query.for_caller().gql(…)` in Rust and
  `db.forCaller.gql(…)` in JavaScript do what the caller may. Plain `gql` reads and writes all that
  the space granted the app.
- A program with the TypeScript or Python client chooses too: `db.forUser(principal).gql(…)` and
  `db.for_user(principal).gql(…)` do what that user may. A program that signs its users in itself
  makes a principal of its own id of each, with `principalOf(id)` or `principal_of(id)`: it is what
  `MSG_CALLER()` then is, and no key signs as it. The program is believed about who asks.

Otherwise permissions do not limit those clients nor `--postgres-writer`, which own the space: they
alone declare tables and indexes and grant. How long an answer takes may still hint
that something is hidden, as where a key that must be unique is looked for.

### Changing the graph

| Permission | What it lets them do | When its condition must hold |
| --- | --- | --- |
| `CREATE` | make a node or an edge, with the properties it names | after the statement |
| `UPDATE` | set or remove the properties it names | before and after the statement |
| `DELETE` | delete a node or an edge, take a label from a node | before the statement |

- A statement changes nothing at all if any part of it was not granted. Before the first `GRANT`,
  only the owner changes anything.
- One finds only what one may see, so changing something takes `MATCH` too, and `READ` for the
  properties that the statement reads.
- As `UPDATE` holds before and after, nobody can give their post away or take one from someone else.
  Setting a property to the value it already has needs the permission as well.
- Giving a label to a node that exists takes `CREATE` on that label without a condition.
- A statement that replaces all properties leaves the hidden ones as they are. Deleting a node
  deletes its edges, hidden ones included, and never tells that there were any.
- A value that must be unique or that refers to another row can only be written by someone who may
  read that column of every row: the error would tell which values exist. `GRANT READ … NODES
  Person {name}` without a condition is enough, and does not show the nodes themselves.
- In a `bft` space callers change the graph through an app only, so that no member has to
  believe the node that took the request. So do the users of a client's program.

### Granting in SQL

SQL grants the same permissions on tables. A `WHERE`, which PostgreSQL does not have here, limits
them to some of the rows:

```sql
GRANT SELECT ON post WHERE public OR owner = current_user TO PUBLIC;
GRANT INSERT, UPDATE (title), DELETE ON post WHERE owner = current_user TO PUBLIC;
GRANT SELECT (id) ON post TO PUBLIC;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO "<principal>";
REVOKE SELECT ON post FROM PUBLIC;
```

| SQL | GQL |
| --- | --- |
| `SELECT` | `MATCH` or `TRAVERSE`, and `READ`, as one permission |
| `INSERT`, `UPDATE`, `DELETE` | `CREATE`, `UPDATE`, `DELETE` |
| `ALL` | all of these |

- A row is seen by anyone who may select any of its columns.
- `WHERE` compares columns with constants or with `current_user`, joined by `AND`, `OR`, `NOT`, `IN`
  and `BETWEEN`. It comes to at most 16 alternatives. A condition that looks at other rows
  takes `EXISTS` in GQL's `GRANT`.
- `SELECT … WHERE` on an edge table takes no list of columns. Where another permission shows all
  edges of the table, it does not add their columns.
- `REVOKE` takes back everything that it covers, also what GQL granted on that label: `REVOKE SELECT
  ON post` takes back single columns and conditional permissions too. It does not fail if there was
  nothing.
- It leaves what GQL granted on all labels (`NODES *`). `ON ALL TABLES` takes that back as well.
- `ON ALL TABLES` grants on the tables there are now, not on later ones.
- There is no `ON SEQUENCE`: whoever may insert into a table, or update the column that a sequence
  numbers, may take its numbers with `nextval`. `setval` is for owners.
- `GRANT` and `REVOKE`, in either language, can be part of a transaction.

### Why someone sees something, or not

An owner asks in GQL, for a principal or for `PUBLIC`, which is whoever did not sign:

```text
EXPLAIN ACCESS FOR PRINCIPAL '<principal>' MATCH (o:Purchase {no: 2}) RETURN o
EXPLAIN ACCESS FOR PUBLIC
```

The query runs as the owner's. The answer has a row for each node and edge that it returns, alone, in
a list or in a path, and one for each property of those that the person sees:

| `row` | `element` | `permission` | `property` | `allowed` | `because` |
| --- | --- | --- | --- | --- | --- |
| 1 | `o` | `MATCH` | | false | `GRANT MATCH … WHERE x.buyer = MSG_CALLER() TO PUBLIC: x.buyer = MSG_CALLER() is not so, as x.buyer is 'bob'` |

- `because` names each `GRANT` that shows it, or, for what they do not see, what each one lacks. An
  edge may also be hidden because one of its ends is.
- `allowed` is what they get if they ask at that moment: the database reads the graph as they would,
  and once more for each part of a condition.
- Without a query it tells, for each label, how many nodes or edges there are, how many of them
  they see, and which grants are about that label. It counts them all, so it takes longer in a
  large graph. A row without a label is about all of them.
- What SQL granted is written in SQL. `x` is the element that the row is about.
- Only owners may ask this, and not inside a transaction. It is about reading, not about changes.

### Seeing what is granted

PostgreSQL's catalog tells who was granted what on each table, so `\dp` in `psql` and the tools
that read it work:

```sql
SELECT grantee, table_name, privilege_type FROM information_schema.table_privileges;
SELECT grantee, table_name, column_name, privilege_type FROM information_schema.column_privileges;
SELECT tablename, policyname, roles, cmd, qual, with_check FROM pg_policies;
SELECT has_table_privilege('<principal>', 'post', 'UPDATE');
```

- A sequence is listed only to those who see the column that it belongs to, and
  `has_sequence_privilege(…, 'USAGE')` says whether they may take its numbers.
- A permission with a condition is a row of `pg_policies`, one for each alternative. Once a table
  has one, the permissions on it without a condition are listed there too, with the condition `true`.
  `EXISTS` and the ends of an edge are written as in GQL.
- An owner sees the permissions of everyone. Others see their own and those of `PUBLIC`, and are not
  told that there is a condition, since that would tell them that something is hidden.
- Three things do not show there: labels without a table, `MATCH` without any `READ` (unless it has
  a condition), and the condition of a `READ`, which is listed as if it had none.
