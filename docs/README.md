# Oleaph documentation

Start with the [quick start](../README.md#quick-start), then
[Running a cluster](cluster.md), which explains spaces and clients.

In a command, `…` stands for the options that you already start the node with. The
[quick start](../README.md#quick-start) has a whole one.

## Use the database

| Page | About |
| --- | --- |
| [Getting a node](install.md) | downloading or building it, and which versions go together |
| [Running a cluster](cluster.md) | nodes, the console, spaces, durability, clients |
| [Redis clients](redis.md) | the commands, and what differs from Redis |
| [GQL and SQL](queries.md) | querying the graph, indexes, permissions |
| [Tables](tables.md) | declaring in SQL what a label holds |
| [PostgreSQL clients](postgresql.md) | connecting `psql` and drivers, and what is supported |
| [Search](search.md) | finding text by words and meaning |
| [AI assistants](assistants.md) | a space as an MCP server |
| [Examples](../examples/README.md) | programs in TypeScript and Python |

## Look up what works

Each list says yes or no with an example, and tests compare it with the code.

| Page | About |
| --- | --- |
| [SQL](support/sql.md) | statements, functions and types of PostgreSQL |
| [GQL](support/gql.md) | patterns, statements and functions |
| [Cypher](support/cypher.md) | the same, for queries that begin with `CYPHER` |
| [Redis](support/redis.md) | commands and their options |
| [S3](support/s3.md) | operations of the S3 protocol |
| [Commands and options](commands.md) | `oleaph`, `oleaph run` and the console |

## Use the services

| Page | About |
| --- | --- |
| [Oleaph Apps](apps.md) | backends that run inside the database |
| [What an app keeps](app-data.md) | maps, sets, cells, journals, queues, limits, volumes and types of your own, and testing them |
| [Live answers](live.md) | pages and programs that are sent an answer again whenever it changes |
| [Oleaph ID](oleaph-id.md) | signing people in to your apps with passkeys |
| [Oleaph Daemons](daemons.md) | bots and other programs that stay up |
| [A model of your own](models.md) | a server of language models that apps can ask, whose answers are the same on every machine |
| [Oleaph Storage](storage.md) | files over the S3 protocol |
| [Oleaph Search](search-engine.md) | a search engine for JSON documents, on its own |

## Operate it

| Page | About |
| --- | --- |
| [HTTPS](https.md) | taking browsers with or without a proxy in front |
| [Protection](protection.md) | what a node lets a crowd or an attacker take of it |
| [In front of a node](front.md) | a firewall, a service that takes attacks, and what to do during one |
| [The console in a browser](browser.md) | seeing nodes, shards and committees, and who may |
| [Backup and restore](backup.md) | going back to any moment of the last days |
| [Follow what a space changes](changes.md) | keeping a copy in another system up to date |
| [Copies outside the cluster](copies.md) | long-term copies on S3, Filecoin or a disk |
| [Byzantine fault tolerant spaces](bft.md) | committees of operators, and the registry |
| [Sharing a shard](shared-shards.md) | many small spaces on one shard |

## Understand it

| Page | About |
| --- | --- |
| [Architecture](architecture.md) | consensus, transactions, guarantees, checks, and where the code is |
| [Specifications](../specs/README.md) | models of the protocols, in Quint |
| [Proofs](../verus/README.md) | what Verus proves |
| [What backs the promises](promises.md) | which of these pages' promises are proved, checked or tested |
| [Proof of the `bft` consensus](../lean/README.md) | what Lean proves of it |
| [Proof of the `cft` consensus](../lean/Raft/README.md) | what Lean proves of it |
| [Breaking real nodes](../outside/README.md) | tests from outside |
