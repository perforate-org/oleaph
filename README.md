# Oleaph

[![CI](https://github.com/perforate-org/oleaph/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/perforate-org/oleaph/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

**A distributed platform: a database that lets you choose speed or trust for each part of your
data, and services that run on it.**

Oleaph DB stores keys and values and a graph. You reach them with Redis and PostgreSQL clients, in
GQL and SQL, or from TypeScript, Python and Rust. Data that one operator runs is replicated with
Raft. Data that several independent operators run together stays correct even if fewer than a third
of them cheat. Both kinds live in the same database, side by side.

> [!WARNING]
> Oleaph is in early development. There is no release yet, file formats change without a migration,
> and nobody outside the project has audited it. Do not keep data in it that you cannot lose.

## What it offers

- **Trust chosen per space.** A _space_ is where an app keeps its data and code. Most apps need
  only one. For each space, you decide whether you trust one operator or need a committee whose
  members check each other.
- **One graph, two languages.** Write a row in SQL and follow its edges in GQL. Both read the same
  data, and each query sees the data as it was at one moment.
- **Clients you already have.** Redis and PostgreSQL clients connect directly. Buckets speak S3.
- **Serializable transactions**, across shards too.
- **Code next to the data.** Apps in JavaScript, Go or Rust run inside the database as Wasm.
- **Post-quantum keys** for nodes and for clients of the native protocol.
- **Restore to any moment** of the last seven days, and encrypted copies elsewhere.

## Quick start

You need Rust, which `rustup` sets up as this repository asks. The first build takes a while.
[Getting a node](docs/install.md) says what else there is.

```sh
git clone https://github.com/perforate-org/oleaph
cd oleaph
cargo build -p oleaph-node
target/debug/oleaph run --id 1 --dir /tmp/oleaph --listen 127.0.0.1:7001 --found \
  --redis 127.0.0.1:6379 \
  --postgres 127.0.0.1:5432 --postgres-anyone \
  --http 127.0.0.1:8080 --http-gql default
```

This is a cluster of one node. It is up once it says `ready`, and stops when you type `quit`. In
another terminal, use it as Redis:

```sh
redis-cli set apple red
redis-cli get apple
# "red"
```

Declare tables and fill them with `psql`:

```sh
psql -h 127.0.0.1 -U me default <<'END'
CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
CREATE EDGE TABLE knows (FROM person TO person, since INTEGER);
INSERT INTO person VALUES (1, 'Ada'), (2, 'Grace'), (3, 'Alan');
INSERT INTO knows (src, dst, since) VALUES (1, 2, 2020), (2, 3, 2021);
END
```

Then walk the same data as a graph, in GQL over HTTP. Whom do the people that Ada knows know?

```sh
curl http://127.0.0.1:8080/default/_gql --data '{
  "query": "MATCH (:person {name: $name})-[:knows]->()-[:knows]->(p) RETURN p.name",
  "parameters": {"name": "Ada"}
}'
# {"columns":["p.name"],"rows":[["Alan"]]}
```

Next, [run three nodes](docs/cluster.md), or try the [examples](examples/README.md) in TypeScript
and Python.

## Choose whom to trust

Data lives in spaces, and each is one of two kinds:

| | `cft` | `bft` |
| --- | --- | --- |
| Made for | speed | operators who do not trust each other |
| Run by | one operator | a committee, one member for each operator |
| Keeps going while | a majority of the nodes run | more than two thirds of the members run and are honest |
| You trust | that operator | more than two thirds of the operators |
| Consensus | Raft | a DAG of blocks |
| State | works | prototype; no independent operators run it yet |

One transaction can span both kinds, if an operator allows it.
[Spaces](docs/cluster.md#spaces) and [committees](docs/bft.md) have their own pages.

## Services

The Oleaph platform is Oleaph DB and the services on it, which keep their state in its spaces.

| Service | What it is | State |
| --- | --- | --- |
| **Oleaph DB** | the database | works |
| [**Oleaph Apps**](docs/apps.md) | backends in JavaScript, Go or Rust, called over HTTP and WebSocket | works |
| [**Oleaph Daemons**](docs/daemons.md) | unmodified Discord, Slack, Telegram and Twitch bots that keep running when a machine dies | works, on `cft` |
| [**Oleaph Storage**](docs/storage.md) | files over the S3 protocol | works |
| [**Oleaph Search**](docs/search-engine.md) | a search engine for JSON documents, in Japanese and English | works on one machine; [the database](docs/search.md) searches its own values too |
| **Oleaph Front** | web sites drawn next to their data, with Astro | in progress |

## Not there yet

- Packages: the clients are not on npm or PyPI, and there are no binaries to download.
- Streams for Redis clients.
  What works is listed for [SQL](docs/support/sql.md), [GQL](docs/support/gql.md),
  [Cypher](docs/support/cypher.md), [Redis](docs/support/redis.md) and [S3](docs/support/s3.md).
- Independent operators for `bft`, and an audit.

## Documentation

- **Use it**: [getting a node](docs/install.md) · [cluster](docs/cluster.md) ·
  [Redis](docs/redis.md) · [GQL and SQL](docs/queries.md) · [tables](docs/tables.md) ·
  [PostgreSQL](docs/postgresql.md) · [search](docs/search.md) ·
  [AI assistants](docs/assistants.md) · [every command and option](docs/commands.md)
- **Operate it**: [HTTPS](docs/https.md) · [backup and restore](docs/backup.md) ·
  [copies elsewhere](docs/copies.md) · [`bft` committees](docs/bft.md) ·
  [sharing a shard](docs/shared-shards.md)
- **Understand it**: [architecture, guarantees and how they are checked](docs/architecture.md) ·
  [specifications](specs/README.md) · [proofs](verus/README.md) ·
  [proofs of the consensus](lean/README.md) · [tests from outside](outside/README.md)

All pages are listed in [`docs`](docs/README.md).

## Related projects

Oleaph is built on libraries that stand on their own:
[LARA](https://github.com/perforate-org/lara) (graph storage),
[leaph](https://github.com/perforate-org/leaph) (GQL and SQL),
[concorde](https://github.com/perforate-org/concorde) (text search),
[sextant](https://github.com/perforate-org/sextant) (vector search) and
[Lenticel](https://github.com/wiyota/lenticel) (programs that stay up).

## Contributing

[`CONTRIBUTING.md`](CONTRIBUTING.md) says how, and [`SECURITY.md`](SECURITY.md) how to report a
vulnerability. [`CLAUDE.md`](CLAUDE.md) has the design rules and the checks that CI runs, for people
and for agents.

## The name

Oleaph is [Gleaph](https://github.com/perforate-org/gleaph) with its G closed into a circle. The
circle stands for the ring of nodes, and for one database that holds every kind of data.

## License

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the
[MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
