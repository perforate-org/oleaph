# Tables

A label holds whatever is written to it, until a table is declared for it. The declaration then
holds for writes in GQL as well as in SQL.

```sql
CREATE TABLE person (id INTEGER PRIMARY KEY, name TEXT NOT NULL, age SMALLINT DEFAULT 18);
CREATE EDGE TABLE knows (FROM person TO person, since DATE) ON DELETE CASCADE;
ALTER TABLE person ADD COLUMN mail TEXT;
ALTER TABLE person DROP COLUMN mail;
DROP TABLE knows;
```

Statements that declare something run where [changes](queries.md#where-to-ask-from) do. Others go
on reading and writing meanwhile.

## What a table checks

- Values are converted to the type of their column. A value that does not fit, a missing value in a
  `NOT NULL` column, or an edge between the wrong tables fails the statement, and nothing changes.
  The check comes at the end of the statement.
- Properties without a column can still be written. End the declaration with `STRICT` to refuse
  them.
- Nodes and edges that exist already are brought in line: types are converted and defaults filled
  in. If one cannot be, the declaration is undone and no value changes.
- `CHECK (price > 0)` refuses rows for which the condition is false. A row whose missing value
  leaves it unknown passes. The condition may name the columns of its row and constants.
- `DROP TABLE` takes a table away with all of its rows at one moment, however many there are. It is
  refused while an edge, a foreign key or a view needs the table. With `CASCADE` the edges and their
  tables, the foreign keys and the views go too.
- The rows of a large table that was dropped or emptied give their room back little by little, while
  others read and write. So do the entries of an index.
- `DROP COLUMN` removes the declaration, and the values stay as properties.
- `TRUNCATE task` empties a table at one moment, however many rows it has, and `RESTART IDENTITY`
  has its numbers begin anew. `CASCADE` empties those that refer to it too. A vertex that has
  another label besides stays with that one.
- `ALTER TABLE … RENAME TO`, `RENAME COLUMN`, `RENAME CONSTRAINT` and `ALTER INDEX … RENAME TO` change
  a name and no row. GQL knows the table and the column by the new name as well. What a view reads
  keeps its name, unlike in PostgreSQL.
- `DROP TABLE team, person` drops all of them or none, whatever they need of each other. `DROP` of
  indexes, sequences, views and types takes several names too.

## Keys and references

- `PRIMARY KEY` and `UNIQUE` make a unique index, over one column or several, such as
  `UNIQUE (book, nth)`. Rows with a NULL among those columns may repeat.
  With `UNIQUE NULLS NOT DISTINCT (book, nth)`, one NULL is as another and they do not.
- `ALTER TABLE … ADD CONSTRAINT … UNIQUE (…)` and `DROP CONSTRAINT` change constraints later. The
  columns of `ADD PRIMARY KEY` must be `NOT NULL` first.
- `REFERENCES team ON DELETE CASCADE` and `FOREIGN KEY (book, nth) REFERENCES line (book, nth)`
  allow only values that the other table has. `ON DELETE` and `ON UPDATE` take `NO ACTION` (the
  default), `RESTRICT`, `CASCADE`, `SET NULL` and `SET DEFAULT`. The check comes at the end of the
  statement, or of the transaction with `DEFERRABLE INITIALLY DEFERRED`.
- A foreign key gets an index of its own, unless one starts with the same columns. A table or a
  column that others refer to is dropped only with `CASCADE`.
- A node at the end of an edge cannot be deleted, unless the edge table says `ON DELETE CASCADE`.

## Changing a table that is in use

Others read and write a table while it changes. A new constraint still takes as long as it takes to
read the rows that are there, and fails if one does not keep to it. It can be added in two steps:

```sql
ALTER TABLE task ADD CONSTRAINT named CHECK (length(says) > 0) NOT VALID;
ALTER TABLE task VALIDATE CONSTRAINT named;
```

- With `NOT VALID`, a check or a foreign key binds the rows that are written from then on, and those
  that are there are not read.
- `VALIDATE CONSTRAINT` reads them. If one does not keep to it, the statement fails, and the
  constraint goes on to bind only what is written.
- With `USING INDEX`, a unique index that is there becomes a key of its table, as in
  `ALTER TABLE task ADD PRIMARY KEY USING INDEX task_id`. The index takes the name of the key.

## Indexes

`CREATE INDEX ON person (kind, at DESC)` serves equality on its first columns and a range or an
order on the next one, such as `WHERE kind = 1 ORDER BY at DESC LIMIT 10`. On an edge table, an
index that starts with `src` or `dst` keeps the edges of each node in order.

```sql
CREATE UNIQUE INDEX ON person (lower(mail)) WHERE NOT gone;
```

- An index may be of what an expression comes to, and `WHERE` leaves rows out of it. A query reads it
  where it has the same expression, and conditions that no row left out could meet:
  `WHERE lower(mail) = $1 AND NOT gone`. The expressions name the columns of one row and constants.
- An index whose condition names a column goes with that column when it is dropped.
- `EXPLAIN` says which index a query reads ([PostgreSQL clients](postgresql.md#explain)).

`CREATE INDEX ON note USING bm25 (says)` is an index of the words of a text, for
`SELECT id FROM note ORDER BY text_score(says, 'red boat') DESC LIMIT 10`.
`INCLUDE (owner)` after the text has it keep other columns, which speeds up searches by people who may
[see only some rows](queries.md#words-in-texts). An index of values takes `INCLUDE` too, but it
only says so: the other columns take no room there, and a query reads them from the row.

`CREATE INDEX ON note USING gin (tags, doc)` is an index of what is in arrays and `jsonb` documents.
A query reads it for `tags @> '{red,new}'`, `tags && '{red,new}'`, `'red' = ANY (tags)`,
`doc @> '{"state": "open"}'` and `doc ? 'state'` (`?|` and `?&` as well), and for `AND` and `OR` of
these. `jsonb_path_ops` after `doc` leaves out what only `?` needs, so that the index is smaller.
Of a `tsvector`, such an index has the words, and a query reads it for
[`@@`](queries.md#words-as-postgresql-finds-them).

## Computed columns

`total numeric GENERATED ALWAYS AS (price * amount) STORED` is computed whenever its row is written,
by GQL as well. It can have an index, a `CHECK` and `UNIQUE`, and is not written directly. It reads
the other columns of its row, but no column that is computed itself. Added to a table that has rows,
it is filled in for each. A column that it reads is dropped only with `CASCADE`, which drops the
computed one too.

## Numbers and UUIDs

- `SERIAL` and `GENERATED … AS IDENTITY` number the rows that come without a value. No number
  repeats, but writers take them in batches, so there are gaps, and the order need not be that of
  the writes. A `GENERATED ALWAYS` column takes a value only from `COPY` and from
  `INSERT … OVERRIDING SYSTEM VALUE`, as in PostgreSQL, so that a dump can be read back.
- `CREATE SEQUENCE` counts by itself, and `nextval`, `setval`, `currval` and `lastval` work as in
  PostgreSQL. A rollback gives no number back and takes no `setval` back. Others may use numbers
  that they took before for up to a second after a `setval`, a `RESTART` or another
  change of how it counts.
- `ALTER SEQUENCE nr INCREMENT BY 5`, and `ALTER COLUMN id SET INCREMENT BY 5` of an identity
  column, go on from the last number that anyone took. A limit that this number is beyond is
  refused.
- `UUID` takes 16 bytes. As a default, `gen_random_uuid()` (or `uuidv4()`) spreads new rows over
  the shards, which suits the primary key of a table with many writes. `uuidv7()` puts them in
  order of time. In GQL write `CAST('…' AS UUID)`.

## Enumerated types

```sql
CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy');
CREATE TABLE person (id bigserial PRIMARY KEY, mood mood NOT NULL DEFAULT 'ok', past mood[]);
SELECT * FROM person WHERE mood > 'sad' ORDER BY mood;
ALTER TYPE mood ADD VALUE 'fine' BEFORE 'happy';
ALTER TYPE mood RENAME VALUE 'ok' TO 'so-so';
DROP TYPE mood;
```

A column of such a type has one of its labels, and they compare and sort in the order that the type
says. A row keeps the text of its label, which is what GQL reads.

- `ALTER TYPE … ADD VALUE` and `RENAME TO` change no row. `RENAME VALUE` writes the rows that have
  the label anew, and is refused while a condition or a view says the label, or a foreign key names
  the column.
- A type that a condition or a view names keeps its name.
- PostgreSQL takes no label away. Make another type, and have the column read it by its text, as
  Prisma's and Drizzle's migrations do: `ALTER TABLE person ALTER COLUMN mood TYPE mood_new USING
  mood::text::mood_new`. A row with a label that the other lacks has it refused.
- A type with columns of it cannot be dropped, unless the statement says `CASCADE`, which drops the
  columns.
- An index finds one label at once. `<`, `>` and `ORDER BY` go through the rows, as the index has
  the labels in the order of their texts.
- PostgreSQL's clients are told that the values are texts.

## Domains

```sql
CREATE DOMAIN email AS TEXT CHECK (VALUE LIKE '%@%');
CREATE TABLE person (id bigserial PRIMARY KEY, mail email NOT NULL);
ALTER DOMAIN email ADD CONSTRAINT short CHECK (length(VALUE) < 255);
DROP DOMAIN email;
```

A domain is a type with rules of its own. Every value of a column of one keeps to its rules, and so
does what is `CAST` to it. It is kept, compared and sent to clients as the type it is made of.

- `ALTER DOMAIN` adds and drops rules, and sets or drops `NOT NULL` and the default. What is there
  already is held against it: a new rule that some row does not meet is refused.
- A domain can be made of another, and has the rules of both.
- A rule may not go by the time or by who asks, and neither reads a table.
- A domain with columns of it cannot be dropped, unless the statement says `CASCADE`, which drops the
  columns.

## Views

```sql
CREATE VIEW grown AS SELECT id, name FROM person WHERE age >= 18;
CREATE VIEW by_age (age, people) AS SELECT age, count(*) FROM person GROUP BY age;
CREATE OR REPLACE VIEW grown AS SELECT id, name, age FROM person WHERE age >= 20;
DROP VIEW grown;
```

A view keeps no rows: SQL reads its query in its place, together with what the statement asks, so
`SELECT name FROM grown WHERE id = 1` goes by the index of `id`. GQL has no such names: it reads
vertices and edges, which a view has none of. Rows cannot be changed through a view.

- **It means what it meant.** Columns that its tables get later are not in it, not even where it says
  `SELECT *`. What it reads cannot be dropped, nor change its type, unless the statement says
  `CASCADE`, which drops the view.
- **It shows what the reader may see.** A view opens nothing up: whoever reads it needs the
  permissions that the tables ask for. To whoever may not see one of the tables or columns that it
  reads, the view itself is not there.

`CREATE OR REPLACE VIEW` keeps the columns that there are and may add more after them.
Temporary views are not supported.

### Materialized views

```sql
CREATE MATERIALIZED VIEW ages AS SELECT age, count(*) AS people FROM person GROUP BY age;
CREATE INDEX ON ages (people);
REFRESH MATERIALIZED VIEW ages;
DROP MATERIALIZED VIEW ages;
```

A materialized view keeps the rows that its query had when it was asked last: when the view was made,
or by the last `REFRESH`. It is read as a table is, in SQL and in GQL, goes by its own indexes, and
has permissions of its own. Only `REFRESH` changes its rows.

- **`REFRESH` writes what differs.** The query is asked whole, and then only the rows go that it does
  not say any more, and those come that are new. It is one transaction: whoever reads the view
  meanwhile sees it as it was, so `CONCURRENTLY` makes no difference and needs no unique index.
- **`WITH NO DATA` leaves it empty.** It cannot be read before the next `REFRESH`.
- **What it reads stays.** A table, a column or a type that its query needs cannot be dropped, unless
  the statement says `CASCADE`, which drops the view.

It is not refreshed by itself.

## Functions

```sql
CREATE FUNCTION full_name(first TEXT, last TEXT DEFAULT '') RETURNS TEXT
  LANGUAGE sql AS $$ SELECT trim(first || ' ' || last) $$;
SELECT full_name('Ann', 'Lee'), full_name(last => 'Lee', first => 'Ann');
DROP FUNCTION full_name(TEXT, TEXT);
```

A function that is written in SQL is one query. A function is called wherever an expression may be,
and does what its query says. That query is read in the place of the call, together with what the
statement asks: nothing is run row by row, and a statement goes by the same indexes as if it said
the query itself. Functions may have the same name when they take values of other types.

- **It goes by the tables as they are.** What a function reads and calls is looked for when it is
  called. So a table may be dropped that a function reads.
- **It shows what the caller may see.** A function opens nothing up: whoever calls it needs the
  permissions that the tables ask for.
- **What calls it keeps it.** A function that something calls stays. What calls it may be a view, a
  default, a `CHECK`, a computed column, an index or a domain. `DROP FUNCTION … CASCADE` drops that
  too. A domain whose `CHECK` calls it goes on without that `CHECK`.
- **The rows of a table go with it.** A function that gives the rows of a table goes with the table.
  `DROP TABLE` is refused while there is one, and `CASCADE` drops it too. Once the table has another
  column, the query has to give that as well.
- **A new one changes nothing that is there.** A function is refused if a view or a table that is
  there would call it from then on instead of another of the same name.

`CREATE OR REPLACE FUNCTION` changes what it does. Values that are kept, as those of computed columns
and indexes, stay as they were until their rows are written, so an index should call only functions
that are `IMMUTABLE`. Oleaph does not check that they are.

A statement that changes a temporary table may call functions as well. What a default of a temporary
table calls is the function as it was when the table was made, and may not read a table.

A function may give rows, and is then read like a table:

```sql
CREATE FUNCTION older(than INT) RETURNS TABLE (name TEXT, age INT)
  LANGUAGE sql AS $$ SELECT name, age FROM person WHERE age > than $$;
SELECT o.name FROM older(30) AS o ORDER BY o.age;
```

`RETURNS SETOF person` gives rows like those of a table, and `RETURNS SETOF INT` one value a row. A
condition on what is read from a function is a condition on the tables that the function reads.

A function may also be written as steps, in PL/pgSQL:

```sql
CREATE FUNCTION share(part INT, whole INT) RETURNS TEXT LANGUAGE plpgsql AS $$
DECLARE
  percent INT;
BEGIN
  IF whole = 0 THEN
    RAISE EXCEPTION 'nothing has no parts' USING HINT = 'Say a whole that is not 0.';
  END IF;
  percent := 100 * part / whole;
  RETURN percent || '%';
END $$;
SELECT share(1, 4);
```

A function in PL/pgSQL gives what its steps come to, one after another. They are read as one query
too, so a call of such a function costs no more than what it reads. What one raises fails the
statement, with the message that it says. Names are looked for when the function is declared, so
one that reads a table that is not there is refused at once. Where a variable and a column of a
query have the same name, the column is meant.

Steps may declare variables and give them values, choose by `IF` and `CASE`, read a row with
`SELECT … INTO`, and end with `RETURN` or `RAISE EXCEPTION`. Only the functions of
[triggers `AFTER` a statement](#triggers) may write.

A variable may be a whole row: a `RECORD` has the columns of whatever row it is given last, and one
of the type `person` or `person%ROWTYPE` those of the table `person`. `person.age%TYPE` is the type
of a column.

With `INTO STRICT` the query has to give one row, and `ASSERT` fails where its condition is not
true. `PERFORM` computes what a query gives for all of its rows, and keeps none of it.

```sql
CREATE FUNCTION greeting(which INT) RETURNS TEXT LANGUAGE plpgsql AS $$
DECLARE
  who person;
BEGIN
  SELECT * INTO STRICT who FROM person WHERE id = which;
  ASSERT who.name IS NOT NULL, 'nobody knows the name';
  who.name := upper(who.name);
  RETURN 'Hello ' || who.name;
END $$;
SELECT greeting(1);
```

Where a step between `BEGIN` and `EXCEPTION` fails, the first `WHEN` that names the error says what
to do instead. Variables keep what they had by then. The error says what it is by `SQLSTATE`,
`SQLERRM` and `GET STACKED DIAGNOSTICS`, and `RAISE` alone raises it again:

```sql
CREATE FUNCTION number(said TEXT) RETURNS INT LANGUAGE plpgsql AS $$
BEGIN
  RETURN said::int;
EXCEPTION
  WHEN invalid_text_representation THEN
    RETURN NULL;
  WHEN others THEN
    RAISE EXCEPTION 'no number: %', SQLERRM;
END $$;
SELECT number('12'), number('twelve');
```

An error of what a query computes for the rows of a table is not caught yet: it fails the
statement. A block with `EXCEPTION` cannot write to tables yet. `GET DIAGNOSTICS n = ROW_COUNT`
gives the number of rows of the last query.

The steps of a loop are taken again and again: those of `LOOP` until one of them says `EXIT`, those
of `WHILE` as long as its condition is true, and those of `FOR` and `FOREACH` for each number, row or
entry of an array.

```sql
CREATE FUNCTION path(start INT) RETURNS TEXT LANGUAGE plpgsql AS $$
DECLARE
  said TEXT := '';
  who RECORD;
BEGIN
  FOR who IN SELECT name FROM person WHERE id >= start ORDER BY id LOOP
    CONTINUE WHEN who.name IS NULL;
    said := said || '/' || who.name;
  END LOOP;
  RETURN said;
END $$;
SELECT path(1);
```

`a[2] := 5` changes an entry of an array or a field of a document, and `who.age := 5` a column of a
row. An array that only grows in a loop is not copied in each turn.

A loop may go through the rows of a query, and ask others in each of its turns. One that only
computes asks the graph nothing. One that asks does so once in each turn for all rows that the
function is called for, so a single query that gives the same answer is faster. A statement is
refused once its loops have taken ten million turns.

A function in PL/pgSQL may give rows too. `RETURN QUERY` gives the rows of a query and `RETURN NEXT`
one row, each after those that the function gave before. The function goes on after them, and
`RETURN` alone ends it:

```sql
CREATE FUNCTION around(age_of INT) RETURNS TABLE (name TEXT, off INT) LANGUAGE plpgsql AS $$
DECLARE
  who RECORD;
BEGIN
  RETURN QUERY SELECT p.name, 0 FROM person AS p WHERE p.age = age_of;
  FOR who IN SELECT p.name, p.age FROM person AS p WHERE p.age <> age_of ORDER BY p.age LOOP
    name := who.name;
    off := who.age - age_of;
    RETURN NEXT;
  END LOOP;
END $$;
SELECT * FROM around(30);
```

What a query gives outside of loops is read as the rows are asked for. What is given in a loop is
kept until the loop ends. Where the function raises an error, it gives no row before that.

Functions in other languages, `OUT` parameters and procedures are not supported.

## Triggers

```sql
CREATE TABLE post (id INT PRIMARY KEY, title TEXT, changed TIMESTAMPTZ);
CREATE FUNCTION touch() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF trim(NEW.title) = '' THEN
    RAISE EXCEPTION 'a post needs a title';
  END IF;
  NEW.changed := now();
  RETURN NEW;
END $$;
CREATE TRIGGER touch BEFORE INSERT OR UPDATE ON post
  FOR EACH ROW EXECUTE FUNCTION touch();
```

A trigger sees each row before it is written, and what it makes of the row is what is written.
Nothing is done to a row of which one returns `NULL`. The triggers of a table see it in the order of
their names, each as the one before left it. Whether a row is there already goes by what the
triggers make of the new one. `ON CONFLICT` looks for that, and `excluded` has it.

What the triggers of a table do is worked out as rows are written, as defaults and computed columns
are, so a trigger costs no more trips to the graph. Triggers see what GQL writes too, and the
rows that a foreign key has go or change with others.

- **They go by what there is.** A trigger is read again as rows are written, by the function and the
  columns that are there by then. Once one of them has another name or is gone, writing rows is
  refused until the function says so too.
- **They tell nothing that is hidden.** Someone may write a row of which a trigger reads more than they
  may see. It is written as the trigger has it, but `RETURNING` is refused then.
- **They do not see what is done to a table at once.** That is `TRUNCATE`, `DROP TABLE` and
  `ALTER TABLE`. Programs that change the graph without a query do not meet triggers either.
- **The rows of `INSERT … ON CONFLICT` in GQL are looked for first.** There the triggers see a row
  once it is known to be new.

`WHEN (…)`, `UPDATE OF …`, arguments and `TG_OP` and its like work as in PostgreSQL. The functions of
triggers `BEFORE … FOR EACH ROW` do nothing but work out the row: one that asks or changes tables, or
draws a number or a UUID, is refused.

Those of triggers `AFTER` may ask and change tables:

```sql
CREATE TABLE topic (id INT PRIMARY KEY, replies INT DEFAULT 0);
CREATE TABLE reply (id INT PRIMARY KEY, topic INT REFERENCES topic (id));
CREATE FUNCTION count_replies() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  UPDATE topic SET replies = replies + made.n
    FROM (SELECT topic, count(*) AS n FROM added GROUP BY topic) AS made
    WHERE id = made.topic;
  RETURN NULL;
END $$;
CREATE TRIGGER count_replies AFTER INSERT ON reply
  REFERENCING NEW TABLE AS added
  FOR EACH STATEMENT EXECUTE FUNCTION count_replies();
```

A trigger `AFTER` a statement is called once all of its rows are written, for each of them or, with
`FOR EACH STATEMENT`, once. `REFERENCING` names tables of all the rows as they were and as they are.
One call for all of the rows asks the graph once, and a call for each row asks it for each.

- **They are part of the statement.** Where a trigger fails, nothing of the statement is done.
  `RETURNING` has the rows as the statement wrote them.
- **Triggers may have others called.** What one writes has the triggers of that table called in turn,
  before its next statement. Triggers that have one another called without an end are stopped.
- **Loops go row by row.** What a trigger does in a loop is done for one row after another, if it
  writes anything.
- **They may do what whoever wrote the rows may do.** A trigger does what it does for whoever wrote
  the rows, who has to be allowed that as well.

`INSTEAD OF`, `BEFORE … FOR EACH STATEMENT`, `CREATE CONSTRAINT TRIGGER` and triggers on `TRUNCATE`
are not supported.

## Schemas

```sql
CREATE SCHEMA shop;
CREATE TABLE shop.item (id INT PRIMARY KEY, name TEXT);
SELECT name FROM shop.item;
```

- Tables, views, sequences and types can be in a schema of their own. What does not say one is in
  `public`. An index and a constraint are where their table is.
- `SET search_path TO shop, public` says where names are looked for that do not say their schema:
  in each in turn. What is made without saying one goes into the first that is there.
- `ALTER TABLE shop.item SET SCHEMA public` moves a table, and `ALTER SCHEMA shop RENAME TO store`
  renames all that is in it. Both are refused while a view reads what would get another name.
- `DROP SCHEMA` needs an empty one. `CASCADE` drops what is in it, and the rows of its tables.
- In GQL the label of such a table is its whole name: ``MATCH (i:`shop.item`) RETURN i.name``.
- Who may read a table is granted by the table. There are no rights to a schema.

## Comments

`COMMENT ON TABLE person IS 'who signed up'` says something of a table, a column, a constraint, an
index, a sequence or a view, and `IS NULL` takes it back. `\d+`, `obj_description` and `pg_description`
show it to those who may see what it is on.

## Columns inside the edge

`met_at TIMESTAMP STORAGE INLINE` keeps a column in the edge itself. Walking the edge from either
end then reads the value without another lookup, and it takes less space. Types of fixed width
qualify (numbers, booleans, dates and times), up to 8 bytes for each edge table. On a node table,
`STORAGE INLINE` packs the values of a column side by side, which speeds up aggregates over it. It also
speeds up conditions that compare the column with a value and have no index, such as
`WHERE n.age >= 30 AND n.age < 40`, as long as the whole graph is on one shard.

A `TIMESTAMP` takes 8 bytes between the years 1677 and 2262. Values outside are kept apart, as are
those of a second edge that has the same ends and the same value.

## Insert or update

```sql
INSERT INTO person (id, name) VALUES (1, 'Ann'), (2, 'Bob') ON CONFLICT DO NOTHING;
INSERT INTO person (id, name) VALUES (1, 'Anna')
  ON CONFLICT (id) DO UPDATE SET name = excluded.name WHERE person.age < 30 RETURNING *;
```

Rows written at the same time neither repeat nor fail. The key may be one of an index, `ON CONFLICT
(lower(mail)) WHERE NOT gone`, or go by its name, `ON CONFLICT ON CONSTRAINT person_pkey`. A row
with a NULL in the key is taken for a new one, and fails where the index is `NULLS NOT DISTINCT` and
has such a row already. GQL has the same for columns, with the expression that was inserted in place
of `excluded`:

```gql
FOR p IN $people INSERT (n:person {id: p.id, name: p.name})
  ON CONFLICT (id) DO UPDATE SET n.name = p.name
```

`MERGE` does one thing or another with the rows of a table, by whether another has some for them.
The first `WHEN` that is so of a row is what is done to it. It fails where two rows would change the
same one:

```sql
MERGE INTO stock s USING delivery d ON s.item = d.item
  WHEN MATCHED AND s.count + d.count = 0 THEN DELETE
  WHEN MATCHED THEN UPDATE SET count = s.count + d.count
  WHEN NOT MATCHED THEN INSERT (item, count) VALUES (d.item, d.count)
  WHEN NOT MATCHED BY SOURCE THEN DO NOTHING
  RETURNING merge_action(), s.item, s.count;
```

`RETURNING` gives back the rows as the change leaves them, and `DELETE` as they were. A subquery in
it reads the tables as they were before the statement.

```sql
UPDATE person SET age = age + 1 WHERE id = 1
  RETURNING age, (SELECT p.age FROM person p WHERE p.id = person.id) AS before;
```

The outermost `WITH` may hold `INSERT`, `UPDATE`, `DELETE` and `MERGE`. Each reads the data as it
was before the whole statement, and learns of the others' changes only from the rows they return.

```sql
WITH gone AS (DELETE FROM task WHERE done RETURNING *)
INSERT INTO archive SELECT * FROM gone;
```

## Ids

Every row has an id that the database gave it: `_id` in SQL and `ELEMENT_ID` in GQL. It cannot be
changed, and no column can be named `_id`.

| | The table declares a column `id` | It does not |
| --- | --- | --- |
| `id` in SQL | that column | the database's id |
| `_id` in SQL | the database's id | the database's id |
| `p.id` in GQL | that column | the property `id`, if there is one |
| `ELEMENT_ID(p)` in GQL | the database's id | the database's id |

- `src` and `dst` of an edge table read the primary key of the table at that end, as `INSERT` takes
  it: `person.email = knows.src` where `email` is the key. They read the database's id if the table
  has no primary key, or if the end may be of several tables. `_src` and `_dst` always read the
  database's ids.
- For a node label that no table declares, `id` in SQL reads the same property as `p.id` in GQL.
