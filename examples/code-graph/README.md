# A code graph in Oleaph DB (prototype)

The code of a repository as a graph in Oleaph DB: what a change may affect,
which tests to run for it, and where the code is that does something. It is a
trial of the database on data of a real shape, not a product.

It uses the Python client, GQL that reads and writes, indexes, and the search
of a namespace's values, each a part of the same database.

## Run it

The client is built as [the examples](../README.md) say, and `mcp` added:
`uv pip install mcp` in `crates/access/python`. Reading code takes a
`rust-analyzer` of its own releases, 0.3.3162 or later: that of Rust 1.97
overflows its stack on this repository.

```sh
ulimit -s 524288
rust-analyzer scip . --output index.scip
examples/code-graph/extract.py index.scip . > graph.jsonl

# A node that lets GQL and searches in, and the client `client` of it.
# Told `searchable default text`, it finds words in the code as well.
oleaph run --id 1 --dir n1 --listen 127.0.0.1:7001 --client "$(oleaph key client)" \
  --http 127.0.0.1:8080 --http-search default --found

cd crates/access/python
codegraph() {
  uv run --no-sync python ../../../examples/code-graph/codegraph.py \
    --key-dir "$dir/client" --peer "1=127.0.0.1:7001,$(oleaph key "$dir/n1")" "$@"
}
codegraph sync < graph.jsonl         # and again whenever the code was read again
codegraph affects common_neighbors
codegraph changed ../../..           # what the working tree changed
codegraph find a leader renews its lease

# The tests that a change calls for, as many as run in 120 seconds of one core.
# `took` is what `cargo nextest run` printed, in CI say, for how long each takes.
mapfile -t chosen < <(codegraph tests ../../.. --took took.log --seconds 120)
[ "${#chosen[@]}" -eq 0 ] || cargo nextest run "${chosen[@]}"
```

`dir` is where `n1` and `client` are. `codegraph serve <repository>`, with the
same options, is an MCP server over standard input and output with the tools
`affected_by`, `affected_by_my_changes` and `find_code`.

## What is in it

Nodes are functions (`Function`, those that are tests `Test` too), types,
traits, constants and macros, all of them an `Item` by a `path` that is unique.
Edges lead from what may feel a change to what changes: `CALLS`, `USES`, and
`MAY_RUN` from a trait's method to each implementation, or from a type to its
implementations of traits from elsewhere (`From`, `Drop`, `Iterator`), which run
without being named, or from a test to the `main` of a program that it starts. The code of each is a value under its path.

`sync` changes only what differs. `changed` needs no new reading of the code for
each edit: the lines that `git diff` takes away are lines of the commit that the
graph was made of, so the graph says whose they are.

## Which tests come first

A change may affect thousands of tests. For each item that changed, `likely.py`
puts the tests it leads to in two orders, and adds up their places in both
(reciprocal rank fusion):

- how much of what a test reaches is that item: how often a walk from the test,
  taking any edge alike and ending at each with a chance of one in ten, comes
  to it;
- how alike the words of the two are, by BM25, as Peng, Shi and Zhang found to
  serve on 123 Java projects
  ([ISSTA 2020](https://conf.researchr.org/details/issta-2020/issta-2020-papers/29/Empirically-Revisiting-and-Enhancing-IR-Based-Test-Case-Prioritization)).

Each changed item counts for itself, as in the "additional" strategies, which
beat the "total" ones ([Luo et al.](https://arxiv.org/pdf/1801.05917)): else the
item that is used most would fill the start of the list. `tests` divides by what
each test takes, as the first of these papers does.

## What was measured (2026-12-27, this repository at `80c5c57d`, one node, 4 cores)

- 34,916 items and 194,352 edges. `rust-analyzer scip` took 100 seconds,
  `extract.py` 15, a `sync` that replaced all of another graph 12. A `sync`
  between two states four merges apart (112 files, 2,200 items) took 3 seconds,
  as most of it is to read what the graph has.
- 150 questions had the answers of a plain breadth-first search over the same
  file, each before the order below was added and after. From one item the median
  was 2 to 4 ms at 1 to 3 edges back and 16 ms at 8. At 20 edges back from ten
  items at once it was 4 seconds, the slowest 15.
- 71 functions of four crates were broken by `cargo mutants`, and the tests of
  the same crate run. The graph led to all 1,362 tests that failed, though most
  of them more than 3 edges away: hence 12. One that failed was the very first
  listed for 45 of the 71, among the first 10 for 65 and the first 50 for all;
  by the walks alone it was 41, 60 and 69. The order was chosen on 43 of these;
  on the 28 of `oleaph-shard` and `oleaph-client`, tested after, it does as well
  or a little better. It took 0.07 to 0.5 seconds in the median.
- 28 commits whose tests failed in CI, from November 27 to December 26. The
  graph leads to the test for 24; the other four changed nothing that the test
  uses, and it failed by chance, as did many of the 24. The tests chosen for 120
  seconds of one core have it for 20 of the 24. Those of the crates that changed,
  which `.github/before-push.sh` runs, have it for 10, and take 328 seconds in
  the mean.
- One of these run again: 1,249 tests chosen, and the one that failed in CI
  failed, where all 1,292 of the crates that changed passed. They ran in 18
  seconds rather than 46, but lie in 21 packages: to build them after the change
  took 207 seconds rather than 42.
- What a change of 500 to 900 items calls for took 7 to 17 seconds to say; the
  28 commits changed 75 in the median.
- `find`, by words alone, had the right function first for 85% of 150 first
  sentences of doc comments, but among the first five for only 28% with the
  comments taken out of what is searched: it finds what the code says of itself.
- An earlier trial (2026-12-23) ran 122 tests under coverage, each alone: the
  graph led to all but 3 of the 15,222 functions that ran. Of those it leads to
  by one edge 98% ran, by three 59%, by ten 4%.

## What it does not know

- Code behind features that are off, and macros' own bodies.
- What a change means: it says what may feel it, not what breaks. A test that
  runs a table of queries is near to all that any of them needs.
- An item that is new since the graph was made, until it is made again.
- One moment, while `sync` runs: its queries are many. `changed` refuses to
  answer meanwhile, as the graph then says no commit; the others answer from
  what is there.
