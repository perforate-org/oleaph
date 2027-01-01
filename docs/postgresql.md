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
- After `BEGIN`, a duplicate key (`23505`) is reported by the statement that adds it, so a client
  can go back to a savepoint and go on. Several statements sent together without `BEGIN` hear of it
  after the last one. What another transaction added since `BEGIN` is reported at `COMMIT`.
- `CREATE TABLE`, `CREATE INDEX` and other declarations can be part of a transaction, and roll back
  with it. On a table with about 60,000 rows or more, send them alone.
- `ALTER TABLE` takes several changes separated by commas, all or none. `ALTER COLUMN` changes a
  type, `NOT NULL` or `DEFAULT`, and `USING` works its values out of the row, as in `USING age * 2`.
  Changing a type, or several things in one statement, does not work from about 60,000 rows on.

## Types and functions

- Types: integers, `real`, `double precision`, `numeric`, `text`, `boolean`, `bytea`, `uuid`,
  `inet`, `cidr`, `jsonb`, dates and times, `interval`, and arrays of these.
- `json` and `jsonb` are one type: the order of keys and extra spaces are lost. The operators
  (`->`, `->>`, `#>`, `@>`, `?` and others) and functions such as `jsonb_set`, `jsonb_agg`,
  `jsonb_each`, `row_to_json` and those of `jsonpath` are there. Such a column cannot be
  `UNIQUE`. In GQL the type is `JSON`, and `n.doc.title` reads inside.
- The common functions on numbers, texts, dates and arrays answer as PostgreSQL does, `random()`
  among them. A row can be a value too: `SELECT p FROM person p`, `row_to_json(p)`,
  `count(DISTINCT p)`.
- Joins of all kinds, window functions with `ROWS`, `RANGE` and `GROUPS` frames, and the usual
  aggregates work. `stddev` and `variance` of integers return `double precision`, not `numeric`.
- `data['size']` reads inside a `jsonb` column as `data->'size'` does, and can be assigned to.
- Tables can be in [schemas](tables.md#schemas), which `search_path` names. `"$user"` in it stands for
  none, and a prepared statement keeps the one that it was prepared by.
- `psql`'s `\d`, and ORMs that read `pg_catalog` or `information_schema`, get answers. A statement may
  read these beside your own tables, and call their functions there, such as `'t'::regclass` or
  `current_setting`, with values that are the same for every row. `pg_stat_activity` has one row,
  that of your own connection.

## Errors

An error has the code of PostgreSQL's, and where a row broke a rule, its message says which: the
schema, table, column and constraint are in the fields that drivers and ORMs read. The detail of a
duplicate is `Key (mail)=(a@b.example) already exists.`, that of a reference names the key that is
not there or is still referenced, and that of `NOT NULL` or a `CHECK` is the whole row. Who may not
see all of a table is not told of it.

A `DROP` or `TRUNCATE` that something is in the way of names all of that in the detail, and what to
do about it in the hint. With `CASCADE`, a notice names what went too, and `IF EXISTS` and
`IF NOT EXISTS` have a notice say what was skipped. The words are those of PostgreSQL.

A statement that is wrong in itself, such as one that names a column that is not there, is refused
with the place of that, which `psql` shows by a `^` and editors go to.

## EXPLAIN

```text
default=> EXPLAIN SELECT name FROM person WHERE city = 3 ORDER BY age LIMIT 10;
 Limit
   Limit: 10
   ->  Sort
         Sort Key: person.age
         ->  Index Scan using person_city on person
               Index Cond: (city = 3)
               Filter: (person.city = 3)
```

- The tree has PostgreSQL's names for what is alike: `Seq Scan` reads all of a table, `Index Scan`
  some of it, and `Edge Scan` goes from a node along its edges. `Count Scan` and `Edge Count Scan`
  look up how many there are and read none. There are no costs, as none are guessed.
- `EXPLAIN ANALYZE` runs the statement, changes included, and says how many rows came and how long it
  took as a whole. `FORMAT JSON` gives the same as a document.

## Time

- `now()` and `current_date` answer the time the transaction began, and can be a `DEFAULT`, of a
  column that is added to rows as well.
- `CURRENT_USER` can be a `DEFAULT` too. What the other clients write has NULL there, as they do not
  say who asks.
- `SET TimeZone = 'Asia/Tokyo'` changes how a connection shows and reads `timestamptz`. What is
  stored stays in UTC. A `CHECK`, and a time written as text in a `DEFAULT`, are always read in
  UTC.
- `AT TIME ZONE`, `timezone(…)` and the third argument of `date_trunc` convert between zones. The
  rules are built in, so all nodes agree.
- An interval does not tell a day from 24 hours. Adding whole days to a `timestamptz` keeps the
  time of day across a change to summer time, as `interval '1 day'` does in PostgreSQL.

## Settings

- `SET LOCAL` and `set_config(…, true)` last until the transaction ends, and `SET` is undone with
  the transaction or the savepoint that is rolled back. `RESET` goes back to what the client asked
  for as it connected.
- A name with a dot, as in `app.user`, is for the client to set and to read with
  `current_setting`. Another name that PostgreSQL does not have fails with `42704`.
- `statement_timeout` stops a statement that runs longer with `57014`, as Ctrl-C in `psql` does, and
  nothing of it is changed. One that is busy with many rows stops once it is through with them. A
  `CREATE` or `ALTER` outside of a transaction goes on to its end. The time of a `COPY` includes
  that in which the client sends its rows.
- `idle_session_timeout` ends a connection whose client asks for nothing with `57P05`,
  `idle_in_transaction_session_timeout` one that leaves a transaction open with `25P03`, and
  `transaction_timeout` one whose transaction takes longer with `25P04`. What the transaction did
  is undone, and the locks of the connection are free.
- The settings by which PostgreSQL plans and logs, such as `work_mem`, are taken with a notice that
  they change nothing.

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
- A column that is worked out from others (`GENERATED ALWAYS AS (…)`) is neither sent nor taken.
- Files on the server are not read or written.

## pg_dump

- `pg_dump` writes a database out, and `psql -f` brings the file back, into Oleaph DB or into
  PostgreSQL. What `pg_dump` of PostgreSQL wrote can be brought here if its tables use nothing that
  is missing. `-t`, `-T`, `--schema-only`, `--data-only`, `--inserts` and `--clean` work; `-Fd -j`
  and `pg_dumpall` do not.
- An edge table is written as a table with the columns `src` and `dst` and two foreign keys, which
  is what it becomes where the file is read. To keep the edges, declare the tables first and bring
  a file that `--data-only` wrote.
- Everyone's tables belong to whoever asks, so `ALTER … OWNER TO` takes that name alone. Write
  with `--no-owner` to read the file as someone else.

## Temporary tables

`CREATE TEMP TABLE` makes a table that only this connection sees. It is in the memory of the node
that the connection is to, and gone when that ends. Nothing of it is written to disk or sent to
other nodes, so it suits what a bulk load is sorted out in:

```sql
CREATE TEMP TABLE loaded (LIKE person) ON COMMIT DELETE ROWS;
BEGIN;
COPY loaded FROM STDIN;
INSERT INTO person SELECT * FROM loaded ON CONFLICT (id) DO UPDATE SET name = excluded.name;
COMMIT;
```

- Keys, indexes, `CHECK`, `DEFAULT`, `SERIAL`, `ALTER TABLE`, `COPY` and savepoints work as in other
  tables, and `REFERENCES` between temporary ones.
- A name means the temporary table before any other of that name. `pg_temp.loaded` means only the
  temporary one, and `public.loaded` only the other.
- One statement may read both kinds of tables. It changes only one kind: `TRUNCATE`, `DROP TABLE`
  or a `WITH` that would change both fails with `0A000`.
- A statement that reads a temporary table together with others reads all rows of the temporary one,
  up to about a million.
- The system tables do not list them, so `\d` does not either.

## Cursors

`DECLARE`, `FETCH`, `MOVE` and `CLOSE` work, with `SCROLL` and `WITH HOLD`, and so do the named
cursors of psycopg. All rows are read when the cursor is declared, and
[count as memory](protection.md#memory-for-requests) until it is closed. `BINARY` ones are refused.

## LISTEN and NOTIFY

- `LISTEN`, `UNLISTEN`, `NOTIFY` and `pg_notify()` work across nodes: whoever listens at one hears
  what is said at another. A notice is sent once its transaction is committed, and those of a
  transaction that goes back, or back to a savepoint, never are.
- A notice is told at most once and kept nowhere. PostgreSQL loses none while a client is connected;
  here one is lost when the connection between two nodes breaks, or when 4,096 wait for a node. Use
  it to wake whoever then reads a table, and have them look there now and then by themselves.
- What one connection says is heard in the order in which it was committed. What two say at the same
  time may be heard in either order.
- Every node of the cluster is sent every notice, whether or not anyone listens there.
- A client that leaves 32 MiB of notices unread is disconnected.
- Only those can listen or notify to whom the whole space is open: nobody who was granted a part of
  it.

On a space of kind `bft`, a single node is not to be believed, so the members of its shard tell the
others. That changes three things:

- A notice is part of its transaction. `NOTIFY` by itself is one too, and takes as long as a write.
  The notices of one transaction come to at most 1 MiB, or the transaction fails.
- Everyone hears the notices of all connections, not just of one, in the same order: the one in
  which their transactions were committed.
- A node passes a notice on once `f + 1` members tell the same, one more than may lie. So a member
  that lies cannot make up a notice. It can have one lost, as a broken connection can.

## Not supported yet

Triggers and functions in PL/pgSQL, among others that [What works in SQL](support/sql.md) lists.
