# A code graph in OleaphDB (prototype)

The code of a repository as a graph in OleaphDB, asked in GQL what a change of
an item may affect. It is a trial of the database on data of a real shape, not
a product.

```sh
rust-analyzer scip . --output index.scip
crates/checks/code-graph/tools/extract.py index.scip . > graph.jsonl

# A node that lets GQL in, and the client `client` of it:
oleaph run --id 1 --dir n1 --listen 127.0.0.1:7001 --client "$(oleaph key client)" \
  --http 127.0.0.1:8080 --http-gql default --found
oleaph-code-graph --dir client --peer "1=127.0.0.1:7001,$(oleaph key n1)" < graph.jsonl

crates/checks/code-graph/tools/impact.py 127.0.0.1:8080 values --file snapshot.rs --deep 3
```

Nodes are functions (`Function`, those that are tests `Test` too), types,
traits, constants and macros. Edges lead from what may feel a change to what
changes: `CALLS`, `USES`, and `MAY_RUN` from a trait's method to each
implementation, or from a type to its implementations of traits from elsewhere
(`From`, `Drop`, `Iterator`), which run without being named.

## What was measured (2026-12-23, the code of `0f9dfe0`, asked of a node of
`4408ced`, 4 cores)

- 19,797 nodes and 110,639 edges; `rust-analyzer scip` took 9.5 minutes beside
  another build, `extract.py` 9 seconds, loading into one node 4 seconds.
- 140 questions had the answers of a plain breadth-first search over the same
  file. The median was 33 to 38 ms for 1, 3 and 8 edges back, most of it to
  find the item asked about, for there is no index yet; the slowest, with
  thousands of items to find, took half a second.
- Against the functions that tests ran under coverage, each test alone: 122
  tests of `oleaph-data`, `oleaph-graph` and `oleaph-shard` that the rules above
  were not made with ran 15,222 functions, and the graph leads to all but 3.
- It leads to far more than run. Of the functions a test leads to by one edge
  98% ran, by two 81%, by three 59%, by five 35%, by ten 4%.

## What it does not know

- Code behind features that are off, and macros' own bodies.
- Targets of one package that name an item alike: `rust-analyzer` gives both one
  symbol, so they are one node.
- What a change means: it says what may feel it, not what breaks.
- What went away: it adds to a graph, and keeps none up to date.
