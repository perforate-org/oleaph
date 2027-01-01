//! Statements that SQL itself prepares, and what a dump says besides rows.

use super::client::{Asks, Client, over};
use super::{fill, follow};

#[test]
fn a_statement_is_prepared_and_run_by_its_name() {
    over(90, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let script = [
            (
                "PREPARE of (int, text) AS SELECT k, $2 AS t FROM t WHERE k = $1",
                "PREPARE, idle",
            ),
            (
                "EXECUTE of (2, 'x')",
                "gives [k:23 t:25], (2 x), SELECT 1, idle",
            ),
            // What it takes is worked out, and is of the types that it says.
            (
                "EXECUTE of ('1', 3 + 4)",
                "gives [k:23 t:25], (1 7), SELECT 1, idle",
            ),
            (
                "EXECUTE of (NULL, NULL)",
                "gives [k:23 t:25], SELECT 0, idle",
            ),
            ("EXECUTE of (1)", "error 42601, idle"),
            ("EXECUTE of", "error 42601, idle"),
            ("EXECUTE of ('one', 'x')", "error 22P02, idle"),
            ("EXECUTE other", "error 26000, idle"),
            ("PREPARE of AS SELECT 1", "error 42P05, idle"),
            ("PREPARE nothing (none) AS SELECT 1", "error 42704, idle"),
            (
                "PREPARE made AS CREATE TABLE u (k INT)",
                "error 42601, idle",
            ),
            (
                "PREPARE add AS INSERT INTO t VALUES ($1, $2)",
                "PREPARE, idle",
            ),
            (
                "BEGIN; EXECUTE add (3, 'three'); EXECUTE of (3, ''); ROLLBACK; \
                 SELECT count(*) AS n FROM t",
                "BEGIN, INSERT 0 1, gives [k:23 t:25], (3 ), SELECT 1, ROLLBACK, \
                 gives [n:20], (2), SELECT 1, idle",
            ),
            ("DEALLOCATE of", "DEALLOCATE, idle"),
            ("EXECUTE of (1, 'x')", "error 26000, idle"),
        ];
        follow(&mut client, &script).await;
        // One that a client prepares otherwise is run by its name too, and so
        // is one that it runs so itself.
        let parsed = Asks::default().parse("kept", "SELECT $1 AS a", &[23]);
        assert_eq!(client.told(parsed.sync()).await, "parsed, idle");
        assert_eq!(
            client.sql("EXECUTE kept (5)").await,
            "gives [a:23], (5), SELECT 1, idle"
        );
        assert_eq!(
            client
                .told(Asks::default().run("EXECUTE kept (6)", &[]).sync())
                .await,
            "parsed, bound, (6), SELECT 1, idle"
        );
    });
}

#[test]
fn what_is_asked_goes_by_the_types_that_a_client_says() {
    over(142, async |server| {
        let mut client = Client::of(server).await;
        let made = "CREATE TABLE day (d DATE, tz TIMESTAMPTZ); \
                    INSERT INTO day VALUES ('2024-05-06', '2024-05-06 10:00+00')";
        assert_eq!(client.sql(made).await, "CREATE TABLE, INSERT 0 1, idle");
        for (sql, oid, value, expected) in [
            // A date less a number of days, a date, or a span of time.
            (
                "d - $1",
                23,
                "2",
                "[23], gives [a:1082], bound, (2024-05-04)",
            ),
            (
                "d - $1",
                1082,
                "2024-05-01",
                "[1082], gives [a:23], bound, (5)",
            ),
            (
                "d - $1",
                1186,
                "1 day",
                "[1186], gives [a:1114], bound, (2024-05-05 00:00:00)",
            ),
            (
                "d - $1",
                0,
                "2024-05-01",
                "[1082], gives [a:23], bound, (5)",
            ),
            // That it is a text says nothing.
            (
                "nullif(d, $1)",
                25,
                "2024-05-06",
                "[25], gives [a:1082], bound, (-)",
            ),
            ("left('abc', $1)", 0, "2", "[23], gives [a:25], bound, (ab)"),
            ("7 / $1", 23, "2", "[23], gives [a:23], bound, (3)"),
            (
                "greatest(tz, $1)",
                1184,
                "2025-01-01 00:00+00",
                "[1184], gives [a:1184], bound, (2025-01-01 00:00:00+00)",
            ),
            (
                "tz > $1",
                1184,
                "2024-05-06 19:30+09",
                "[1184], gives [a:16], bound, (f)",
            ),
        ] {
            let asks = Asks::default().parse("", &format!("SELECT {sql} AS a FROM day"), &[oid]);
            let asks = asks.describe("S").bind(("", ""), &[Some(value)]);
            let told = client.told(asks.execute("", 0).sync()).await;
            let expected = format!("parsed, takes {expected}, SELECT 1, idle");
            assert_eq!(told, expected, "{sql} of {oid}");
        }
    });
}

#[test]
fn a_dump_says_whose_things_are_and_that_they_stay() {
    over(91, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let script = [
            ("CREATE SEQUENCE s", "CREATE SEQUENCE, idle"),
            ("ALTER TABLE public.t OWNER TO me", "ALTER TABLE, idle"),
            (
                "ALTER SEQUENCE s OWNER TO CURRENT_USER",
                "ALTER SEQUENCE, idle",
            ),
            ("ALTER SCHEMA public OWNER TO me", "ALTER SCHEMA, idle"),
            ("ALTER TABLE t OWNER TO other", "error 42704, idle"),
            ("ALTER TABLE none OWNER TO me", "error 42P01, idle"),
            ("LOCK TABLE t IN ACCESS SHARE MODE", "error 25P01, idle"),
            ("BEGIN", "BEGIN, within"),
            ("LOCK TABLE t IN ACCESS SHARE MODE", "LOCK TABLE, within"),
            (
                "LOCK TABLE t, none IN ACCESS SHARE MODE",
                "error 42P01, failed",
            ),
            ("LOCK TABLE t IN ACCESS SHARE MODE", "error 25P02, failed"),
            ("ROLLBACK", "ROLLBACK, idle"),
            (
                "SELECT set_config(name, 'view', false) AS was FROM pg_settings \
                 WHERE name = 'restrict_nonsystem_relation_kind'",
                "gives [was:25], SELECT 0, idle",
            ),
            (
                "SELECT set_config(name, 'dump', false) AS was FROM pg_settings \
                 WHERE name = 'application_name'",
                "gives [was:25], (dump), SELECT 1, application_name = dump, idle",
            ),
            (
                "SELECT acldefault('r', relowner) AS r, acldefault('d', 10) AS d, \
                 acldefault('c', 10) AS c, acldefault('s', NULL) AS s \
                 FROM pg_class WHERE relname = 't'",
                "gives [r:1009 d:1009 c:1009 s:1009], \
                 ({me=arwdDxt/me} {=Tc/me,me=CTc/me} {} -), SELECT 1, idle",
            ),
            (
                "SELECT last_value, is_called FROM s",
                "gives [last_value:20 is_called:16], (1 f), SELECT 1, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_dump_finds_what_columns_and_indexes_are_computed_by() {
    over(130, async |server| {
        let mut client = Client::of(server).await;
        let indexes = "SELECT pg_get_indexdef('one'::regclass) AS d, \
                       pg_get_expr(indpred, indrelid) AS p FROM pg_index \
                       WHERE indexrelid = 'one'::regclass";
        // A dump has brackets around each, and no more once it is read again.
        let one = "gives [d:25 p:25], (CREATE UNIQUE INDEX one ON public.item USING btree \
                   (lower(name)) WHERE (n > 1) (n > 1)), SELECT 1, idle";
        let script = [
            (
                "CREATE TABLE item (name TEXT, n INT, twice INT GENERATED ALWAYS AS ((n * 2)) STORED)",
                "CREATE TABLE, idle",
            ),
            (
                "SELECT attgenerated AS g, pg_get_expr(adbin, adrelid) AS e FROM pg_attribute \
                 JOIN pg_attrdef ON adrelid = attrelid AND adnum = attnum \
                 WHERE attrelid = 'item'::regclass",
                "gives [g:18 e:25], (s (n * 2)), SELECT 1, idle",
            ),
            (
                "CREATE UNIQUE INDEX one ON item (lower(name)) WHERE n > 1",
                "CREATE INDEX, idle",
            ),
            (indexes, one),
            ("DROP INDEX one", "DROP INDEX, idle"),
            ("INSERT INTO item VALUES ('a', 2)", "INSERT 0 1, idle"),
            ("COPY item (twice) TO STDOUT", "error 42P10, idle"),
            (
                "CREATE VIEW doubled AS SELECT twice FROM item",
                "CREATE VIEW, idle",
            ),
            (
                "COPY doubled (twice) TO STDOUT",
                "out 0 [0], \"4\\n\", all, COPY 1, idle",
            ),
            (
                "CREATE UNIQUE INDEX one ON item (lower(name)) WHERE ((n > 1))",
                "CREATE INDEX, idle",
            ),
            (indexes, one),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_dump_finds_what_is_there() {
    over(92, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let seen = "SELECT pg_type_is_visible('public.mood'::regtype) AS m, \
                    pg_table_is_visible('public.t'::regclass) AS t, \
                    pg_table_is_visible('pg_class'::regclass) AS c";
        let script = [
            ("CREATE TYPE mood AS ENUM ('ok')", "CREATE TYPE, idle"),
            ("CREATE VIEW w AS SELECT k FROM t", "CREATE VIEW, idle"),
            (
                "ALTER TABLE t ADD CONSTRAINT c CHECK ((v <> 'a)'))",
                "ALTER TABLE, idle",
            ),
            (seen, "gives [m:16 t:16 c:16], (t t t), SELECT 1, idle"),
            ("SET search_path = ''", "SET, idle"),
            (seen, "gives [m:16 t:16 c:16], (f f t), SELECT 1, idle"),
            (
                "SELECT acldefault('f', 10) AS f, acldefault('l', 10) AS l, \
                 acldefault('T', 10) AS t, acldefault('L', 10) AS o, \
                 acldefault('n', 10) AS n, acldefault('t', 10) AS s, \
                 acldefault('F', 10) AS w, acldefault('S', 10) AS r, \
                 acldefault('p', 10) AS p, acldefault('s', 10) AS q",
                "gives [f:1009 l:1009 t:1009 o:1009 n:1009 s:1009 w:1009 r:1009 p:1009 q:1009], \
                 ({=X/me,me=X/me} {=U/me,me=U/me} \
                 {=U/me,me=U/me} {me=rw/me} {me=UC/me} \
                 {me=C/me} {me=U/me} {me=U/me} {me=sA/me} \
                 {me=rwU/me}), SELECT 1, idle",
            ),
            (
                "SELECT rolname, rolcanlogin FROM pg_roles ORDER BY rolcanlogin",
                "gives [rolname:19 rolcanlogin:16], (pg_database_owner f), (me t), SELECT 2, idle",
            ),
            (
                "SELECT pg_get_viewdef('public.w'::regclass) AS w, \
                 (SELECT pg_get_constraintdef(oid) FROM pg_constraint WHERE conname = 'c') AS c",
                "gives [w:25 c:25], ( SELECT k FROM public.t; CHECK ((v <> 'a)'))), SELECT 1, idle",
            ),
            ("COMMENT ON VIEW public.w IS 'one'", "COMMENT, idle"),
            (
                "SELECT obj_description('public.w'::regclass, 'pg_class') AS a, \
                 obj_description('public.w'::regclass, 'pg_type') AS b",
                "gives [a:25 b:25], (one -), SELECT 1, idle",
            ),
            ("CREATE SEQUENCE s", "error 3F000, idle"),
            ("CREATE SEQUENCE public.s", "CREATE SEQUENCE, idle"),
            (
                "SELECT relname, relkind FROM pg_class WHERE relnamespace = 2200 ORDER BY 1",
                "gives [relname:19 relkind:18], (s S), (t r), (t_pkey i), (w v), SELECT 4, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_materialized_view_is_told_of_as_postgresql_does() {
    over(163, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let script = [
            (
                "CREATE MATERIALIZED VIEW m AS SELECT k FROM t",
                "SELECT 2, idle",
            ),
            (
                "CREATE MATERIALIZED VIEW n AS SELECT k FROM m WITH NO DATA",
                "CREATE MATERIALIZED VIEW, idle",
            ),
            ("SELECT * FROM n", "error 55000, idle"),
            ("INSERT INTO m VALUES (3)", "error 42809, idle"),
            ("DROP TABLE m", "error 42809, idle"),
            ("DROP MATERIALIZED VIEW m", "error 2BP01, idle"),
            ("INSERT INTO t VALUES (3, 'x')", "INSERT 0 1, idle"),
            (
                "REFRESH MATERIALIZED VIEW m; REFRESH MATERIALIZED VIEW CONCURRENTLY n",
                "REFRESH MATERIALIZED VIEW, REFRESH MATERIALIZED VIEW, idle",
            ),
            (
                "SELECT count(*) FROM n",
                "gives [count:20], (3), SELECT 1, idle",
            ),
            (
                "BEGIN; ALTER MATERIALIZED VIEW n RENAME TO o; DROP MATERIALIZED VIEW o; COMMIT",
                "BEGIN, ALTER MATERIALIZED VIEW, DROP MATERIALIZED VIEW, COMMIT, idle",
            ),
            (
                "SELECT matviewname, ispopulated FROM pg_matviews",
                "gives [matviewname:19 ispopulated:16], (m t), SELECT 1, idle",
            ),
            ("CREATE TEMP TABLE own (a INT)", "CREATE TABLE, idle"),
            (
                "CREATE MATERIALIZED VIEW x AS SELECT a FROM own",
                "error 42P01, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_table_is_made_of_the_rows_of_a_query_that_takes_something() {
    over(143, async |server| {
        let mut client = Client::of(server).await;
        fill(&mut client).await;
        let script = [
            ("CREATE TABLE u AS SELECT * FROM t", "SELECT 2, idle"),
            ("SELECT k + 1 AS k INTO TABLE w FROM u", "SELECT 2, idle"),
            (
                "CREATE TABLE x AS SELECT * FROM t WITH NO DATA",
                "CREATE TABLE AS, idle",
            ),
            (
                "CREATE TABLE IF NOT EXISTS u AS SELECT 1 AS k",
                "note 00000, CREATE TABLE AS, idle",
            ),
            ("CREATE TABLE u AS SELECT 1 AS k", "error 42P07, idle"),
            (
                "BEGIN; CREATE TABLE y AS SELECT current_user::text AS who; SELECT who FROM y; \
                 ROLLBACK",
                "BEGIN, SELECT 1, gives [who:25], (me), SELECT 1, ROLLBACK, idle",
            ),
            (
                "BEGIN READ ONLY; CREATE TABLE y AS SELECT 1 AS k",
                "BEGIN, error 25006, failed",
            ),
            ("ROLLBACK", "ROLLBACK, idle"),
        ];
        follow(&mut client, &script).await;
        let made = "CREATE TABLE y AS SELECT v, $1 AS more FROM t WHERE k = $2 + 1";
        let asked = Asks::default().parse("made", made, &[20]);
        assert_eq!(client.told(asked.sync()).await, "parsed, idle");
        let run = Asks::default().run(made, &[Some("7"), Some("1")]).sync();
        let told = client.told(run).await;
        assert!(told.ends_with("SELECT 1, idle"), "{told}");
        assert_eq!(
            client.sql("SELECT v, more FROM y").await,
            "gives [v:25 more:25], (two 7), SELECT 1, idle"
        );
    });
}

#[test]
fn a_table_is_made_like_one_that_names_are_looked_for_in() {
    over(144, async |server| {
        let mut client = Client::of(server).await;
        let made = "CREATE TABLE copy (LIKE t INCLUDING ALL, more INT)";
        let script = [
            (
                "CREATE SCHEMA s; CREATE TABLE s.t (id SERIAL PRIMARY KEY, a TEXT)",
                "CREATE SCHEMA, CREATE TABLE, idle",
            ),
            (made, "error 42P01, idle"),
            ("SET search_path = s", "SET, idle"),
            (made, "CREATE TABLE, idle"),
            (
                "INSERT INTO s.copy (more) VALUES (5) RETURNING id",
                "gives [id:23], (1), INSERT 0 1, idle",
            ),
            (
                "INSERT INTO t (a) VALUES ('x') RETURNING id",
                "gives [id:23], (2), INSERT 0 1, idle",
            ),
            (made, "error 42P07, idle"),
            (
                "BEGIN; CREATE TABLE other (LIKE copy); SELECT more FROM other; ROLLBACK",
                "BEGIN, CREATE TABLE, gives [more:23], SELECT 0, ROLLBACK, idle",
            ),
        ];
        follow(&mut client, &script).await;
        let other = "CREATE TABLE other (LIKE t)";
        let run = Asks::default().run(other, &[]).sync();
        let told = client.told(run).await;
        assert!(told.ends_with("CREATE TABLE, idle"), "{told}");
    });
}
