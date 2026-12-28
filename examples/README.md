# Examples

Programs that use Oleaph DB, the same three in TypeScript and in Python.

| What it shows | TypeScript | Python |
| --- | --- | --- |
| Maps of keys and values: reading, writing, counting, ranges in order | [`keys-and-values.ts`](typescript/keys-and-values.ts) | [`keys_and_values.py`](python/keys_and_values.py) |
| A graph: nodes, edges, and queries over them in GQL | [`follows.ts`](typescript/follows.ts) | [`follows.py`](python/follows.py) |
| Dates and times, and an index that finds the newest first | [`timeline.ts`](typescript/timeline.ts) | [`timeline.py`](python/timeline.py) |

Each prints what [`expected`](expected) has, however often it runs. They
write over the keys and the labels they use, so run them against a cluster of their own.

## Run a node

It takes Rust, which builds the node, and a terminal that stays open:

```sh
examples/node.sh
```

This is a cluster of one node, at `127.0.0.1:7001`. It is up once it says
`ready`, and stops when told `quit`. Its data and keys are in
`examples/.cluster`: remove that to start over.

## TypeScript

With Node 22.18 or later. The client is not on npm yet, so build it once:

```sh
npm ci --prefix crates/access/data/js
npm ci --prefix crates/access/napi
npm run --prefix crates/access/napi build
npm ci --prefix examples/typescript
```

Then, in `examples/typescript`:

```sh
node keys-and-values.ts
```

## Python

With [uv](https://docs.astral.sh/uv/), and Python 3.12 or later. The client is
not on PyPI yet, so build it once, in `crates/access/python`:

```sh
uv sync
uv run maturin develop --release
```

Then, in `examples/python`:

```sh
uv run --project ../../crates/access/python python keys_and_values.py
```

## More

[`canvas`](canvas/README.md) is a larger one: a picture that everyone paints at once, on four nodes
that you stop, or have lie, meanwhile.

The READMEs of the clients say what else they do:
[TypeScript](../crates/access/napi/README.md),
[Python](../crates/access/python/README.md). An app that runs inside the
database is written with [`@oleaph/app`](../crates/procedures/js/README.md).

`examples/check.sh` runs every example against a node of its own and compares
what they print, as CI does.
