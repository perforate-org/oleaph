//! Tables that are for one connection only.

use super::super::client::{Asks, Client, over};
use super::super::follow;

#[test]
fn tables_of_a_connection_stand_beside_all_others() {
    over(154, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            (
                "CREATE TABLE person (id INT PRIMARY KEY, name TEXT, age INT)",
                "CREATE TABLE, idle",
            ),
            (
                "INSERT INTO person VALUES (1, 'ann', 30), (2, 'bob', 41), (3, 'cid', NULL)",
                "INSERT 0 3, idle",
            ),
            ("SELECT 1 AS temp", "gives [temp:23], (1), SELECT 1, idle"),
            (
                "CREATE TEMP TABLE t (id INT PRIMARY KEY, v TEXT)",
                "CREATE TABLE, idle",
            ),
            (
                "INSERT INTO t VALUES (1, 'one'), (2, 'two')",
                "INSERT 0 2, idle",
            ),
            (
                "SELECT p.name, t.v FROM person p LEFT JOIN t ON t.id = p.id ORDER BY 1",
                "gives [name:25 v:25], (ann one), (bob two), (cid -), SELECT 3, idle",
            ),
            (
                "INSERT INTO t VALUES (1, 'x') ON CONFLICT (id) DO UPDATE SET v = excluded.v || \
                 '!' RETURNING *",
                "gives [id:23 v:25], (1 x!), INSERT 0 1, idle",
            ),
            ("INSERT INTO t VALUES (1, 'x')", "error 23505, idle"),
            (
                "INSERT INTO t SELECT id + 10, name FROM person RETURNING id, v",
                "gives [id:23 v:25], (11 ann), (12 bob), (13 cid), INSERT 0 3, idle",
            ),
            (
                "UPDATE t SET v = p.name FROM person p WHERE p.id = t.id",
                "UPDATE 2, idle",
            ),
            (
                "DELETE FROM t USING person p WHERE p.id = t.id AND p.age > 40",
                "DELETE 1, idle",
            ),
            (
                "UPDATE person SET age = age + 1 WHERE id IN (SELECT id FROM t) RETURNING id, age",
                "gives [id:23 age:23], (1 31), UPDATE 1, idle",
            ),
            (
                "INSERT INTO person (id, name) SELECT id, v FROM t WHERE id > 11",
                "INSERT 0 2, idle",
            ),
            (
                "MERGE INTO t USING person p ON p.id = t.id WHEN MATCHED THEN UPDATE SET v = \
                 'm' WHEN NOT MATCHED THEN INSERT VALUES (p.id, 'n')",
                "MERGE 5, idle",
            ),
            (
                "SELECT string_agg(id || v, ' ' ORDER BY id) AS s FROM pg_temp.t",
                "gives [s:25], (1m 2n 3n 11ann 12m 13m), SELECT 1, idle",
            ),
            (
                "SELECT count(*) AS n FROM person WHERE EXISTS (SELECT FROM t WHERE t.id = \
                 person.id)",
                "gives [n:20], (5), SELECT 1, idle",
            ),
            (
                "WITH gone AS (DELETE FROM person RETURNING id) INSERT INTO t SELECT id FROM gone",
                "error 0A000, idle",
            ),
            (
                "CREATE TEMP TABLE r (id INT REFERENCES person)",
                "error 42P16, idle",
            ),
            ("TRUNCATE t, person", "error 0A000, idle"),
            ("CREATE TEMP TABLE t (a INT)", "error 42P07, idle"),
            (
                "CREATE TEMP TABLE IF NOT EXISTS t (a INT)",
                "note 00000, CREATE TABLE, idle",
            ),
            (
                "EXPLAIN (COSTS off) SELECT * FROM t WHERE id = 1",
                "gives [QUERY PLAN:25], (Function Scan on unnest), (  Function Call: \
                 unnest(zipped(($temp_0_1)::integer[], ($temp_0_2)::text[]))), (  Filter: \
                 (element(unnest, 1) = 1)), EXPLAIN, idle",
            ),
            (
                "EXPLAIN (COSTS off) DELETE FROM t",
                "gives [QUERY PLAN:25], (Delete on t), (  ->  Seq Scan on t), EXPLAIN, idle",
            ),
            ("DROP TABLE t", "DROP TABLE, idle"),
            ("SELECT * FROM t", "error 42P01, idle"),
            (
                "SELECT count(*) AS n FROM person",
                "gives [n:20], (5), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_table_of_the_connection_is_found_first() {
    over(155, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            ("CREATE TABLE t (id INT, v TEXT)", "CREATE TABLE, idle"),
            (
                "INSERT INTO t VALUES (1, 'theirs'), (2, 'theirs')",
                "INSERT 0 2, idle",
            ),
            (
                "CREATE TEMP TABLE t AS SELECT id, 'mine' AS v FROM t WHERE id = 1",
                "SELECT 1, idle",
            ),
            (
                "SELECT * FROM t",
                "gives [id:23 v:25], (1 mine), SELECT 1, idle",
            ),
            (
                "SELECT a.v AS a, b.v AS b FROM t a JOIN public.t b ON b.id > a.id",
                "gives [a:25 b:25], (mine theirs), SELECT 1, idle",
            ),
            (
                "INSERT INTO t SELECT id + 5, v FROM public.t",
                "INSERT 0 2, idle",
            ),
            (
                "INSERT INTO public.t SELECT id + 5, v FROM t WHERE v = 'mine'",
                "INSERT 0 1, idle",
            ),
            (
                "SELECT count(*) AS n FROM t",
                "gives [n:20], (3), SELECT 1, idle",
            ),
            (
                "SELECT count(*) AS n FROM public.t",
                "gives [n:20], (3), SELECT 1, idle",
            ),
            (
                "ALTER TABLE t ADD COLUMN w INT DEFAULT 4",
                "ALTER TABLE, idle",
            ),
            ("CREATE UNIQUE INDEX by_id ON t (id)", "CREATE INDEX, idle"),
            ("INSERT INTO t VALUES (1)", "error 23505, idle"),
            ("ALTER TABLE t RENAME TO u", "ALTER TABLE, idle"),
            (
                "SELECT count(*) AS n FROM t",
                "gives [n:20], (3), SELECT 1, idle",
            ),
            (
                "SELECT sum(w) AS w FROM u",
                "gives [w:20], (12), SELECT 1, idle",
            ),
            ("SELECT * FROM pg_temp.t", "error 42P01, idle"),
            ("DROP TABLE u", "DROP TABLE, idle"),
            ("CREATE TABLE pg_temp.p (a INT)", "CREATE TABLE, idle"),
            ("INSERT INTO p VALUES (1)", "INSERT 0 1, idle"),
            ("SELECT * FROM p", "gives [a:23], (1), SELECT 1, idle"),
            ("CREATE TEMP TABLE public.no (a INT)", "error 0A000, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn tables_of_a_connection_go_as_its_transactions_do() {
    over(156, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            ("BEGIN", "BEGIN, within"),
            ("CREATE TEMP TABLE gone (a INT)", "CREATE TABLE, within"),
            ("ROLLBACK", "ROLLBACK, idle"),
            ("SELECT * FROM gone", "error 42P01, idle"),
            ("CREATE TEMP TABLE t (a INT)", "CREATE TABLE, idle"),
            ("BEGIN", "BEGIN, within"),
            ("INSERT INTO t VALUES (1)", "INSERT 0 1, within"),
            ("SAVEPOINT one", "SAVEPOINT, within"),
            ("INSERT INTO t VALUES (2)", "INSERT 0 1, within"),
            ("SAVEPOINT two", "SAVEPOINT, within"),
            ("DROP TABLE t", "DROP TABLE, within"),
            ("ROLLBACK TO two", "ROLLBACK, within"),
            (
                "SELECT count(*) AS n FROM t",
                "gives [n:20], (2), SELECT 1, within",
            ),
            ("ROLLBACK TO one", "ROLLBACK, within"),
            (
                "SELECT count(*) AS n FROM t",
                "gives [n:20], (1), SELECT 1, within",
            ),
            ("INSERT INTO t VALUES ('x')", "error 22P02, failed"),
            ("SELECT 1 AS a", "error 25P02, failed"),
            ("ROLLBACK TO one", "ROLLBACK, within"),
            ("INSERT INTO t VALUES (3)", "INSERT 0 1, within"),
            ("RELEASE one", "RELEASE, within"),
            ("COMMIT", "COMMIT, idle"),
            (
                "SELECT string_agg(a::text, ' ' ORDER BY a) AS s FROM t",
                "gives [s:25], (1 3), SELECT 1, idle",
            ),
            (
                "INSERT INTO t VALUES (4); INSERT INTO t VALUES (5); SELECT 1 / 0",
                "INSERT 0 1, INSERT 0 1, error 22012, idle",
            ),
            (
                "SELECT count(*) AS n FROM t",
                "gives [n:20], (2), SELECT 1, idle",
            ),
            ("BEGIN", "BEGIN, within"),
            ("INSERT INTO t VALUES (6)", "INSERT 0 1, within"),
            ("SELECT 1 / 0", "error 22012, failed"),
            ("COMMIT", "ROLLBACK, idle"),
            (
                "SELECT count(*) AS n FROM t",
                "gives [n:20], (2), SELECT 1, idle",
            ),
            ("BEGIN READ ONLY", "BEGIN, within"),
            ("INSERT INTO t VALUES (8)", "INSERT 0 1, within"),
            (
                "SELECT count(*) AS n FROM t",
                "gives [n:20], (3), SELECT 1, within",
            ),
            ("CREATE TEMP TABLE no (a INT)", "error 25006, failed"),
            ("COMMIT", "ROLLBACK, idle"),
            (
                "SELECT count(*) AS n FROM t",
                "gives [n:20], (2), SELECT 1, idle",
            ),
            ("DISCARD TEMP", "DISCARD TEMP, idle"),
            ("SELECT * FROM t", "error 42P01, idle"),
            ("CREATE TEMP TABLE t (b INT)", "CREATE TABLE, idle"),
            ("SELECT * FROM t", "gives [b:23], SELECT 0, idle"),
            ("DISCARD ALL", "DISCARD ALL, idle"),
            ("SELECT * FROM t", "error 42P01, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn tables_of_a_connection_end_as_they_say() {
    over(162, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            ("BEGIN", "BEGIN, within"),
            (
                "CREATE TEMP TABLE d ON COMMIT DROP AS SELECT 7 AS a",
                "SELECT 1, within",
            ),
            (
                "CREATE TEMP TABLE e (a INT) ON COMMIT DELETE ROWS",
                "CREATE TABLE, within",
            ),
            (
                "CREATE TEMP TABLE k (a INT) ON COMMIT PRESERVE ROWS",
                "CREATE TABLE, within",
            ),
            ("INSERT INTO e SELECT a FROM d", "INSERT 0 1, within"),
            ("INSERT INTO k SELECT a FROM e", "INSERT 0 1, within"),
            (
                "SELECT d.a, e.a AS b, k.a AS c FROM d, e, k",
                "gives [a:23 b:23 c:23], (7 7 7), SELECT 1, within",
            ),
            ("COMMIT", "COMMIT, idle"),
            ("SELECT * FROM d", "error 42P01, idle"),
            (
                "SELECT count(*) AS n FROM e",
                "gives [n:20], (0), SELECT 1, idle",
            ),
            (
                "SELECT count(*) AS n FROM k",
                "gives [n:20], (1), SELECT 1, idle",
            ),
            ("INSERT INTO e VALUES (1)", "INSERT 0 1, idle"),
            (
                "SELECT count(*) AS n FROM e",
                "gives [n:20], (0), SELECT 1, idle",
            ),
            (
                "CREATE TEMP TABLE d ON COMMIT DROP AS SELECT 7 AS a",
                "SELECT 1, idle",
            ),
            ("SELECT * FROM d", "error 42P01, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_table_of_the_connection_may_be_of_any_type() {
    over(157, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            ("CREATE SCHEMA shop", "CREATE SCHEMA, idle"),
            (
                "CREATE TYPE mood AS ENUM ('sad', 'ok')",
                "CREATE TYPE, idle",
            ),
            (
                "CREATE TYPE shop.size AS ENUM ('s', 'm')",
                "CREATE TYPE, idle",
            ),
            (
                "CREATE TABLE a (id SERIAL PRIMARY KEY, m mood, z shop.size, n NUMERIC(8, 3), c \
                 CHAR(3), v VARCHAR(4), ip INET, b BYTEA, d DATE, js JSONB, ar TEXT[], ms \
                 mood[])",
                "CREATE TABLE, idle",
            ),
            (
                "INSERT INTO a (m, z, n, c, v, ip, b, d, js, ar, ms) VALUES ('ok', 'm', 1.5, \
                 'abc', 'four', '10.0.0.1/8', '\\x01ff', '2020-01-02', '{\"a\": [1]}', \
                 '{\"a,b\",NULL}', '{ok}'), ('sad', NULL, NULL, NULL, NULL, NULL, NULL, NULL, \
                 NULL, NULL, NULL)",
                "INSERT 0 2, idle",
            ),
            ("CREATE TEMP TABLE made AS TABLE a", "SELECT 2, idle"),
            (
                "SELECT * FROM made ORDER BY m",
                "gives [id:23 m:134217730 z:134217731 n:1700(524295) c:1042(7) v:1043(8) ip:869 \
                 b:17 d:1082 js:3802 ar:1009 ms:201326594], (2 sad - - - - - - - - - -), (1 ok m \
                 1.500 abc four 10.0.0.1/8 \\x01ff 2020-01-02 {\"a\": [1]} {\"a,b\",NULL} \
                 {ok}), SELECT 2, idle",
            ),
            (
                "CREATE TEMP TABLE liked (LIKE a INCLUDING ALL)",
                "CREATE TABLE, idle",
            ),
            ("INSERT INTO liked SELECT * FROM a", "INSERT 0 2, idle"),
            (
                "SELECT * FROM liked WHERE m = 'ok'::mood",
                "gives [id:23 m:134217730 z:134217731 n:1700(524295) c:1042(7) v:1043(8) ip:869 \
                 b:17 d:1082 js:3802 ar:1009 ms:201326594], (1 ok m 1.500 abc four 10.0.0.1/8 \
                 \\x01ff 2020-01-02 {\"a\": [1]} {\"a,b\",NULL} {ok}), SELECT 1, idle",
            ),
            ("INSERT INTO liked (id) VALUES (1)", "error 23505, idle"),
            (
                "SELECT count(*) AS n FROM a JOIN made USING (id, m) JOIN liked USING (id, m, n)",
                "error 42702, idle",
            ),
            (
                "INSERT INTO a (m, z, v) SELECT m, z, v FROM made WHERE id = 1 RETURNING id, m, z",
                "gives [id:23 m:134217730 z:134217731], (3 ok m), INSERT 0 1, idle",
            ),
            (
                "CREATE TEMP TABLE sized (z shop.size, m mood DEFAULT 'sad')",
                "CREATE TABLE, idle",
            ),
            ("INSERT INTO sized VALUES ('s')", "INSERT 0 1, idle"),
            ("INSERT INTO sized VALUES ('xl')", "error 22P02, idle"),
            (
                "SELECT * FROM sized",
                "gives [z:134217731 m:134217730], (s sad), SELECT 1, idle",
            ),
            ("ALTER TYPE mood ADD VALUE 'happy'", "ALTER TYPE, idle"),
            ("CREATE TEMP TABLE more (m mood)", "CREATE TABLE, idle"),
            ("INSERT INTO more VALUES ('happy')", "INSERT 0 1, idle"),
            (
                "SELECT * FROM more JOIN sized ON sized.m < more.m",
                "gives [m:134217730 z:134217731 m:134217730], (happy s sad), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_table_of_the_connection_has_numbers_of_its_own() {
    over(158, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            ("CREATE TABLE s (id SERIAL, x TEXT)", "CREATE TABLE, idle"),
            (
                "INSERT INTO s (x) VALUES ('a'), ('b'), ('c')",
                "INSERT 0 3, idle",
            ),
            ("SELECT lastval() AS n", "gives [n:20], (3), SELECT 1, idle"),
            (
                "CREATE TEMP TABLE t (id SERIAL, x TEXT DEFAULT 'q', at TIMESTAMPTZ DEFAULT now())",
                "CREATE TABLE, idle",
            ),
            (
                "INSERT INTO t (x) VALUES ('a'), (DEFAULT) RETURNING id, x",
                "gives [id:23 x:25], (1 a), (2 q), INSERT 0 2, idle",
            ),
            (
                "SELECT lastval() AS n, currval('t_id_seq') AS t, currval('s_id_seq') AS s",
                "gives [n:20 t:20 s:20], (2 2 3), SELECT 1, idle",
            ),
            (
                "SELECT count(*) AS n FROM t WHERE at = now()",
                "gives [n:20], (2), SELECT 1, idle",
            ),
            (
                "SELECT count(*) AS n FROM t WHERE at > now() - interval '1 hour'",
                "gives [n:20], (2), SELECT 1, idle",
            ),
            (
                "CREATE TEMP TABLE g (a INT, b INT GENERATED ALWAYS AS (a * 2) STORED, k INT \
                 GENERATED BY DEFAULT AS IDENTITY)",
                "CREATE TABLE, idle",
            ),
            (
                "INSERT INTO g (a) VALUES (1), (2) RETURNING *",
                "gives [a:23 b:23 k:23], (1 2 1), (2 4 2), INSERT 0 2, idle",
            ),
            (
                "CREATE TEMP TABLE par (id INT PRIMARY KEY)",
                "CREATE TABLE, idle",
            ),
            (
                "CREATE TEMP TABLE chi (id INT REFERENCES par ON DELETE CASCADE)",
                "CREATE TABLE, idle",
            ),
            ("INSERT INTO par VALUES (1), (2)", "INSERT 0 2, idle"),
            ("INSERT INTO chi VALUES (1), (2)", "INSERT 0 2, idle"),
            ("INSERT INTO chi VALUES (3)", "error 23503, idle"),
            ("DELETE FROM par WHERE id = 1", "DELETE 1, idle"),
            ("SELECT * FROM chi", "gives [id:23], (2), SELECT 1, idle"),
            (
                "CREATE TEMP TABLE sys AS SELECT relname FROM pg_class WHERE relname IN ('s', 't')",
                "SELECT 1, idle",
            ),
            (
                "INSERT INTO sys SELECT relname || '!' FROM pg_catalog.pg_class WHERE relname = \
                 's'",
                "INSERT 0 1, idle",
            ),
            (
                "SELECT * FROM sys ORDER BY 1",
                "gives [relname:25], (s), (s!), SELECT 2, idle",
            ),
            (
                "SELECT table_name FROM information_schema.tables WHERE table_name = 't'",
                "gives [table_name:19], SELECT 0, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_prepared_statement_reads_what_is_there_when_it_runs() {
    over(159, async |server| {
        let mut client = Client::of(server).await;
        let made = [
            ("CREATE TABLE u (id INT, v TEXT)", "CREATE TABLE, idle"),
            (
                "INSERT INTO u VALUES (1, 'one'), (2, 'two')",
                "INSERT 0 2, idle",
            ),
            (
                "CREATE TEMP TABLE t (id INT PRIMARY KEY, n NUMERIC(6, 2))",
                "CREATE TABLE, idle",
            ),
        ];
        follow(&mut client, &made).await;
        let add = Asks::default().parse("add", "INSERT INTO t VALUES ($1, $2)", &[]);
        assert_eq!(
            client.told(add.describe("Sadd").sync()).await,
            "parsed, takes [23 1700], gives nothing, idle"
        );
        for (id, n) in [("1", "1.5"), ("2", "22")] {
            let bound = Asks::default().bind(("", "add"), &[Some(id), Some(n)]);
            let told = client.told(bound.execute("", 0).sync()).await;
            assert_eq!(told, "bound, INSERT 0 1, idle");
        }
        let both = "SELECT u.v, t.n FROM u JOIN t USING (id) WHERE id >= $1 ORDER BY id";
        let both = Asks::default().parse("both", both, &[]).describe("Sboth");
        assert_eq!(
            client.told(both.sync()).await,
            "parsed, takes [23], gives [v:25 n:1700(393222)], idle"
        );
        for (sql, rows) in [
            ("SELECT 1 AS a", "(two 22.00), SELECT 1"),
            ("INSERT INTO t VALUES (3, 3)", "(two 22.00), SELECT 1"),
            (
                "INSERT INTO u VALUES (3, 'three')",
                "(two 22.00), (three 3.00), SELECT 2",
            ),
        ] {
            let _told = client.sql(sql).await;
            let bound = Asks::default().bind(("", "both"), &[Some("2")]);
            let told = client.told(bound.execute("", 0).sync()).await;
            assert_eq!(told, format!("bound, {rows}, idle"), "{sql}");
        }
        let script = [
            (
                "PREPARE one (int) AS UPDATE t SET n = n + 1 WHERE id = $1 RETURNING *",
                "PREPARE, idle",
            ),
            (
                "EXECUTE one (3)",
                "gives [id:23 n:1700(393222)], (3 4.00), UPDATE 1, idle",
            ),
            (
                "EXPLAIN (ANALYZE, COSTS off, TIMING off) DELETE FROM t WHERE id = 1",
                "gives [QUERY PLAN:25], (Delete on t  (actual time=0.000..0.000 rows=0 loops=1)), \
                 (  ->  Index Scan using t_pkey on t), (        Index Cond: (id = 1)), \
                 (        Filter: (t.id = 1)), (Execution Time: 0.000 ms), EXPLAIN, idle",
            ),
            (
                "SELECT count(*) AS n FROM t",
                "gives [n:20], (2), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_cursor_keeps_the_rows_that_it_was_opened_over() {
    over(161, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            (
                "CREATE TEMP TABLE t AS SELECT * FROM generate_series(2, 3) AS g(id)",
                "SELECT 2, idle",
            ),
            ("BEGIN", "BEGIN, within"),
            (
                "DECLARE c CURSOR FOR SELECT id FROM t ORDER BY id",
                "DECLARE CURSOR, within",
            ),
            ("FETCH 1 FROM c", "gives [id:23], (2), FETCH 1, within"),
            ("DELETE FROM t", "DELETE 2, within"),
            ("FETCH ALL FROM c", "gives [id:23], (3), FETCH 1, within"),
            ("ROLLBACK", "ROLLBACK, idle"),
            (
                "SELECT count(*) AS n FROM t",
                "gives [n:20], (2), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &script).await;
        // Nobody else sees the table, or is in the way of one of the same name.
        let other = [
            ("SELECT * FROM t", "error 42P01, idle"),
            ("CREATE TEMP TABLE t (a TEXT)", "CREATE TABLE, idle"),
            ("INSERT INTO t VALUES ('x')", "INSERT 0 1, idle"),
            ("SELECT * FROM t", "gives [a:25], (x), SELECT 1, idle"),
        ];
        follow(&mut Client::of(server).await, &other).await;
    });
}

#[test]
fn rows_are_copied_to_and_from_a_table_of_the_connection() {
    over(160, async |server| {
        let mut client = Client::of(server).await;
        let made = client.sql("CREATE TEMP TABLE t (id SERIAL, v TEXT)").await;
        assert_eq!(made, "CREATE TABLE, idle");
        let copied = Asks::default().copy("COPY t (v) FROM STDIN", "one\n\\N\n");
        assert_eq!(client.told(copied).await, "in 0 [0], COPY 2, idle");
        let wrong = Asks::default().copy("COPY t FROM STDIN", "x\ty\n");
        let told = client.told(wrong).await;
        assert!(told.starts_with("in 0 [0, 0], error 22P02"), "{told}");
        let script = [
            (
                "COPY t TO STDOUT",
                r#"out 0 [0, 0], "1\tone\n", "2\t\\N\n", all, COPY 2, idle"#,
            ),
            (
                "COPY (SELECT v FROM t WHERE v IS NOT NULL) TO STDOUT WITH (FORMAT csv)",
                r#"out 0 [0], "one\n", all, COPY 1, idle"#,
            ),
            ("CREATE TABLE u (id INT, v TEXT)", "CREATE TABLE, idle"),
            ("INSERT INTO u SELECT * FROM t", "INSERT 0 2, idle"),
            (
                "COPY (SELECT u.id FROM u JOIN t USING (id) ORDER BY 1) TO STDOUT",
                r#"out 0 [0], "1\n", "2\n", all, COPY 2, idle"#,
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_table_of_the_connection_meets_others_within_a_transaction() {
    over(168, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            (
                "CREATE TYPE mood AS ENUM ('sad', 'ok')",
                "CREATE TYPE, idle",
            ),
            ("CREATE TABLE a (id INT, v TEXT)", "CREATE TABLE, idle"),
            ("CREATE UNIQUE INDEX apart ON a (v)", "CREATE INDEX, idle"),
            (
                "CREATE TEMP TABLE t (LIKE a INCLUDING ALL)",
                "CREATE TABLE, idle",
            ),
            ("INSERT INTO t VALUES (1, 'x')", "INSERT 0 1, idle"),
            ("INSERT INTO t VALUES (2, 'x')", "error 23505, idle"),
            (
                "CREATE TEMP TABLE m AS SELECT 1 AS id, 'ok'::mood AS m",
                "SELECT 1, idle",
            ),
            (
                "DELETE FROM m WHERE m = 'ok'::mood RETURNING id",
                "gives [id:23], (1), DELETE 1, idle",
            ),
            // What the transaction wrote is read, and one savepoint may stand where another does.
            ("BEGIN", "BEGIN, within"),
            ("INSERT INTO a VALUES (7, 'new')", "INSERT 0 1, within"),
            ("INSERT INTO t SELECT * FROM a", "INSERT 0 1, within"),
            ("SAVEPOINT one", "SAVEPOINT, within"),
            ("SAVEPOINT two", "SAVEPOINT, within"),
            ("RELEASE two", "RELEASE, within"),
            ("INSERT INTO t VALUES (8, 'later')", "INSERT 0 1, within"),
            ("ROLLBACK TO one", "ROLLBACK, within"),
            (
                "SELECT id FROM t ORDER BY id",
                "gives [id:23], (1), (7), SELECT 2, within",
            ),
            ("COMMIT", "COMMIT, idle"),
            // The tables of the system are those of the space.
            (
                "INSERT INTO t VALUES (9, 'a'), (10, 'm')",
                "INSERT 0 2, idle",
            ),
            (
                "SELECT t.v FROM t JOIN pg_class c ON c.relname = t.v",
                "gives [v:25], (a), SELECT 1, idle",
            ),
            (
                "UPDATE t SET id = 0 FROM pg_class c WHERE c.relname = t.v RETURNING v",
                "gives [v:25], (a), UPDATE 1, idle",
            ),
            ("BEGIN READ ONLY", "BEGIN, within"),
        ];
        follow(&mut client, &script).await;
        let own = Asks::default().copy("COPY t (id) FROM STDIN", "11\n");
        assert_eq!(client.told(own).await, "in 0 [0], COPY 1, within");
        let shared = Asks::default().copy("COPY a (id) FROM STDIN", "11\n");
        assert_eq!(client.told(shared).await, "error 25006, failed");
    });
}

#[test]
fn a_transaction_sees_what_it_wrote_beside_tables_of_the_connection() {
    over(169, async |server| {
        let mut client = Client::of(server).await;
        let joined = "SELECT p.name, t.v FROM person p JOIN t ON t.id = p.id ORDER BY 1";
        let script = [
            (
                "CREATE TABLE person (id INT, name TEXT)",
                "CREATE TABLE, idle",
            ),
            (
                "CREATE TEMP TABLE t AS SELECT 1 AS id, 'mine' AS v",
                "SELECT 1, idle",
            ),
            ("BEGIN", "BEGIN, within"),
            ("INSERT INTO person VALUES (1, 'ann')", "INSERT 0 1, within"),
            (joined, "gives [name:25 v:25], (ann mine), SELECT 1, within"),
            (
                "UPDATE t SET v = p.name FROM person p WHERE p.id = t.id RETURNING t.v",
                "gives [v:25], (ann), UPDATE 1, within",
            ),
            ("ROLLBACK", "ROLLBACK, idle"),
            (joined, "gives [name:25 v:25], SELECT 0, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_table_of_the_connection_goes_back_to_each_savepoint() {
    over(170, async |server| {
        let mut client = Client::of(server).await;
        let all = "SELECT string_agg(id::text, ' ' ORDER BY id) AS s FROM t";
        let script = [
            ("CREATE TEMP TABLE t (id INT)", "CREATE TABLE, idle"),
            ("BEGIN", "BEGIN, within"),
            ("INSERT INTO t VALUES (1)", "INSERT 0 1, within"),
            ("SAVEPOINT a; SAVEPOINT b", "SAVEPOINT, SAVEPOINT, within"),
            ("INSERT INTO t VALUES (2)", "INSERT 0 1, within"),
            ("RELEASE b", "RELEASE, within"),
            ("INSERT INTO t VALUES (3)", "INSERT 0 1, within"),
            (all, "gives [s:25], (1 2 3), SELECT 1, within"),
            ("ROLLBACK TO a", "ROLLBACK, within"),
            (all, "gives [s:25], (1), SELECT 1, within"),
            ("COMMIT", "COMMIT, idle"),
            (all, "gives [s:25], (1), SELECT 1, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

/// One row is in one of two tables of the space at any moment.
#[test]
fn tables_of_the_space_are_read_as_of_one_moment_beside_those_of_the_connection() {
    over(171, async |server| {
        let mut writer = Client::of(server).await;
        let mut reader = Client::of(server).await;
        let made = "CREATE TABLE here (id INT); CREATE TABLE there (id INT); INSERT INTO here \
                    VALUES (1)";
        let there = "CREATE TABLE, CREATE TABLE, INSERT 0 1, idle";
        assert_eq!(writer.sql(made).await, there);
        let own = "CREATE TEMP TABLE t AS SELECT 0 AS n";
        assert_eq!(reader.sql(own).await, "SELECT 1, idle");
        let changes = async {
            for (from, to) in [("here", "there"), ("there", "here")].repeat(8) {
                let change =
                    format!("BEGIN; DELETE FROM {from}; INSERT INTO {to} VALUES (1); COMMIT");
                let done = "BEGIN, DELETE 1, INSERT 0 1, COMMIT, idle";
                assert_eq!(writer.sql(&change).await, done);
            }
        };
        let queries = async {
            for _ in 0..32 {
                let counted = "UPDATE t SET n = (SELECT count(*) FROM here) + (SELECT count(*) \
                               FROM there) RETURNING n";
                let told = "gives [n:23], (1), UPDATE 1, idle";
                assert_eq!(reader.sql(counted).await, told);
            }
        };
        tokio::join!(changes, queries);
    });
}
