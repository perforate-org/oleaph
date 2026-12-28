# PostgreSQL clients

With `--postgres <addr>` a node answers `psql` and PostgreSQL drivers in SQL. The name of the
database is the name of the space, `default` unless given. [Tables](tables.md) describes the
declarations, and [What works in SQL](support/sql.md) lists the statements, functions and types.

## Try it alone

On a network that only you reach, `--postgres-anyone` lets anyone in, by any name, to read and
change everything:

```sh
oleaph run … --postgres 127.0.0.1:5432 --postgres-anyone
psql 'host=127.0.0.1 user=me dbname=default'
```

## Say who may connect

```sh
# Your principal. This makes a key if there is none.
oleaph key ~/me --caller
# You read and write everything. Others only read notes.
oleaph run … --postgres 0.0.0.0:5432 \
  --postgres-writer <principal> --postgres-open notes \
  --postgres-cert cert.pem --postgres-key key.pem

export PGPASSWORD="$(oleaph pass ~/me notes --for 1h)"
psql 'host=db.example user=<principal> dbname=notes sslmode=verify-full sslrootcert=system'
psql 'host=db.example user=public dbname=notes sslmode=verify-full sslrootcert=system'
```

- The password is a **pass**: a text that your key signed, for one database and for a time (an hour
  unless given, seven days at most). The node checks the signature, so there is no table of
  passwords. A connection stays open after its pass expires. Only post-quantum keys are taken.
- The user name is your principal. `public` shows no pass, and may do what `PUBLIC` was granted.
- A `--postgres-writer` reads and writes every space, hidden parts included. Others read the
  spaces that `--postgres-open` names, and see and change what [`GRANT`](queries.md#permissions)
  lets them. If nobody ever granted anything, they see everything and change nothing. What was not
  granted fails with `42501`. Hidden tables and columns are missing from `pg_catalog` too.
- A `--postgres-writer` [grants in SQL](queries.md#granting-in-sql), and may limit it to some rows:
  `GRANT SELECT ON post WHERE owner = current_user TO PUBLIC`. There is no `CREATE POLICY`.
- Passes are taken over TLS or from the same machine only. Use `sslmode=verify-full`: with
  `require` the client hands its pass to whoever answers.
- The node looks at the certificate files every ten seconds, so a renewed one needs no restart. The
  key exchange is post-quantum if the client speaks X25519MLKEM768.

## Transactions

- Every transaction is serializable, whatever `SET TRANSACTION` asks for. One that lost to another
  fails with `40001`: run it again from the start.
- A `READ ONLY` transaction reads one moment, and does not fail because of other writes. If
  permissions change while someone other than a writer has one open, it fails with `40001`.
- A single statement takes no more round trips than it does through the other clients. `SAVEPOINT`
  works.
- Inside a transaction, a duplicate key (`23505`) is reported at `COMMIT`.
- `CREATE TABLE`, `CREATE INDEX` and other declarations can be part of a transaction, and roll back
  with it. On a table with about 60,000 rows or more, send them alone.
- `ALTER TABLE` takes several changes separated by commas, all or none. `ALTER COLUMN` changes a
  type, `NOT NULL` or `DEFAULT`; `USING` takes a plain cast, such as `age::text`. Changing a type,
  or several things in one statement, does not work from about 60,000 rows on.

## Types and functions

- Types: integers, `real`, `double precision`, `numeric`, `text`, `boolean`, `bytea`, `uuid`,
  `jsonb`, dates and times, `interval`, and arrays of these.
- `json` and `jsonb` are one type: the order of keys and extra spaces are lost. The operators
  (`->`, `->>`, `#>`, `@>`, `?` and others) and functions such as `jsonb_set`, `jsonb_agg`,
  `jsonb_each`, `row_to_json` and those of `jsonpath` are there. Such a column cannot be
  `UNIQUE`. In GQL the type is `JSON`, and `n.doc.title` reads inside.
- The common functions on numbers, texts, dates and arrays answer as PostgreSQL does, `random()`
  among them. A row can be a value too: `SELECT p FROM person p`, `row_to_json(p)`,
  `count(DISTINCT p)`.
- Joins of all kinds, window functions with `ROWS`, `RANGE` and `GROUPS` frames, and the usual
  aggregates work. `stddev` and `variance` of integers return `double precision`, not `numeric`.
- `psql`'s `\d`, and ORMs that read `pg_catalog` or `information_schema`, get answers.

## Time

- `now()` and `current_date` answer the time the transaction began, and can be a `DEFAULT`.
- `SET TimeZone = 'Asia/Tokyo'` changes how a connection shows and reads `timestamptz`. What is
  stored stays in UTC. A `CHECK`, and a time written as text in a `DEFAULT`, are always read in
  UTC.
- `AT TIME ZONE`, `timezone(…)` and the third argument of `date_trunc` convert between zones. The
  rules are built in, so all nodes agree.
- An interval does not tell a day from 24 hours. Adding whole days to a `timestamptz` keeps the
  time of day across a change to summer time, as `interval '1 day'` does in PostgreSQL.

## Locks

- `pg_advisory_lock`, `pg_try_advisory_lock`, their `_shared` and `_xact` forms and
  `pg_advisory_unlock` hold across all nodes, so tools such as Flyway and golang-migrate may run
  against any of them.
- A connection whose node dies or is cut off loses its locks 20 seconds later at most. If it is
  still there, it is ended with `57P01`, and a transaction that it began while it held a lock is
  not committed.
- `lock_timeout` bounds the wait. When connections wait for each other in a circle, one of them is
  told `40P01`.
- A statement takes a lock as a column of a query of one row: `SELECT pg_advisory_lock(7)`, not
  `SELECT pg_advisory_lock(id) FROM job`.

## COPY

- `COPY … FROM STDIN` and `COPY … TO STDOUT` take a table, some of its columns or, to read, a query,
  as `text`, `csv` or `binary`. `psql`'s `\copy`, psycopg's `copy` and asyncpg's
  `copy_records_to_table` work.
- All rows that a `COPY` brings are added, or none. The error for a bad row names its line and
  column.
- What a transaction writes to one shard is 64 MiB at most: about 500,000 rows of three short
  columns, or 55,000 of 1 kB. More fails with `54000`: bring the rows by several `COPY`s.
- `WHERE`, `HEADER`, `DELIMITER`, `NULL`, `QUOTE`, `ESCAPE` and the `FORCE_` options are there.
  `ON_ERROR`, `DEFAULT` and encodings other than UTF-8 are not.
- `src` and `dst` of an edge table are given as the primary keys of the rows at the ends.
- Files on the server are not read or written.

## Not supported yet

`LISTEN`, `DECLARE CURSOR`, views, triggers and functions of your own, among others that [What works
in SQL](support/sql.md) lists. (`UNLISTEN` and `CLOSE ALL`, which connection pools send, are
accepted and do nothing.)
