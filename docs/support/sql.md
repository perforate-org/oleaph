# What works in SQL

What of PostgreSQL's SQL works for a [PostgreSQL client](../postgresql.md). [Tables](../tables.md)
tells how declarations behave, and where they differ from PostgreSQL.

A test runs every example of this page on its own, after these statements, on a simulated cluster
of three nodes. So the page stays true: what it says works must not fail, and what it says does not
must be refused. Nothing that is missing is ignored, unless a line says so.

```sql
CREATE TABLE team (id INT PRIMARY KEY, name TEXT NOT NULL);
CREATE TABLE person (
  id INT PRIMARY KEY, name TEXT NOT NULL, age INT, mail TEXT UNIQUE,
  team INT REFERENCES team, tags TEXT[], doc JSONB
);
CREATE EDGE TABLE knows (FROM person TO person, since DATE);
INSERT INTO team VALUES (1, 'Math'), (2, 'Art');
INSERT INTO person VALUES
  (1, 'Ada', 36, 'ada@example.org', 1, '{math,horses}', '{"home": {"city": "London"}}'),
  (2, 'Bo', 28, NULL, 2, NULL, NULL),
  (3, 'Cy', NULL, NULL, NULL, NULL, NULL);
INSERT INTO knows (src, dst, since) VALUES (1, 2, DATE '2020-01-01');
```

## Queries

| Feature | Works | Example |
| --- | --- | --- |
| Columns, expressions and aliases | yes | `SELECT name AS who, age + 1 FROM person` |
| `WHERE`, `ORDER BY`, `LIMIT` and `OFFSET` | yes | `SELECT name FROM person WHERE age > 30 ORDER BY age DESC NULLS LAST LIMIT 10 OFFSET 0` |
| `FETCH FIRST` | yes | `SELECT name FROM person ORDER BY id FETCH FIRST 1 ROW ONLY` |
| `FETCH … WITH TIES` | yes | `SELECT name FROM person ORDER BY age FETCH FIRST 1 ROW WITH TIES` |
| `SELECT DISTINCT` | yes | `SELECT DISTINCT team FROM person` |
| `DISTINCT ON` | yes | `SELECT DISTINCT ON (team) team, name FROM person ORDER BY team, age` |
| `JOIN`, `LEFT JOIN`, `RIGHT JOIN` and `FULL JOIN` | yes | `SELECT p.name, t.name FROM person p JOIN team t ON t.id = p.team` `SELECT p.name, t.name FROM person p LEFT JOIN team t ON t.id = p.team` `SELECT p.name, t.name FROM person p RIGHT JOIN team t ON t.id = p.team` `SELECT p.name, t.name FROM person p FULL JOIN team t ON t.id = p.team` |
| `CROSS JOIN`, and tables after a comma | yes | `SELECT p.name, t.name FROM person p CROSS JOIN team t` `SELECT p.name, t.name FROM person p, team t WHERE t.id = p.team` |
| `USING` and `NATURAL JOIN` | yes | `SELECT id FROM person JOIN team USING (id)` `SELECT id FROM person NATURAL JOIN team` |
| `LATERAL` | yes | `SELECT t.name, p.name FROM team t, LATERAL (SELECT name FROM person WHERE team = t.id ORDER BY age LIMIT 1) p` |
| Subqueries in `FROM` | yes | `SELECT n FROM (SELECT count(*) AS n FROM person) c` |
| Scalar subqueries, `EXISTS`, `IN`, `ANY` and `ALL` | yes | `SELECT (SELECT max(age) FROM person)` `SELECT name FROM team t WHERE EXISTS (SELECT 1 FROM person p WHERE p.team = t.id)` `SELECT name FROM team WHERE id IN (SELECT team FROM person)` `SELECT name FROM person WHERE age >= ALL (SELECT age FROM person WHERE age IS NOT NULL)` |
| `GROUP BY` and `HAVING` | yes | `SELECT team, count(*) FROM person GROUP BY team HAVING count(*) > 0` |
| `GROUP BY` a position or an alias | yes | `SELECT team AS t, count(*) FROM person GROUP BY 1` `SELECT team AS t, count(*) FROM person GROUP BY t` |
| `GROUPING SETS`, `ROLLUP` and `CUBE` | yes | `SELECT team, count(*) FROM person GROUP BY ROLLUP (team)` `SELECT team, count(*) FROM person GROUP BY GROUPING SETS ((team), ())` |
| `UNION`, `INTERSECT` and `EXCEPT`, with `ALL` | yes | `SELECT name FROM person UNION SELECT name FROM team` `SELECT name FROM person UNION ALL SELECT name FROM team` `SELECT id FROM person INTERSECT SELECT id FROM team` `SELECT id FROM person EXCEPT ALL SELECT id FROM team` |
| `WITH` | yes | `WITH old AS (SELECT * FROM person WHERE age > 30) SELECT count(*) FROM old` |
| `WITH RECURSIVE` | yes | `WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5) SELECT sum(i) FROM n` |
| `VALUES` as a query and as a table | yes | `VALUES (1, 'a'), (2, 'b')` `SELECT x FROM (VALUES (1), (2)) v (x)` |
| Rows from a function | yes | `SELECT i FROM generate_series(1, 3) AS i` `SELECT tag FROM person, unnest(tags) AS tag` |
| `WITH ORDINALITY` | yes | `SELECT x, n FROM unnest(ARRAY['a', 'b']) WITH ORDINALITY AS u (x, n)` |
| `TABLESAMPLE` | yes | `SELECT * FROM person TABLESAMPLE BERNOULLI (100)` |
| `FOR UPDATE` and `FOR SHARE`, which lock nothing | yes | `SELECT * FROM person WHERE id = 1 FOR UPDATE` `SELECT * FROM person WHERE id = 1 FOR SHARE` |
| `FOR UPDATE SKIP LOCKED` and `NOWAIT`, which lock and skip nothing | yes | `SELECT * FROM person WHERE id = 1 FOR UPDATE SKIP LOCKED` `SELECT * FROM person WHERE id = 1 FOR UPDATE NOWAIT` |
| `SELECT INTO` | yes | `SELECT * INTO copied FROM person` |
| Whole rows as values | yes | `SELECT p FROM person p` `SELECT row_to_json(p) FROM person p` |
| `TABLE` | yes | `TABLE person` |

Transactions are serializable, so a read needs no lock to stay true until `COMMIT`. If another
transaction changes the row first, this one fails with `40001`, to be run again. A queue that relies
on `SKIP LOCKED` still hands each job out once, but its workers get in each other's way.

## Expressions

| Feature | Works | Example |
| --- | --- | --- |
| Arithmetic | yes | `SELECT 7 / 2, 7 % 2, 2 ^ 10, -age FROM person` |
| Bit operators | yes | `SELECT 5 & 3, 5 \| 3, 5 # 3, ~5, 1 << 4` |
| Comparison, `BETWEEN` and `IS DISTINCT FROM` | yes | `SELECT age BETWEEN 1 AND 40, age IS DISTINCT FROM 3 FROM person` |
| `IN` a list | yes | `SELECT name FROM person WHERE id IN (1, 2)` |
| `LIKE` and `ILIKE` | yes | `SELECT name FROM person WHERE name LIKE 'A%'` `SELECT name FROM person WHERE name ILIKE 'a%'` `SELECT name FROM person WHERE name LIKE 'a!%' ESCAPE '!'` `SELECT name FROM person WHERE name LIKE 'a%' ESCAPE ''` |
| `SIMILAR TO` | yes | `SELECT 'abc' SIMILAR TO 'a(b\|c)+'` |
| Regular expressions | yes | `SELECT 'abc' ~ '^a', 'ABC' ~* '^a', 'abc' !~ 'x'` |
| `CASE`, `COALESCE`, `NULLIF`, `GREATEST` and `LEAST` | yes | `SELECT CASE WHEN age > 30 THEN 'old' ELSE 'young' END FROM person` `SELECT coalesce(age, 0), nullif(age, 36), greatest(1, 2), least(1, 2) FROM person` |
| `CAST` and `::` | yes | `SELECT CAST('1' AS INT), '2.5'::numeric, age::text FROM person` |
| `IS TRUE`, `IS UNKNOWN` | yes | `SELECT (age > 3) IS TRUE, (age > 3) IS UNKNOWN FROM person` |
| Joining texts | yes | `SELECT name \|\| '!' FROM person` |
| Rows as values | yes | `SELECT ROW(1, 'a')` `SELECT (1, 2) < (1, 3)` |
| Row comparison for paging | yes | `SELECT id FROM person WHERE (age, id) > (30, 1) ORDER BY age, id LIMIT 10` |
| Arrays: making, indexing, slicing | yes | `SELECT ARRAY[1, 2, 3], tags[1], tags[1:2] FROM person` |
| Arrays: `ANY`, `ALL`, `@>`, `&&` | yes | `SELECT name FROM person WHERE 'math' = ANY (tags)` `SELECT tags @> ARRAY['math'], tags && ARRAY['x'] FROM person` |
| Arrays of a query | yes | `SELECT ARRAY(SELECT id FROM person ORDER BY id)` |
| Arrays of several dimensions | yes | `SELECT ARRAY[[1, 2], [3, 4]]` |
| `COLLATE` | yes | `SELECT name FROM person ORDER BY name COLLATE "C"` |
| A named collation | no | `SELECT name FROM person ORDER BY name COLLATE "ja-JP-x-icu"` |
| `OVERLAPS` | yes | `SELECT (DATE '2026-01-01', DATE '2026-02-01') OVERLAPS (DATE '2026-01-15', DATE '2026-03-01')` |

## Aggregates and windows

| Feature | Works | Example |
| --- | --- | --- |
| `count`, `sum`, `avg`, `min` and `max` | yes | `SELECT count(*), count(DISTINCT team), sum(age), avg(age), min(age), max(age) FROM person` |
| `array_agg` and `string_agg`, with `ORDER BY` | yes | `SELECT array_agg(name ORDER BY id) FROM person` `SELECT string_agg(name, ', ' ORDER BY id) FROM person` |
| `json_agg` and `jsonb_object_agg` | yes | `SELECT json_agg(name), jsonb_object_agg(name, age) FROM person` |
| `bool_and`, `bool_or`, `bit_and`, `bit_or` | yes | `SELECT bool_and(age > 1), bool_or(age > 1), bit_and(age), bit_or(age) FROM person` |
| `stddev` and `variance` | yes | `SELECT stddev(age), stddev_pop(age), variance(age), var_pop(age) FROM person` |
| `corr`, `covar_pop`, `regr_slope` | yes | `SELECT corr(age, id) FROM person` `SELECT covar_pop(age, id) FROM person` `SELECT regr_slope(age, id) FROM person` |
| `percentile_cont` and `percentile_disc` | yes | `SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY age) FROM person` `SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY age) FROM person` |
| `mode` | yes | `SELECT mode() WITHIN GROUP (ORDER BY team) FROM person` |
| `FILTER` | yes | `SELECT count(*) FILTER (WHERE age > 30) FROM person` |
| `row_number`, `rank`, `dense_rank`, `ntile`, `percent_rank`, `cume_dist` | yes | `SELECT row_number() OVER (ORDER BY id), rank() OVER (ORDER BY team), dense_rank() OVER (ORDER BY team), ntile(2) OVER (ORDER BY id), percent_rank() OVER (ORDER BY id), cume_dist() OVER (ORDER BY id) FROM person` |
| `lag`, `lead`, `first_value`, `last_value`, `nth_value` | yes | `SELECT lag(age) OVER (ORDER BY id), lead(age, 1, 0) OVER (ORDER BY id), first_value(age) OVER (ORDER BY id), last_value(age) OVER (ORDER BY id), nth_value(age, 2) OVER (ORDER BY id) FROM person` |
| Aggregates over a window | yes | `SELECT name, avg(age) OVER (PARTITION BY team) FROM person` |
| `ROWS`, `RANGE` and `GROUPS` frames | yes | `SELECT sum(age) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM person` `SELECT sum(age) OVER (ORDER BY id RANGE BETWEEN 1 PRECEDING AND CURRENT ROW) FROM person` `SELECT sum(age) OVER (ORDER BY id GROUPS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM person` |
| `EXCLUDE` in a frame | yes | `SELECT sum(age) OVER (ORDER BY id ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE CURRENT ROW) FROM person` |
| `WINDOW` | yes | `SELECT sum(age) OVER w FROM person WINDOW w AS (ORDER BY id)` |

## Functions

| Feature | Works | Example |
| --- | --- | --- |
| Numbers: `abs`, `round`, `ceil`, `floor`, `trunc`, `mod`, `power`, `sqrt`, `ln`, `log`, `exp`, `sign` | yes | `SELECT abs(-1), round(2.55, 1), ceil(1.2), floor(1.8), trunc(1.29, 1), mod(7, 2), power(2, 3), sqrt(9), ln(2.0), log(100), exp(1.0), sign(-3)` |
| Numbers: `sin`, `atan2`, `degrees`, `pi` | yes | `SELECT sin(1), atan2(1, 2), degrees(1), pi()` |
| `random` | yes | `SELECT random()` |
| `setseed` | no | `SELECT setseed(0.5)` |
| `random` between two whole numbers that are written out | yes | `SELECT random(1, 6)` |
| `random` between others | no | `SELECT random(0.5, 2.5)` |
| `width_bucket` | yes | `SELECT width_bucket(5.3, 0, 10, 5)` |
| `gcd`, `lcm`, `factorial` | yes | `SELECT gcd(12, 18)` `SELECT lcm(4, 6)` `SELECT factorial(5)` |
| Texts: `length`, `upper`, `lower`, `trim`, `substring`, `left`, `right`, `lpad`, `rpad`, `replace`, `position`, `strpos`, `reverse`, `repeat` | yes | `SELECT length('ab'), upper('a'), lower('A'), trim(' a '), substring('abc' FROM 2 FOR 1), left('abc', 2), right('abc', 2), lpad('1', 3, '0'), rpad('1', 3, '0'), replace('aa', 'a', 'b'), position('b' IN 'abc'), strpos('abc', 'b'), reverse('abc'), repeat('a', 3)` |
| Texts: `split_part`, `concat`, `concat_ws`, `initcap`, `translate`, `starts_with`, `overlay`, `chr`, `ascii` | yes | `SELECT split_part('a,b', ',', 2), concat('a', 1), concat_ws('-', 'a', 'b'), initcap('ab cd'), translate('abc', 'ab', 'xy'), starts_with('abc', 'a'), overlay('abcd' PLACING 'x' FROM 2), chr(65), ascii('A')` |
| `format`, `quote_ident`, `quote_literal` | yes | `SELECT format('%s is %L', 'a', 'b')` `SELECT quote_ident('a b'), quote_literal('a')` |
| `regexp_replace`, `regexp_match`, `regexp_split_to_array` | yes | `SELECT regexp_replace('abc', 'b', 'x')` `SELECT regexp_match('abc', 'b(.)')` `SELECT regexp_split_to_array('a,b', ',')` |
| `regexp_matches`, `regexp_split_to_table`, `string_to_table` | yes | `SELECT regexp_matches('abab', 'a', 'g')` `SELECT regexp_split_to_table('a,b', ',')` `SELECT string_to_table('a,b', ',')` |
| `md5`, `sha256` | yes | `SELECT md5('a')` `SELECT sha256('a')` |
| `encode` and `decode` | yes | `SELECT encode('\x01', 'hex'), decode('AQ==', 'base64')` |
| `to_char` | yes | `SELECT to_char(DATE '2026-12-28', 'YYYY-MM-DD')` `SELECT to_char(1234.5, '9,999.00')` |
| `to_date`, `to_timestamp`, `to_number` | yes | `SELECT to_date('28 12 2026', 'DD MM YYYY')` `SELECT to_timestamp(0)` `SELECT to_number('1,234', '9,999')` |
| Dates: `now`, `current_date`, `extract`, `date_part`, `date_trunc`, `age`, `make_date` | yes | `SELECT now(), current_date, extract(year FROM DATE '2026-12-28'), date_part('month', DATE '2026-12-28'), date_trunc('month', TIMESTAMP '2026-12-28 01:02:03'), make_date(2026, 12, 28)` `SELECT age(DATE '2026-12-28', DATE '2000-01-01')` |
| Dates: arithmetic, `AT TIME ZONE` | yes | `SELECT DATE '2026-12-28' + 1, TIMESTAMP '2026-12-28 00:00' + INTERVAL '1 month', DATE '2026-12-28' - DATE '2026-12-01'` `SELECT TIMESTAMPTZ '2026-12-28 00:00Z' AT TIME ZONE 'Asia/Tokyo'` |
| `date_bin`, `make_interval`, `justify_days` | yes | `SELECT date_bin('15 minutes', TIMESTAMP '2026-12-28 01:02', TIMESTAMP '2026-01-01')` `SELECT make_interval(days => 3)` `SELECT justify_days(INTERVAL '35 days')` |
| Arrays: `array_length`, `cardinality`, `array_append`, `array_remove`, `array_position`, `array_to_string`, `string_to_array` | yes | `SELECT array_length(tags, 1), cardinality(tags), array_append(tags, 'x'), array_remove(tags, 'math'), array_position(tags, 'math'), array_to_string(tags, ','), string_to_array('a,b', ',') FROM person` |
| `gen_random_uuid`, `uuidv7` | yes | `SELECT gen_random_uuid(), uuidv7()` |
| `pg_sleep` | no | `SELECT pg_sleep(0)` |
| [Your own functions](../tables.md#functions) in SQL | yes | `CREATE FUNCTION twice(a INT, b INT DEFAULT 2) RETURNS INT LANGUAGE sql AS 'SELECT a * b'; SELECT twice(3), twice(b => 1, a => 4)` `CREATE FUNCTION one() RETURNS INT RETURN 1; CREATE OR REPLACE FUNCTION one() RETURNS INT IMMUTABLE LANGUAGE sql AS 'SELECT 1'; DROP FUNCTION one()` `CREATE TEMP TABLE seen (n INT); CREATE FUNCTION less(a INT) RETURNS INT RETURN a - 1; INSERT INTO seen VALUES (less(3)); SELECT 'less(int)'::regprocedure` |
| Your own functions in PL/pgSQL: `DECLARE`, assignments, `IF`, `CASE`, `SELECT … INTO`, `FOUND`, `RETURN`, `RAISE EXCEPTION` | yes | `CREATE FUNCTION one() RETURNS INT LANGUAGE plpgsql AS 'BEGIN RETURN 1; END'; SELECT one()` `CREATE FUNCTION aged(which INT) RETURNS TEXT LANGUAGE plpgsql AS $$ DECLARE a INT; BEGIN SELECT age INTO a FROM person WHERE id = which; IF NOT FOUND THEN RETURN 'nobody'; ELSIF a < 0 THEN RAISE EXCEPTION 'not %', a USING HINT = 'say more'; END IF; CASE WHEN a < 18 THEN RETURN 'young'; ELSE NULL; END CASE; a := a + 1; RETURN a::text; END $$; SELECT aged(id) FROM person` |
| The same: `LOOP`, `WHILE`, `FOR` of numbers and of rows, `FOREACH`, `EXIT`, `CONTINUE`, labels | yes | `CREATE FUNCTION counted(n INT) RETURNS INT LANGUAGE plpgsql AS $$ DECLARE s INT := 0; x INT; who RECORD; BEGIN <<all_of>> FOR i IN REVERSE n..1 BY 2 LOOP LOOP s := s + i; CONTINUE all_of WHEN s < 5; EXIT; END LOOP; END LOOP all_of; WHILE s > 50 LOOP s := s - 1; END LOOP; FOREACH x IN ARRAY ARRAY[1, 2] LOOP s := s + x; END LOOP; FOR who IN SELECT id FROM person LOOP s := s + who.id; END LOOP; RETURN s; END $$; SELECT counted(7)` |
| The same: `FOREACH … SLICE`, cursors, `FOR … IN EXECUTE` | no | `CREATE FUNCTION one() RETURNS INT LANGUAGE plpgsql AS $$ DECLARE x INT[]; BEGIN FOREACH x SLICE 1 IN ARRAY ARRAY[[1]] LOOP NULL; END LOOP; RETURN 1; END $$` `CREATE FUNCTION one() RETURNS INT LANGUAGE plpgsql AS $$ DECLARE x INT; BEGIN FOR x IN EXECUTE 'SELECT 1' LOOP NULL; END LOOP; RETURN 1; END $$` |
| The same: `RECORD`, `%ROWTYPE`, `%TYPE`, `INTO STRICT`, `ASSERT`, `PERFORM` | yes | `CREATE FUNCTION named(which person.id%TYPE) RETURNS TEXT LANGUAGE plpgsql AS $$ DECLARE r RECORD; p person%ROWTYPE; BEGIN SELECT id, name INTO STRICT r FROM person WHERE id = which; SELECT * INTO p FROM person WHERE id = r.id; p.age := 1; ASSERT p.age > 0, 'none'; PERFORM upper(name) FROM person; RETURN r.name \|\| p.age; END $$; SELECT named(id) FROM person` `CREATE FUNCTION unmet() RETURNS BOOL LANGUAGE plpgsql AS $$ DECLARE p person; BEGIN RETURN p.name IS NULL; END $$; SELECT unmet()` |
| The same: `EXCEPTION`, `SQLSTATE`, `SQLERRM`, `GET DIAGNOSTICS` | yes | `CREATE FUNCTION safe(a TEXT) RETURNS INT LANGUAGE plpgsql AS $$ DECLARE s TEXT; BEGIN RETURN a::int; EXCEPTION WHEN invalid_text_representation OR SQLSTATE '22003' THEN GET STACKED DIAGNOSTICS s = MESSAGE_TEXT; RETURN length(s); WHEN others THEN RAISE; END $$; SELECT safe('1'), safe('one')` `CREATE FUNCTION many() RETURNS INT LANGUAGE plpgsql AS $$ DECLARE n INT; BEGIN PERFORM id FROM person; GET DIAGNOSTICS n = ROW_COUNT; RETURN n; END $$; SELECT many()` |
| The same: `EXECUTE`, `RAISE NOTICE`, `ALIAS FOR`, giving a value to a whole row | no | `CREATE FUNCTION one() RETURNS INT LANGUAGE plpgsql AS $$ BEGIN RAISE NOTICE 'one'; RETURN 1; END $$` `CREATE FUNCTION one() RETURNS INT LANGUAGE plpgsql AS $$ DECLARE p person; BEGIN p := NULL; RETURN 1; END $$` |
| The same: `RETURN QUERY`, `RETURN NEXT`, a row of a table, `a[1] := …`, `r.age := …` | yes | `CREATE FUNCTION all_ids(n INT) RETURNS SETOF INT LANGUAGE plpgsql AS $$ BEGIN RETURN QUERY SELECT id FROM person; FOR i IN 1..n LOOP RETURN NEXT -i; END LOOP; RETURN; END $$; SELECT * FROM all_ids(2)` `CREATE FUNCTION older(than INT) RETURNS SETOF person LANGUAGE plpgsql AS $$ DECLARE r RECORD; BEGIN FOR r IN SELECT * FROM person WHERE age > than LOOP r.age := r.age + 1; RETURN NEXT r; END LOOP; END $$; SELECT name, age FROM older(20)` `CREATE FUNCTION listed() RETURNS INT[] LANGUAGE plpgsql AS $$ DECLARE a INT[]; BEGIN a[1] := 5; a[2] := 6; RETURN a; END $$; SELECT listed()` |
| The same: `RETURN QUERY EXECUTE`, rows that are written out, and statements that write | no | `CREATE FUNCTION all_ids() RETURNS SETOF INT LANGUAGE plpgsql AS 'BEGIN RETURN QUERY EXECUTE ''SELECT 1''; END'` `CREATE FUNCTION all_people() RETURNS SETOF person LANGUAGE plpgsql AS $$ BEGIN RETURN NEXT (1, 'x', 2); END $$` `CREATE FUNCTION gone() RETURNS INT LANGUAGE plpgsql AS 'BEGIN DELETE FROM person; RETURN 1; END'` |
| Your own functions that return rows | yes | `CREATE FUNCTION all_ids() RETURNS SETOF INT LANGUAGE sql AS 'SELECT id FROM person'; SELECT * FROM all_ids() WITH ORDINALITY AS i (id, n); SELECT all_ids()` `CREATE FUNCTION older(than INT) RETURNS TABLE (name TEXT, age INT) LANGUAGE sql AS 'SELECT name, age FROM person WHERE age > than'; SELECT p.name, o.name FROM person AS p, older(p.age) AS o` `CREATE FUNCTION all_people() RETURNS SETOF person LANGUAGE sql AS 'SELECT * FROM person'; SELECT name FROM all_people()` |
| `OUT` parameters, `RETURNS void` and `RETURNS record` | no | `CREATE FUNCTION two(OUT a INT, OUT b INT) LANGUAGE sql AS 'SELECT 1, 2'` `CREATE FUNCTION nothing() RETURNS void LANGUAGE sql AS 'SELECT 1'` |
| Several columns of a function in the `SELECT` list | no | `CREATE FUNCTION pair() RETURNS TABLE (a INT, b INT) LANGUAGE sql AS 'SELECT 1, 2'; SELECT pair()` |
| `DO` blocks: `IF`, `EXCEPTION`, `RAISE`, `EXECUTE`, `PERFORM` | yes | `DO $$ BEGIN CREATE TYPE mood AS ENUM ('ok'); EXCEPTION WHEN duplicate_object THEN NULL; END $$` `DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM team WHERE id = 9) THEN EXECUTE 'DELETE FROM team WHERE id = ' \|\| 9; ELSE RAISE NOTICE '% is there', 9; END IF; END $$` |
| `DO` blocks: variables and loops | no | `DO $$ DECLARE n INT := 1; BEGIN NULL; END $$` `DO $$ BEGIN FOR i IN 1..3 LOOP NULL; END LOOP; END $$` |
| `CREATE PROCEDURE` and `CALL` | no | `CREATE PROCEDURE p() LANGUAGE sql AS 'SELECT 1'` `CALL p()` |

These are the ones people look for first. A function that is missing here may still be there: an
unknown one is refused with `0A000`.

## JSON

| Feature | Works | Example |
| --- | --- | --- |
| `->`, `->>`, `#>`, `#>>` | yes | `SELECT doc -> 'home', doc ->> 'home', doc #> '{home,city}', doc #>> '{home,city}' FROM person` |
| `@>`, `<@`, `?`, `?\|`, `?&` | yes | `SELECT doc @> '{"a": 1}', doc <@ '{}', doc ? 'home', doc ?\| ARRAY['home'], doc ?& ARRAY['home'] FROM person` |
| Subscripts | yes | `SELECT doc['home']['city'] FROM person` |
| `\|\|`, `-` and `#-` | yes | `SELECT doc \|\| '{"b": 2}', doc - 'home', doc #- '{home,city}' FROM person` |
| `jsonb_set`, `jsonb_insert`, `jsonb_strip_nulls` | yes | `SELECT jsonb_set(doc, '{home,city}', '"Paris"'), jsonb_insert(doc, '{x}', '1'), jsonb_strip_nulls(doc) FROM person` |
| `jsonb_build_object`, `jsonb_build_array`, `to_jsonb`, `row_to_json` | yes | `SELECT jsonb_build_object('a', 1), jsonb_build_array(1, 'a'), to_jsonb(name) FROM person` `SELECT row_to_json(p) FROM person p` |
| `jsonb_each`, `jsonb_array_elements`, `jsonb_object_keys` | yes | `SELECT key, value FROM jsonb_each('{"a": 1}')` `SELECT value FROM jsonb_array_elements('[1, 2]')` `SELECT jsonb_object_keys('{"a": 1}')` |
| `jsonb_to_recordset` | yes | `SELECT a FROM jsonb_to_recordset('[{"a": 1}]') AS r (a INT)` |
| `jsonb_populate_record` | no | `SELECT name FROM jsonb_populate_record(NULL::person, '{"name": "Al"}')` |
| `jsonpath`: `@?`, `@@`, `jsonb_path_query`, `jsonb_path_exists` | yes | `SELECT doc @? '$.home.city' FROM person` `SELECT doc @@ '$.home.city == "London"' FROM person` `SELECT jsonb_path_query('[1, 2]', '$[*]')` `SELECT jsonb_path_exists(doc, '$.home') FROM person` |
| `JSON_VALUE`, `JSON_QUERY`, `JSON_EXISTS` | yes | `SELECT JSON_VALUE(doc, '$.home.city') FROM person` `SELECT JSON_QUERY(doc, '$.home') FROM person` `SELECT JSON_EXISTS(doc, '$.home') FROM person` |
| `JSON_TABLE` | yes | `SELECT * FROM JSON_TABLE('[1, 2]', '$[*]' COLUMNS (x INT PATH '$')) t` |
| `IS JSON` | yes | `SELECT '{}' IS JSON` |

## Changes

| Feature | Works | Example |
| --- | --- | --- |
| `INSERT` of one or more rows | yes | `INSERT INTO team (id, name) VALUES (3, 'c'), (4, 'd')` |
| `INSERT` without the names of columns | yes | `INSERT INTO team VALUES (3, 'c')` |
| `INSERT … SELECT` | yes | `INSERT INTO team (id, name) SELECT id + 10, name FROM person` |
| `DEFAULT` as a value, and `DEFAULT VALUES` | yes | `INSERT INTO person (id, name, age) VALUES (9, 'x', DEFAULT)` `CREATE TABLE auto (id SERIAL PRIMARY KEY); INSERT INTO auto DEFAULT VALUES` |
| `ON CONFLICT DO NOTHING` and `DO UPDATE` | yes | `INSERT INTO team VALUES (1, 'x') ON CONFLICT DO NOTHING` `INSERT INTO team VALUES (1, 'x') ON CONFLICT (id) DO UPDATE SET name = excluded.name` |
| `ON CONFLICT ON CONSTRAINT` | yes | `INSERT INTO team VALUES (1, 'x') ON CONFLICT ON CONSTRAINT team_pkey DO NOTHING` |
| `UPDATE` and `UPDATE … FROM` | yes | `UPDATE person SET age = age + 1 WHERE id = 1` `UPDATE person SET name = t.name FROM team t WHERE t.id = person.team` |
| `UPDATE` of several columns at once | yes | `UPDATE person SET (name, age) = ('x', 1) WHERE id = 1` `UPDATE person SET (name, age) = (SELECT 'x', 1) WHERE id = 1` |
| `UPDATE` of one element of an array or a document | yes | `UPDATE person SET tags[1] = 'x' WHERE id = 1` `UPDATE person SET doc['a'] = '1' WHERE id = 1` |
| `DELETE` and `DELETE … USING` | yes | `DELETE FROM person WHERE id = 3` `DELETE FROM person USING team t WHERE t.id = person.team AND t.name = 'none'` |
| `RETURNING` | yes | `INSERT INTO team VALUES (3, 'c') RETURNING *` `UPDATE person SET age = 1 WHERE id = 1 RETURNING age` `DELETE FROM person WHERE id = 3 RETURNING name` |
| `RETURNING old.…, new.…` | yes | `UPDATE person SET age = 1 WHERE id = 1 RETURNING old.age, new.age` |
| `WITH` that changes data | yes | `WITH gone AS (DELETE FROM person WHERE id = 3 RETURNING *) SELECT count(*) FROM gone` |
| `MERGE`, with `RETURNING` and `merge_action()` | yes | `MERGE INTO team t USING person p ON t.id = p.id WHEN MATCHED THEN UPDATE SET name = p.name` `MERGE INTO team t USING person p ON t.id = p.id WHEN NOT MATCHED THEN INSERT (id, name) VALUES (p.id, p.name) RETURNING merge_action(), t.*` |
| `TRUNCATE` | yes | `TRUNCATE knows` `TRUNCATE TABLE person, knows RESTART IDENTITY` `TRUNCATE team CASCADE` |
| `COPY … FROM STDIN` and `COPY … TO STDOUT` | yes | `COPY person TO STDOUT` `COPY (SELECT name FROM person) TO STDOUT WITH (FORMAT csv, HEADER)` |
| `COPY` from or to a file on the server | no | `COPY person TO '/tmp/person'` |

## Tables

| Feature | Works | Example |
| --- | --- | --- |
| `CREATE TABLE` and `IF NOT EXISTS` | yes | `CREATE TABLE city (id BIGINT PRIMARY KEY, name TEXT)` `CREATE TABLE IF NOT EXISTS team (id INT PRIMARY KEY)` |
| `CREATE TABLE … AS` | yes | `CREATE TABLE copied AS SELECT * FROM person` |
| `CREATE TABLE … (LIKE …)` | yes | `CREATE TABLE copied (LIKE person INCLUDING ALL)` |
| `INHERITS` | no | `CREATE TABLE copied (age INT) INHERITS (person)` |
| `CREATE TEMPORARY TABLE` with `ON COMMIT`, [for one connection](../postgresql.md#temporary-tables) | yes | `CREATE TEMPORARY TABLE scratch (id INT PRIMARY KEY)` `CREATE TEMP TABLE IF NOT EXISTS scratch (id INT) ON COMMIT DELETE ROWS` `CREATE TEMP TABLE scratch ON COMMIT DROP AS SELECT * FROM person` |
| `CREATE TEMPORARY VIEW` and `SEQUENCE` | no | `CREATE TEMP VIEW scratch AS SELECT 1 AS a` `CREATE TEMP SEQUENCE scratch` |
| `CREATE UNLOGGED TABLE` | yes | `CREATE UNLOGGED TABLE scratch (id INT PRIMARY KEY)` |
| `PRIMARY KEY` and `UNIQUE`, over several columns | yes | `CREATE TABLE line (book INT, nth INT, note TEXT UNIQUE, PRIMARY KEY (book, nth))` |
| `UNIQUE NULLS NOT DISTINCT` | yes | `CREATE TABLE seat (room INT, nth INT, UNIQUE NULLS NOT DISTINCT (room, nth))` `CREATE UNIQUE INDEX ON person (age, name) NULLS NOT DISTINCT` |
| A table without a primary key | yes | `CREATE TABLE log (line TEXT)` |
| `NOT NULL`, `DEFAULT` and `CHECK` | yes | `CREATE TABLE item (id INT PRIMARY KEY, price INT NOT NULL DEFAULT 1 CHECK (price > 0))` |
| `REFERENCES` with `ON DELETE` and `ON UPDATE` | yes | `CREATE TABLE seat (id INT PRIMARY KEY, team INT REFERENCES team ON DELETE CASCADE ON UPDATE CASCADE)` |
| `DEFERRABLE` | yes | `CREATE TABLE seat (id INT PRIMARY KEY, team INT REFERENCES team DEFERRABLE INITIALLY DEFERRED)` |
| `EXCLUDE` constraints | no | `CREATE TABLE booking (id INT PRIMARY KEY, room INT, EXCLUDE USING gist (room WITH =))` |
| `SERIAL` and `GENERATED … AS IDENTITY` | yes | `CREATE TABLE a (id SERIAL PRIMARY KEY)` `CREATE TABLE a (id INT GENERATED ALWAYS AS IDENTITY PRIMARY KEY)` |
| Generated columns, `STORED` | yes | `CREATE TABLE a (id INT PRIMARY KEY, two INT GENERATED ALWAYS AS (id * 2) STORED)` |
| `ALTER TABLE`: adding and dropping columns | yes | `ALTER TABLE person ADD COLUMN phone TEXT` `ALTER TABLE person DROP COLUMN age` |
| Renaming a column, a table, a constraint or an index | yes | `ALTER TABLE person RENAME COLUMN age TO years` `ALTER TABLE person RENAME TO people` `ALTER TABLE person RENAME CONSTRAINT person_mail_key TO mails` `CREATE INDEX ages ON person (age); ALTER INDEX ages RENAME TO years` |
| `ALTER COLUMN`: type, `NOT NULL` and `DEFAULT` | yes | `ALTER TABLE person ALTER COLUMN age TYPE BIGINT` `ALTER TABLE person ALTER COLUMN name DROP NOT NULL` `ALTER TABLE person ALTER COLUMN age SET DEFAULT 1` |
| `ALTER COLUMN … TYPE … USING` | yes | `ALTER TABLE person ALTER COLUMN age TYPE TEXT USING age::text` `ALTER TABLE person ALTER COLUMN age TYPE BIGINT USING age * 2` |
| `USING` with `gen_random_uuid()`, `random()` or `now()` | no | `ALTER TABLE person ALTER COLUMN age TYPE UUID USING gen_random_uuid()` |
| `USING` that reads a column which the same statement gave another type before | no | `ALTER TABLE person ALTER COLUMN age TYPE TEXT, ALTER COLUMN name TYPE TEXT USING name \|\| age` |
| `ADD CONSTRAINT` and `DROP CONSTRAINT` | yes | `ALTER TABLE person ADD CONSTRAINT grown CHECK (age > 0)` `ALTER TABLE person ADD CONSTRAINT names UNIQUE (name)` `ALTER TABLE person DROP CONSTRAINT person_mail_key` |
| `ADD CONSTRAINT … NOT VALID` and [`VALIDATE CONSTRAINT`](../tables.md#changing-a-table-that-is-in-use), of checks and foreign keys | yes | `ALTER TABLE person ADD CONSTRAINT old CHECK (age > 30) NOT VALID` `ALTER TABLE person ADD CONSTRAINT grown CHECK (age > 0) NOT VALID; ALTER TABLE person VALIDATE CONSTRAINT grown` |
| `ADD … UNIQUE USING INDEX` and `PRIMARY KEY USING INDEX` | yes | `CREATE UNIQUE INDEX one ON person (name); ALTER TABLE person ADD CONSTRAINT names UNIQUE USING INDEX one` |
| `SET (fillfactor = …)`, `SET STATISTICS`, `SET STORAGE` and `CLUSTER ON`, which change nothing | yes | `ALTER TABLE person SET (fillfactor = 70)` `ALTER TABLE person ALTER COLUMN name SET STATISTICS 100` |
| `UNIQUE (…) INCLUDE (…)` and `PRIMARY KEY (…) INCLUDE (…)`, where `INCLUDE` has no effect | yes | `CREATE TABLE a (id INT, says TEXT, UNIQUE (id) INCLUDE (says))` |
| [`DROP TABLE`](../tables.md#what-a-table-checks), with the rows of the table | yes | `DROP TABLE knows` `DROP TABLE person CASCADE` |
| `CREATE EDGE TABLE` | yes | `CREATE EDGE TABLE likes (FROM person TO team, since DATE)` |
| `CREATE INDEX`, over several columns | yes | `CREATE INDEX ON person (team, age DESC)` `CREATE UNIQUE INDEX one ON person (name)` `DROP INDEX IF EXISTS one` |
| `CREATE INDEX CONCURRENTLY` | yes | `CREATE INDEX CONCURRENTLY ages ON person (age)` |
| Indexes on expressions | yes | `CREATE INDEX ON person (lower(name))` `CREATE UNIQUE INDEX ON person (lower(mail))` |
| Indexes on some of the rows | yes | `CREATE INDEX ON person (name) WHERE age > 30` `CREATE UNIQUE INDEX ON person (team) WHERE age > 30` |
| `INCLUDE`, which has no effect but in an index of words or vectors: the other columns are read from the row | yes | `CREATE INDEX ON person (age) INCLUDE (name)` |
| `USING btree` and `USING hash`, which make the same index | yes | `CREATE INDEX ON person USING btree (age)` `CREATE INDEX ON person USING hash (age)` |
| [`USING gin`](../tables.md#indexes) of arrays, `jsonb` and `tsvector`, also with `jsonb_path_ops` | yes | `CREATE INDEX ON person USING gin (doc)` `CREATE INDEX ON person USING gin (doc jsonb_path_ops)` `CREATE INDEX ON person USING gin (to_tsvector('english', name))` |
| [`USING hnsw` and `USING ivfflat`](../queries.md#vectors-in-columns) of a `vector` column, which make the same index | yes | `CREATE TABLE face (id INT PRIMARY KEY, likes vector(2)); CREATE INDEX ON face USING hnsw (likes vector_cosine_ops) WITH (m = 16)` |
| `USING hnsw` with `vector_l1_ops` or of an expression | no | `CREATE TABLE face (id INT PRIMARY KEY, likes vector(2)); CREATE INDEX ON face USING hnsw (likes vector_l1_ops)` |
| `USING gin` with `gin_trgm_ops`, `gist` and `brin` | no | `CREATE INDEX ON person USING gin (name gin_trgm_ops)` `CREATE INDEX ON person USING brin (age)` |
| `CREATE SEQUENCE`, `nextval`, `setval` | yes | `CREATE SEQUENCE nr; SELECT nextval('nr'), setval('nr', 10)` |
| `ALTER SEQUENCE`, and `SET INCREMENT` and the like of an identity column | yes | `CREATE SEQUENCE nr; ALTER SEQUENCE nr INCREMENT BY 5 MAXVALUE 100 RESTART WITH 10` `CREATE TABLE a (id INT GENERATED ALWAYS AS IDENTITY); ALTER TABLE a ALTER COLUMN id SET INCREMENT BY 5 RESTART` |
| `CYCLE` | no | `CREATE SEQUENCE nr CYCLE` |
| `CREATE VIEW` | yes | `CREATE VIEW old AS SELECT * FROM person WHERE age > 30; SELECT name FROM old` `CREATE OR REPLACE VIEW old AS SELECT name FROM person; DROP VIEW old` |
| `CREATE MATERIALIZED VIEW` and [`REFRESH`](../tables.md#materialized-views) | yes | `CREATE MATERIALIZED VIEW old AS SELECT * FROM person; REFRESH MATERIALIZED VIEW old` `CREATE MATERIALIZED VIEW ages AS SELECT age FROM person WITH NO DATA; DROP MATERIALIZED VIEW ages` |
| `CREATE TYPE … AS ENUM` | yes | `CREATE TYPE mood AS ENUM ('ok', 'bad'); CREATE TABLE day (at DATE PRIMARY KEY, how mood)` `CREATE TYPE mood AS ENUM ('ok'); ALTER TYPE mood ADD VALUE 'bad'` |
| `CREATE CAST … WITH INOUT` between a type of `CREATE TYPE` and text, which change into each other without it | yes | `CREATE TYPE mood AS ENUM ('ok'); CREATE CAST (varchar AS mood) WITH INOUT AS IMPLICIT` |
| `CREATE CAST` by a function | no | `CREATE CAST (int AS text) WITH FUNCTION f(int)` |
| [`CREATE DOMAIN`](../tables.md#domains), `ALTER DOMAIN` and `DROP DOMAIN` | yes | `CREATE DOMAIN years AS INT CHECK (VALUE > 0); CREATE TABLE pet (id INT PRIMARY KEY, age years); INSERT INTO pet VALUES (1, 3)` `CREATE DOMAIN years AS INT; ALTER DOMAIN years ADD CONSTRAINT grown CHECK (VALUE > 0); ALTER DOMAIN years SET NOT NULL` `CREATE DOMAIN years AS INT; SELECT 3::years; DROP DOMAIN years` |
| `ALTER DOMAIN … ADD CONSTRAINT … NOT VALID` and arrays of domains | no | `CREATE DOMAIN years AS INT; ALTER DOMAIN years ADD CONSTRAINT grown CHECK (VALUE > 0) NOT VALID` `CREATE DOMAIN years AS INT; CREATE TABLE pet (id INT PRIMARY KEY, ages years[])` |
| `CREATE SCHEMA`, `ALTER SCHEMA … RENAME TO` and `DROP SCHEMA` | yes | `CREATE SCHEMA shop; CREATE TABLE shop.item (id INT PRIMARY KEY); SELECT id FROM shop.item` `CREATE SCHEMA IF NOT EXISTS shop; ALTER SCHEMA shop RENAME TO store` `CREATE SCHEMA shop; CREATE TABLE shop.item (id INT PRIMARY KEY); DROP SCHEMA shop CASCADE` |
| `SET SCHEMA`, of a table, a sequence, a view or a type | yes | `CREATE SCHEMA hr; ALTER TABLE person SET SCHEMA hr; SELECT name FROM hr.person` |
| `CREATE SCHEMA` with an owner or with what is to be in it | no | `CREATE SCHEMA shop AUTHORIZATION me` `CREATE SCHEMA shop CREATE TABLE item (id INT)` |
| `GRANT … ON SCHEMA` | no | `CREATE SCHEMA shop; GRANT USAGE ON SCHEMA shop TO PUBLIC` |
| [`CREATE TRIGGER`](../tables.md#triggers) with `BEFORE … FOR EACH ROW`, and `DROP TRIGGER` | yes | `CREATE FUNCTION f() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.name := upper(NEW.name); RETURN NEW; END $$; CREATE TRIGGER t BEFORE INSERT OR UPDATE OF name ON person FOR EACH ROW WHEN (NEW.age > 1) EXECUTE FUNCTION f(); INSERT INTO person (id, name, age) VALUES (70, 'a', 2) RETURNING name; DROP TRIGGER t ON person` |
| The same with `AFTER`, `FOR EACH STATEMENT`, `REFERENCING` and functions that ask and change tables | yes | `CREATE FUNCTION f() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN UPDATE person SET age = age + 1 WHERE id IN (SELECT id FROM added); RETURN NULL; END $$; CREATE TRIGGER t AFTER INSERT ON person REFERENCING NEW TABLE AS added FOR EACH STATEMENT EXECUTE FUNCTION f(); INSERT INTO person (id, name, age) VALUES (71, 'a', 2); SELECT age FROM person WHERE id = 71; DROP TRIGGER t ON person` |
| The same: `INSTEAD OF`, `BEFORE … FOR EACH STATEMENT`, `CREATE CONSTRAINT TRIGGER`, `TRUNCATE` | no | `CREATE FUNCTION f() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END'; CREATE TRIGGER t BEFORE INSERT ON person EXECUTE FUNCTION f()` `CREATE FUNCTION f() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END'; CREATE CONSTRAINT TRIGGER t AFTER INSERT ON person FOR EACH ROW EXECUTE FUNCTION f()` `CREATE FUNCTION f() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END'; CREATE TRIGGER t AFTER TRUNCATE ON person EXECUTE FUNCTION f()` |
| `CREATE EXTENSION` of `pgcrypto` and `uuid-ossp`, which makes UUIDs and nothing else | yes | `CREATE EXTENSION pgcrypto` `CREATE EXTENSION IF NOT EXISTS "uuid-ossp"; SELECT uuid_generate_v4()` |
| `CREATE EXTENSION vector`, whose types and functions are there without it | yes | `CREATE EXTENSION IF NOT EXISTS vector` |
| `CREATE EXTENSION` of others | no | `CREATE EXTENSION postgis` |
| `COMMENT ON` | yes | `COMMENT ON TABLE person IS 'people'` `COMMENT ON COLUMN person.age IS 'in years'` `CREATE FUNCTION one() RETURNS INT RETURN 1; COMMENT ON FUNCTION one() IS 'the first'` |
| Partitions | no | `CREATE TABLE m (id INT, at DATE) PARTITION BY RANGE (at)` |
| Row security | no | `ALTER TABLE person ENABLE ROW LEVEL SECURITY` |
| `GRANT` and `REVOKE` | yes | `GRANT SELECT ON person TO PUBLIC` `GRANT INSERT, UPDATE (age), DELETE ON person TO PUBLIC` `REVOKE SELECT ON person FROM PUBLIC` |
| `GRANT … WHERE`, [for some of the rows](../queries.md#granting-in-sql) | yes | `GRANT SELECT ON person WHERE name = current_user TO PUBLIC` |
| Who was granted what, in the catalog | yes | `SELECT grantee, table_name, privilege_type FROM information_schema.table_privileges` `SELECT policyname, roles, cmd, qual FROM pg_policies` `SELECT has_table_privilege('public', 'person', 'SELECT')` |
| `CREATE ROLE` | no | `CREATE ROLE me` |

## Types

| Feature | Works | Example |
| --- | --- | --- |
| `smallint`, `integer`, `bigint` | yes | `SELECT 1::smallint, 1::integer, 1::bigint` |
| `numeric`, up to 38 digits | yes | `SELECT 1.5::numeric(10, 2), '12345678901234567890123456789012345678'::numeric` |
| `numeric` of more than 38 digits | no | `SELECT '1234567890123456789012345678901234567890'::numeric` |
| `real`, `double precision` | yes | `SELECT 1.5::real, 1.5::double precision` |
| `money` | no | `SELECT 1::money` |
| `text`, `varchar(n)` | yes | `SELECT 'a'::text, 'abc'::varchar(2)` |
| `char(n)`, which keeps no spaces at the end | yes | `SELECT 'a'::char(3)` |
| `boolean`, `bytea`, `uuid` | yes | `SELECT true, '\x01'::bytea, '00000000-0000-0000-0000-000000000001'::uuid` |
| `date`, `time`, `timestamp`, `timestamptz`, `interval` | yes | `SELECT DATE '2026-12-28', TIME '01:02', TIMESTAMP '2026-12-28 01:02', TIMESTAMPTZ '2026-12-28 01:02+09', INTERVAL '1 day'` |
| Times of so many digits of a second | yes | `SELECT now()::timestamp(3), TIME(0) '01:02:03.4', CURRENT_TIMESTAMP(3)` |
| `interval(p)` | no | `SELECT '1 second'::interval(3)` |
| `timetz` | yes | `SELECT TIMETZ '01:02+09'` |
| `json` and `jsonb`, which are one type | yes | `SELECT '{"a": 1}'::json, '{"a": 1}'::jsonb` |
| Arrays | yes | `SELECT '{1,2}'::int[]` |
| Ranges | no | `SELECT int4range(1, 3)` `SELECT '[1,3)'::int4range` |
| `inet`, `cidr`, their operators and `host`, `masklen`, `network`, `broadcast` and the like | yes | `SELECT '10.1.2.3/8'::inet, '10.1'::cidr` `SELECT inet '10.1.2.3' << cidr '10.0.0.0/8', network('10.1.2.3/8'::inet), inet '10.0.0.1' + 5` |
| `macaddr` | no | `SELECT '08:00:2b:01:02:03'::macaddr` |
| `xml` | no | `SELECT '<a/>'::xml` |
| `point` and other shapes | no | `SELECT '(1,2)'::point` |
| `bit` | no | `SELECT B'101'` |
| [`tsvector`, `tsquery`](../queries.md#words-as-postgresql-finds-them) and `@@`, `\|\|`, `&&`, `!!`, `<->`, `@>`, `<@` | yes | `SELECT 'cat:1A sat:2'::tsvector, 'cat & !dog'::tsquery` `SELECT 'the fat cats' @@ to_tsquery('cat'), 'a'::tsquery <-> 'b' && !!'c'` |
| `to_tsvector`, `to_tsquery`, `plainto_tsquery`, `phraseto_tsquery`, `websearch_to_tsquery`, for 29 languages | yes | `SELECT to_tsvector('english', 'The cats'), websearch_to_tsquery('german', '"zwei Katzen" -hund')` `SELECT jsonb_to_tsvector('{"a": "cats"}', '"all"')` |
| `ts_rank`, `ts_rank_cd`, `ts_headline`, `setweight`, `strip`, `ts_delete`, `ts_filter`, `numnode`, `querytree`, `ts_lexize` | yes | `SELECT ts_rank(setweight(to_tsvector('cats'), 'A'), 'cat'), ts_headline('fat cats', 'cat'), numnode('a & b'), ts_lexize('english_stem', 'cats')` |
| [`text_snippet` and `text_highlights`](../queries.md#words-shown-in-a-text), which show where a text has some words (not in PostgreSQL) | yes | `SELECT text_snippet('a red boat', 'boats'), text_highlights('a red boat', '"red boat"')` |
| `ts_parse`, `ts_token_type`, `ts_debug`, `ts_stat`, `ts_rewrite`, `unnest` of a `tsvector` | no | `SELECT ts_rewrite('a & b', 'a', 'c')` `SELECT * FROM ts_parse('default', 'a b')` |
| `CREATE TEXT SEARCH CONFIGURATION` and the like | no | `CREATE TEXT SEARCH CONFIGURATION mine (COPY = english)` |
| [`vector`](../queries.md#vectors-in-columns) of pgvector, its operators and functions | yes | `SELECT '[1,2]'::vector <-> '[3,4]', '[1,2]'::vector <=> '[3,4]', '[1,2]'::vector <#> '[3,4]'` `CREATE TABLE face (id INT PRIMARY KEY, likes vector(2)); SELECT id FROM face ORDER BY likes <-> '[1,2]' LIMIT 5` `SELECT vector_dims('[1,2]'), l2_normalize('[3,4]'), ARRAY[1, 2]::vector + '[1,1]'` |
| `halfvec`, `sparsevec` and the distances of `bit` | no | `SELECT '[1,2]'::halfvec` `SELECT '{1:1}/3'::sparsevec` |
| `citext`, `hstore` | no | `SELECT 'a'::citext` `SELECT 'a=>1'::hstore` |

## Transactions and sessions

| Feature | Works | Example |
| --- | --- | --- |
| `BEGIN`, `COMMIT` and `ROLLBACK`, for declarations too | yes | `BEGIN; UPDATE person SET age = 1 WHERE id = 1; COMMIT` `BEGIN; CREATE TABLE a (id INT PRIMARY KEY); ROLLBACK` |
| `SAVEPOINT` | yes | `BEGIN; SAVEPOINT s; ROLLBACK TO SAVEPOINT s; RELEASE SAVEPOINT s; COMMIT` |
| `BEGIN READ ONLY` | yes | `BEGIN READ ONLY; SELECT 1; COMMIT` |
| `SET TRANSACTION` | yes | `BEGIN; SET TRANSACTION ISOLATION LEVEL REPEATABLE READ; COMMIT` |
| `SET CONSTRAINTS` | yes | `BEGIN; SET CONSTRAINTS ALL DEFERRED; COMMIT` |
| `PREPARE TRANSACTION` | no | `BEGIN; PREPARE TRANSACTION 'a'` |
| `COMMIT AND CHAIN`, `ROLLBACK AND CHAIN` | yes | `BEGIN; COMMIT AND CHAIN; ROLLBACK AND CHAIN; COMMIT` |
| `SET`, `SHOW` and `RESET` | yes | `SET TimeZone = 'Asia/Tokyo'; SHOW TimeZone; RESET TimeZone` |
| `IntervalStyle` | yes | `SET IntervalStyle = iso_8601; SELECT INTERVAL '1 day'` |
| `SET LOCAL` | yes | `BEGIN; SET LOCAL TimeZone = 'Asia/Tokyo'; COMMIT` |
| `set_config` and `current_setting` | yes | `SELECT set_config('TimeZone', 'Asia/Tokyo', false), current_setting('TimeZone')` |
| What a pool sends between two uses | yes | `DISCARD ALL` `UNLISTEN *` `CLOSE ALL` `DEALLOCATE ALL` |
| `PREPARE` and `EXECUTE` as statements | yes | `PREPARE q (INT) AS SELECT name FROM person WHERE id = $1; EXECUTE q (1); DEALLOCATE q` |
| `DECLARE CURSOR`, `FETCH`, `MOVE` and `CLOSE` | yes | `BEGIN; DECLARE c SCROLL CURSOR FOR SELECT name FROM person ORDER BY id; FETCH 2 FROM c; MOVE PRIOR FROM c; CLOSE c; COMMIT` `DECLARE c CURSOR WITH HOLD FOR SELECT 1` |
| Binary cursors | no | `BEGIN; DECLARE c BINARY CURSOR FOR SELECT 1` |
| `LISTEN` and `NOTIFY` | yes | `LISTEN news` `NOTIFY news` `SELECT pg_notify('news', 'a')` |
| `LOCK TABLE … IN ACCESS SHARE MODE`, which locks nothing | yes | `BEGIN; LOCK TABLE person IN ACCESS SHARE MODE` |
| `LOCK TABLE` in other modes | no | `BEGIN; LOCK TABLE person` |
| Advisory locks | yes | `SELECT pg_advisory_lock(7); SELECT pg_advisory_unlock(7)` `BEGIN; SELECT pg_advisory_xact_lock(7); COMMIT` |
| `EXPLAIN`, with `ANALYZE` and `FORMAT JSON` | yes | `EXPLAIN SELECT * FROM person` `EXPLAIN ANALYZE SELECT * FROM person` `EXPLAIN (FORMAT JSON) SELECT * FROM person` |
| `EXPLAIN` in YAML or XML | no | `EXPLAIN (FORMAT YAML) SELECT * FROM person` |
| `ANALYZE`, `VACUUM` and `REINDEX`, which have nothing to do | yes | `ANALYZE person` `VACUUM` `REINDEX TABLE person` |
| `pg_catalog` and `information_schema` | yes | `SELECT relname FROM pg_catalog.pg_class WHERE relkind = 'r'` `SELECT column_name FROM information_schema.columns WHERE table_name = 'person'` `SELECT word FROM pg_get_keywords()` |
| `pg_catalog` beside tables of your own | yes | `SELECT p.name FROM person p LEFT JOIN pg_catalog.pg_class c ON c.relname = p.name WHERE c.oid IS NULL` `INSERT INTO person (id, name) SELECT 9, nspname FROM pg_namespace WHERE nspname = 'public'` |
| Functions of `pg_catalog` beside tables of your own | yes | `SELECT name FROM person WHERE name = current_setting('TimeZone')` `SELECT 'person'::regclass, name FROM person` |
| The same, called with what each row has | no | `SELECT name::regclass FROM person` |
| `version`, `current_user` and `current_database` | yes | `SELECT version(), current_user, current_database()` |
| `pg_backend_pid`, and the addresses of both ends of the connection | yes | `SELECT pg_backend_pid(), inet_client_addr(), inet_server_port()` |
| Your own connection in `pg_stat_activity` | yes | `SELECT pid, query FROM pg_stat_activity` |
| Other connections, to see or to end | no | `SELECT pg_terminate_backend(7)` |

## Graph

| Feature | Works | Example |
| --- | --- | --- |
| Patterns with `GRAPH_TABLE` | yes | `SELECT who, whom FROM GRAPH_TABLE (MATCH (a:person)-[:knows]->(b:person) COLUMNS (a.name AS who, b.name AS whom))` |
| The name of a graph in `GRAPH_TABLE` | no | `SELECT who FROM GRAPH_TABLE (social MATCH (a:person) COLUMNS (a.name AS who))` |
| Edges as a table | yes | `SELECT a.name, b.name FROM knows k JOIN person a ON a.id = k.src JOIN person b ON b.id = k.dst` |
| Adding and removing edges | yes | `INSERT INTO knows (src, dst, since) VALUES (3, 1, DATE '2026-01-01')` `DELETE FROM knows WHERE src = 1` |
