# Oleaph Search on its own

`oleaph search` is a search engine on one machine. It finds JSON documents by their words, in
Japanese and English, and needs no configuration:

```sh
cargo run --release -p oleaph-node -- search --dir /tmp/search
# searching at http://127.0.0.1:7700

curl http://127.0.0.1:7700/indexes/goods/documents \
  --data '[{"id": 1, "name": "linen shirt", "price": 9800}, {"id": 2, "name": "red cap", "price": 3200}]'
# {"stored":2}

curl http://127.0.0.1:7700/indexes/goods/search --data '{"q": "shirts"}'
# {"hits":[{"id":"1","score":…,"text":"linen shirt","document":{"id": 1, …}}],"total":1}
```

An index is made when its first document is put. Each document needs an `id`, a string of up to
512 bytes or an integer, and takes the place of the one that had the same. Put several in an array,
or one a line (NDJSON), up to 32 MiB at a time.

| Request | What it does |
| --- | --- |
| `GET /indexes` | lists the indexes |
| `DELETE /indexes/<index>` | removes an index and its documents |
| `POST /indexes/<index>/documents` | puts documents |
| `GET /indexes/<index>/documents/<id>` | reads one |
| `DELETE /indexes/<index>/documents/<id>` | removes one |
| `POST /indexes/<index>/documents/delete` | removes those of `{"ids": [1, 2]}` |
| `POST /indexes/<index>/search` | searches |
| `POST /search` | searches several times at once |
| `GET /keys`, `POST /keys`, `DELETE /keys/<id>` | lists, makes and ends keys |
| `GET /sources` | tells how the indexes do that [follow a table](#from-postgresql) |
| `GET /health` | answers if it runs |

After `200`, searches find the documents already. After `202` they are stored, and found a little
later. Failures are told as [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) has it.

`--embedder <sha256>=<path>` gives it a model that finds documents by meaning, too, and
`--reranker <sha256>=<path>` one that reads the best results again and orders them.

Inside, it is an Oleaph DB of one node, and each index is a `cft` space.

## What a search can ask

| Part | What it does |
| --- | --- |
| `q` | The words. Without them every document is found |
| `limit`, `offset` | How many documents to answer with (20, at most 100), and how many to skip first |
| `filter` | A condition as after `WHERE` in SQL: `price < 10000 AND brand IN ('foo', 'bar')` |
| `sort` | Fields to order by: `["price:asc", "name:desc"]` |
| `facets`, `facet_limit` | Fields to count the values of, among everything found |
| `highlight` | Fields to show whole, with the words in `<mark>` |
| `snippet`, `snippet_length` | Fields to show an excerpt of, around the words |

```sh
curl http://127.0.0.1:7700/indexes/goods/search \
  --data '{"q": "shirt", "filter": "price < 10000", "sort": ["price:asc"], "facets": ["brand"], "highlight": ["name"]}'
```

Words in double quotes are a phrase: `"red shoes" sale` finds only documents with `red shoes` as it
is written, those that have `sale` too first.

Fields need no declaration: every text is searched, and numbers, booleans and short texts can be
filtered, sorted and counted. A field in an object is named with a period, `size.width`.

A request may hold several searches, 50 at most, which are answered together:

```sh
curl http://127.0.0.1:7700/search \
  --data '{"searches": [{"index": "goods", "q": "shirt"}, {"index": "news", "q": "shirt", "limit": 3}]}'
# {"results":[{"hits":[…],"total":31},{"hits":[…],"total":4}]}
```

## From PostgreSQL

An index can follow a table of a PostgreSQL database, version 14 or later. All rows are copied
first, without a lock, and then every change, usually within a second. Write a file that says which
table fills which index:

```json
{
  "goods": {
    "postgres": "postgres://search:secret@db.example/shop",
    "table": "public.goods",
    "columns": ["name", "price"],
    "where": "NOT hidden"
  }
}
```

```sh
oleaph search --dir data --sources sources.json
# searching at http://127.0.0.1:7700
# goods: copying
# goods: following
```

Each row is a document: its columns are the fields, and its primary key is the `id` (a JSON array
such as `["1","2"]` if the key has several columns). `columns` and `where` are optional. Either
side may stop at any time. It goes on where it was, and the documents end up the same as the rows.
A new column, or a change to this file, is copied by itself.

The database has to have `wal_level = logical`, and the user the right to replicate and to own the
table, so that a publication can be made for it:

```sql
CREATE ROLE search LOGIN REPLICATION PASSWORD 'secret';
```

A user that does not own the table can read through a publication that its owner made, named with
`"publication": "…"` in the file, and needs only `SELECT` on the table. Except on the machine
itself, the connection uses TLS; `?sslrootcert=ca.pem` after the address names a certificate
authority of your own, and `?sslmode=disable` turns TLS off.

`GET /sources` answers with the state of each index, the number of rows copied and changes taken,
and `behind`, how many bytes of its log the database keeps for this. It never shows a password.

- While `oleaph search` is stopped, the database keeps its log for it. Set `max_slot_wal_keep_size`
  there to bound that; after a longer stop, everything is compared again.
- To stop for good, take the index out of the file and start again. `GET /sources` then shows the
  SQL that removes what was made in the database. The documents stay as they are until you remove
  the index.
- Nobody else can change the documents of such an index: the request is refused with `409`.
- `where` should look only at the row itself, since a change elsewhere is not noticed.
- Emptying or detaching a single partition is not noticed, as PostgreSQL does not tell of it.
- Views and tables without a primary key cannot be followed. Generated columns, `bytea` and vectors
  are left out, and so are rows that make no document, which `skipped` counts.

## Clients

There is one for [JavaScript](../crates/access/doors/search/js/README.md), which also connects the
widgets of InstantSearch, and one for [Python](../crates/access/doors/search/python/README.md).
Neither is on npm or PyPI yet.

## Keys

Without keys, the server answers only programs on its own machine. `--admin-key <file>` has it ask
everyone for a key instead, so that it can listen on any address and answer web pages:

```sh
oleaph search --dir data --admin-key data.key --listen 0.0.0.0:7700
```

The file holds the first key, which may do everything; it is made if there is none. Use it to make
the others, and to replace it, delete the file and start again.

```sh
curl http://127.0.0.1:7700/keys -H "Authorization: Bearer $(cat data.key)" \
  --data '{"name": "shop page", "rights": ["search"], "indexes": ["goods"]}'
# {"id":"…","indexes":["goods"],"key":"ols_…","name":"shop page","rights":["search"]}
```

- `rights`: `search`, `documents` (put, read and remove them) and `admin` (everything).
- `indexes`: names, or beginnings such as `dev-*`. All of them if left out.
- `expires`: seconds since 1970. Never if left out.

The answer shows the key once; the server keeps only a hash of it. `GET /keys` lists the keys and
`DELETE /keys/<id>` ends one.

Whoever has a key can narrow it without asking the server, for example to the documents of one
customer for an hour. A narrowed key only searches, and ends with the key it was made from. In
Python:

```python
from oleaph_search import literal, narrow_key

narrow_key(key, filter=f"customer = {literal(customer)}", expires=int(time.time()) + 3600)
```

The filter hides documents, but scores still depend on how common a word is in the whole index.
The server speaks plain HTTP: put a proxy that speaks TLS in front of it on an open network.
