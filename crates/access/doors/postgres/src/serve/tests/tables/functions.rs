//! Functions, as connections have them.

use super::super::client::{Client, over};
use super::super::follow;

#[test]
fn a_function_is_called_by_what_the_client_sends() {
    over(189, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            (
                "CREATE FUNCTION plus(a INT, b INT DEFAULT 1) RETURNS INT LANGUAGE sql \
                 AS 'SELECT a + b'",
                "CREATE FUNCTION, idle",
            ),
            (
                "SELECT plus(2) AS n, plus(b => 3, a => 4) AS m",
                "gives [n:23 m:23], (3 7), SELECT 1, idle",
            ),
            (
                "CREATE FUNCTION plus(a INT, b INT) RETURNS INT LANGUAGE sql AS 'SELECT 1'",
                "error 42723, idle",
            ),
            (
                "CREATE OR REPLACE FUNCTION plus(a INT, b INT) RETURNS INT LANGUAGE sql \
                 AS 'SELECT 1'",
                "error 42P13, idle",
            ),
            (
                "CREATE FUNCTION bad() RETURNS INT LANGUAGE sql AS 'SELECT true'",
                "error 42P13, idle",
            ),
            ("SELECT plus()", "error 42883, idle"),
            ("SELECT nope()", "error 42883, idle"),
            ("DROP FUNCTION nope", "error 42883, idle"),
            (
                "DROP FUNCTION IF EXISTS nope",
                "note 00000, DROP FUNCTION, idle",
            ),
            ("PREPARE more(int) AS SELECT plus($1) AS n", "PREPARE, idle"),
            ("EXECUTE more(9)", "gives [n:23], (10), SELECT 1, idle"),
            // What was prepared calls what is there.
            (
                "CREATE OR REPLACE FUNCTION plus(a INT, b INT DEFAULT 1) RETURNS INT LANGUAGE sql \
                 AS 'SELECT a - b'",
                "CREATE FUNCTION, idle",
            ),
            ("EXECUTE more(9)", "gives [n:23], (8), SELECT 1, idle"),
            (
                "CREATE FUNCTION plus(a TEXT) RETURNS TEXT LANGUAGE sql AS 'SELECT a'",
                "CREATE FUNCTION, idle",
            ),
            ("DROP FUNCTION plus", "error 42725, idle"),
            ("SELECT 'plus'::regproc", "error 42725, idle"),
            ("CREATE VIEW v AS SELECT plus(1) AS n", "CREATE VIEW, idle"),
            ("DROP FUNCTION plus(int, int)", "error 2BP01, idle"),
            (
                "DROP FUNCTION plus(int, int) CASCADE",
                "note 00000, DROP FUNCTION, idle",
            ),
            ("SELECT * FROM v", "error 42P01, idle"),
            ("SELECT plus('x') AS t", "gives [t:25], (x), SELECT 1, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_function_reads_the_tables_of_the_connection_and_of_the_transaction() {
    over(190, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            (
                "CREATE FUNCTION plus(a INT) RETURNS INT LANGUAGE sql AS 'SELECT a + 1'",
                "CREATE FUNCTION, idle",
            ),
            ("CREATE TEMP TABLE mine (a INT)", "CREATE TABLE, idle"),
            ("INSERT INTO mine VALUES (plus(4))", "INSERT 0 1, idle"),
            (
                "SELECT plus(a) AS n FROM mine",
                "gives [n:23], (6), SELECT 1, idle",
            ),
            ("BEGIN", "BEGIN, within"),
            (
                "CREATE FUNCTION twice(a INT) RETURNS INT LANGUAGE sql AS 'SELECT plus(a) + a'",
                "CREATE FUNCTION, within",
            ),
            (
                "SELECT twice(a) AS n FROM mine",
                "gives [n:23], (11), SELECT 1, within",
            ),
            ("INSERT INTO mine VALUES (twice(1))", "INSERT 0 1, within"),
            ("ROLLBACK", "ROLLBACK, idle"),
            ("SELECT twice(1)", "error 42883, idle"),
            ("INSERT INTO mine VALUES (twice(1))", "error 42883, idle"),
            ("CREATE SCHEMA shop", "CREATE SCHEMA, idle"),
            (
                "CREATE TABLE shop.item (id INT PRIMARY KEY, price INT)",
                "CREATE TABLE, idle",
            ),
            (
                "INSERT INTO shop.item VALUES (1, 30), (2, 40)",
                "INSERT 0 2, idle",
            ),
            (
                "CREATE FUNCTION shop.price(which INT) RETURNS INT LANGUAGE sql \
                 AS 'SELECT plus(price) FROM shop.item WHERE id = which'",
                "CREATE FUNCTION, idle",
            ),
            // What it reads is read where that is.
            (
                "UPDATE mine SET a = shop.price(2) WHERE a = 5",
                "UPDATE 1, idle",
            ),
            (
                "PREPARE more(int) AS INSERT INTO mine SELECT i.id FROM shop.item AS i \
                 WHERE i.id = $1 RETURNING shop.price(a) AS p",
                "PREPARE, idle",
            ),
            ("EXECUTE more(1)", "gives [p:23], (31), INSERT 0 1, idle"),
            (
                "SELECT a FROM mine ORDER BY a",
                "gives [a:23], (1), (41), SELECT 2, idle",
            ),
            // One that is made anew is called from then on, and one of ours needs no other.
            (
                "CREATE OR REPLACE FUNCTION plus(a INT) RETURNS INT LANGUAGE sql \
                 AS 'SELECT a + 100'",
                "CREATE FUNCTION, idle",
            ),
            (
                "UPDATE mine SET a = abs(plus(a)) WHERE a = 1 RETURNING a",
                "gives [a:23], (101), UPDATE 1, idle",
            ),
            (
                "CREATE DOMAIN small AS INT CHECK (plus(VALUE) < 110)",
                "CREATE DOMAIN, idle",
            ),
            (
                "CREATE TEMP TABLE other (a INT DEFAULT plus(1), s small, CHECK (plus(a) > 0))",
                "CREATE TABLE, idle",
            ),
            (
                "INSERT INTO other (s) VALUES (3) RETURNING a, s",
                "gives [a:23 s:23], (101 3), INSERT 0 1, idle",
            ),
            ("INSERT INTO other (s) VALUES (10)", "error 23514, idle"),
            ("INSERT INTO other VALUES (-100, 1)", "error 23514, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_function_is_told_of_as_psql_asks() {
    over(191, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            (
                "CREATE TYPE mood AS ENUM ('sad', 'ok')",
                "CREATE TYPE, idle",
            ),
            ("CREATE SCHEMA shop", "CREATE SCHEMA, idle"),
            (
                "CREATE FUNCTION best(a INT, \"B c\" VARCHAR(3) DEFAULT 'x''y', mood DEFAULT 'ok') \
                 RETURNS mood LANGUAGE sql IMMUTABLE STRICT AS 'SELECT $3'",
                "CREATE FUNCTION, idle",
            ),
            (
                "CREATE FUNCTION shop.one() RETURNS BIGINT RETURN 1",
                "CREATE FUNCTION, idle",
            ),
            ("COMMENT ON TYPE mood IS 'how it is'", "COMMENT, idle"),
            (
                "SELECT pg_get_function_arguments(oid) AS a, pg_get_function_result(oid) AS r, \
                 oid::regproc AS n, pg_function_is_visible(oid) AS v FROM pg_proc \
                 WHERE prolang = 14 ORDER BY proname",
                "gives [a:25 r:25 n:25 v:16], \
                 (a integer, \"B c\" character varying DEFAULT 'x''y'::character varying, \
                 mood DEFAULT 'ok'::mood mood best t), ( bigint shop.one f), SELECT 2, idle",
            ),
            (
                "SELECT pg_get_functiondef('best'::regproc) AS d",
                "gives [d:25], (CREATE OR REPLACE FUNCTION public.best(a integer, \
                 \"B c\" character varying DEFAULT 'x''y'::character varying, \
                 mood DEFAULT 'ok'::mood)\n RETURNS mood\n LANGUAGE sql\n IMMUTABLE STRICT\n\
                 AS $function$SELECT $3$function$\n), SELECT 1, idle",
            ),
            (
                "SELECT pg_get_functiondef('shop.one()'::regprocedure) AS d",
                "gives [d:25], (CREATE OR REPLACE FUNCTION shop.one()\n RETURNS bigint\n \
                 LANGUAGE sql\nRETURN 1\n), SELECT 1, idle",
            ),
            (
                "SELECT 'shop.one()'::regprocedure::text AS s, 'best(int,varchar,mood)'::regprocedure \
                 AS b, to_regprocedure('best') IS NULL AS n, to_regclass('nope') AS c, \
                 pg_get_function_identity_arguments('best'::regproc) AS i",
                "gives [s:25 b:25 n:16 c:25 i:25], (shop.one() best(integer,character varying,mood) \
                 t - a integer, \"B c\" character varying, mood), SELECT 1, idle",
            ),
            ("SELECT 'best'::regprocedure", "error 22P02, idle"),
            ("SELECT 'best(int'::regprocedure", "error 22P02, idle"),
            ("SELECT 'best(nope)'::regprocedure", "error 42704, idle"),
            ("SELECT 'best()'::regprocedure", "error 42883, idle"),
            (
                "COMMENT ON FUNCTION shop.one IS 'the first'",
                "COMMENT, idle",
            ),
            (
                "COMMENT ON FUNCTION shop.one(int) IS 'x'",
                "error 42883, idle",
            ),
            (
                "SELECT obj_description('shop.one()'::regprocedure, 'pg_proc') AS d",
                "gives [d:25], (the first), SELECT 1, idle",
            ),
            (
                "SELECT routine_name AS n, data_type AS d, is_deterministic AS i \
                 FROM information_schema.routines ORDER BY 1",
                "gives [n:19 d:25 i:25], (best USER-DEFINED YES), (one bigint NO), SELECT 2, \
                 idle",
            ),
            (
                "SELECT parameter_name AS n, data_type AS d FROM information_schema.parameters \
                 ORDER BY ordinal_position",
                "gives [n:19 d:25], (a integer), (B c character varying), (- USER-DEFINED), \
                 SELECT 3, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_function_that_gives_rows_is_told_of_as_psql_asks() {
    over(192, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            ("CREATE TABLE ft (a INT, b TEXT)", "CREATE TABLE, idle"),
            (
                "CREATE FUNCTION g1(x INT, y TEXT DEFAULT 'k') RETURNS TABLE (a INT, m TEXT) \
                 LANGUAGE sql AS 'SELECT x, y'",
                "CREATE FUNCTION, idle",
            ),
            (
                "CREATE FUNCTION g2() RETURNS SETOF INT LANGUAGE sql AS 'SELECT 1'",
                "CREATE FUNCTION, idle",
            ),
            (
                "CREATE FUNCTION g3() RETURNS SETOF ft LANGUAGE sql AS 'SELECT * FROM ft'",
                "CREATE FUNCTION, idle",
            ),
            (
                "CREATE FUNCTION g4() RETURNS ft LANGUAGE sql AS 'SELECT * FROM ft'",
                "CREATE FUNCTION, idle",
            ),
            (
                "CREATE FUNCTION g5(INT) RETURNS TABLE (a INT) LANGUAGE sql AS 'SELECT $1'",
                "CREATE FUNCTION, idle",
            ),
            (
                "SELECT * FROM g1(4)",
                "gives [a:23 m:25], (4 k), SELECT 1, idle",
            ),
            (
                "SELECT g, ordinality FROM g5(3) WITH ORDINALITY AS g",
                "gives [g:25 ordinality:20], ((3,1) 1), SELECT 1, idle",
            ),
            (
                "SELECT pg_get_function_result(oid) AS r, prorettype::regtype AS t, \
                 proretset AS s, prorows AS n FROM pg_proc WHERE prolang = 14 ORDER BY proname",
                "gives [r:25 t:25 s:16 n:700], (TABLE(a integer, m text) record t 1000), \
                 (SETOF integer integer t 1000), (SETOF ft ft t 1000), (ft ft f 0), \
                 (TABLE(a integer) integer t 1000), SELECT 5, idle",
            ),
            (
                "SELECT pg_get_function_arguments(oid) AS a, proallargtypes AS t, \
                 proargmodes AS m, proargnames AS n FROM pg_proc \
                 WHERE prolang = 14 AND proallargtypes IS NOT NULL ORDER BY proname",
                "gives [a:25 t:1028 m:1009 n:1009], \
                 (x integer, y text DEFAULT 'k'::text {23,25,23,25} {i,i,t,t} {x,y,a,m}), \
                 (integer {23,23} {i,t} {\"\",a}), SELECT 2, idle",
            ),
            (
                "SELECT pg_get_functiondef('g1'::regproc) AS d",
                "gives [d:25], (CREATE OR REPLACE FUNCTION public.g1(x integer, \
                 y text DEFAULT 'k'::text)\n RETURNS TABLE(a integer, m text)\n LANGUAGE sql\n\
                 AS $function$SELECT x, y$function$\n), SELECT 1, idle",
            ),
            (
                "SELECT routine_name AS n, data_type AS d, type_udt_schema AS s, \
                 type_udt_name AS u FROM information_schema.routines ORDER BY 1",
                "gives [n:19 d:25 s:19 u:19], (g1 record pg_catalog record), \
                 (g2 integer pg_catalog int4), (g3 USER-DEFINED public ft), \
                 (g4 USER-DEFINED public ft), (g5 integer pg_catalog int4), SELECT 5, idle",
            ),
            (
                "SELECT parameter_name AS n, parameter_mode AS m, ordinal_position AS o \
                 FROM information_schema.parameters ORDER BY specific_name, ordinal_position",
                "gives [n:19 m:25 o:23], (x IN 1), (y IN 2), (a OUT 3), (m OUT 4), (- IN 1), \
                 (a OUT 2), SELECT 6, idle",
            ),
            ("DROP TABLE ft", "error 2BP01, idle"),
            (
                "CREATE FUNCTION g6() RETURNS TABLE (a INT, b INT) LANGUAGE sql AS 'SELECT 1'",
                "error 42P13, idle",
            ),
            (
                "CREATE FUNCTION g6() RETURNS TABLE (a INT, a INT) LANGUAGE sql \
                 AS 'SELECT 1, 2'",
                "error 42P13, idle",
            ),
            (
                "CREATE OR REPLACE FUNCTION g1(x INT, y TEXT DEFAULT 'k') \
                 RETURNS TABLE (a INT, n TEXT) LANGUAGE sql AS 'SELECT x, y'",
                "error 42P13, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_function_in_steps_says_what_is_wrong_as_postgresql_does() {
    over(193, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            (
                "CREATE TABLE item (no INT PRIMARY KEY, size INT)",
                "CREATE TABLE, idle",
            ),
            ("INSERT INTO item VALUES (1, 10)", "INSERT 0 1, idle"),
            (
                "CREATE FUNCTION part(a INT, b INT) RETURNS INT LANGUAGE plpgsql AS $$ \
                 DECLARE s INT; BEGIN \
                 IF b = 0 THEN RAISE EXCEPTION 'no %', a USING errcode = 'AB123', \
                 detail = 'of it', hint = 'say more'; END IF; \
                 SELECT size INTO s FROM item WHERE no = a; \
                 IF NOT FOUND THEN RAISE no_data_found; END IF; \
                 RETURN s / b; END $$",
                "CREATE FUNCTION, idle",
            ),
            (
                "SELECT part(1, 3) AS n",
                "gives [n:23], (3), SELECT 1, idle",
            ),
            ("SELECT part(1, 0)", "error AB123, idle"),
            ("SELECT part(2, 1)", "error P0002, idle"),
            (
                "CREATE FUNCTION bad() RETURNS INT LANGUAGE plpgsql AS 'BEGIN x := 1; RETURN 1; END'",
                "error 42601, idle",
            ),
            (
                "CREATE FUNCTION bad() RETURNS INT LANGUAGE plpgsql \
                 AS 'DECLARE c CONSTANT INT := 1; BEGIN c := 2; RETURN c; END'",
                "error 22005, idle",
            ),
            (
                "CREATE FUNCTION bad() RETURNS INT LANGUAGE plpgsql AS 'BEGIN NULL; END'",
                "CREATE FUNCTION, idle",
            ),
            ("SELECT bad()", "error 2F005, idle"),
            (
                "SELECT l.lanname AS l, p.prosrc AS s FROM pg_proc p \
                 JOIN pg_language l ON l.oid = p.prolang WHERE p.proname = 'bad'",
                "gives [l:19 s:25], (plpgsql BEGIN NULL; END), SELECT 1, idle",
            ),
            (
                "SELECT pg_get_functiondef('bad'::regproc) AS d",
                "gives [d:25], (CREATE OR REPLACE FUNCTION public.bad()\n RETURNS integer\n \
                 LANGUAGE plpgsql\nAS $function$BEGIN NULL; END$function$\n), SELECT 1, idle",
            ),
            (
                "SELECT routine_body AS b, external_language AS l, routine_definition AS d \
                 FROM information_schema.routines WHERE routine_name = 'bad'",
                "gives [b:25 l:25 d:25], (EXTERNAL PLPGSQL BEGIN NULL; END), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &script).await;
        let told = client.fields("SELECT part(1, 0)").await;
        assert_eq!(told, ["M no 1", "D of it", "H say more"]);
    });
}

#[test]
fn a_function_that_gives_rows_says_what_is_wrong_as_postgresql_does() {
    over(197, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            (
                "CREATE FUNCTION pairs(a INT) RETURNS TABLE (n INT, t TEXT) LANGUAGE plpgsql \
                 AS $$ BEGIN n := a; RETURN NEXT; RETURN QUERY SELECT 2, 'x'; END $$",
                "CREATE FUNCTION, idle",
            ),
            (
                "SELECT * FROM pairs(1)",
                "gives [n:23 t:25], (1 -), (2 x), SELECT 2, idle",
            ),
            (
                "CREATE FUNCTION part() RETURNS INT[] LANGUAGE plpgsql \
                 AS $$ DECLARE b INT[]; BEGIN b[1] := 3; b[NULL] := 4; RETURN b; END $$",
                "CREATE FUNCTION, idle",
            ),
            ("SELECT part()", "error 22004, idle"),
        ];
        follow(&mut client, &script).await;
        for (returns, body, state, said) in [
            (
                "TABLE (a INT, b INT)",
                "RETURN QUERY SELECT 1",
                "42804",
                &[
                    "M structure of query does not match function result type",
                    "D Number of returned columns (1) does not match expected column count (2).",
                ][..],
            ),
            (
                "SETOF INT",
                "RETURN QUERY SELECT 'x'::text",
                "42804",
                &[
                    "M structure of query does not match function result type",
                    "D Returned type text does not match expected type integer in column \"\" (position 1).",
                ],
            ),
            (
                "SETOF INT",
                "RETURN 1",
                "42804",
                &[
                    "M RETURN cannot have a parameter in function returning set",
                    "H Use RETURN NEXT or RETURN QUERY.",
                ],
            ),
            (
                "INT",
                "RETURN NEXT 1",
                "42804",
                &["M cannot use RETURN NEXT in a non-SETOF function"],
            ),
        ] {
            let text = format!(
                "CREATE FUNCTION bad() RETURNS {returns} LANGUAGE plpgsql AS $$ BEGIN {body}; END $$"
            );
            assert_eq!(
                client.sql(&text).await,
                format!("error {state}, idle"),
                "{body}"
            );
            let mut told = client.fields(&text).await;
            told.retain(|field| !field.starts_with('P'));
            assert_eq!(told, said, "{body}");
        }
    });
}
