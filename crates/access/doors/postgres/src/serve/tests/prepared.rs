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
                "application_name = dump, gives [was:25], (dump), SELECT 1, idle",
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
        let seen = "SELECT pg_type_is_visible('mood'::regtype) AS m, \
                    pg_table_is_visible('t'::regclass) AS t, \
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
                 ({=X/oleaph,oleaph=X/oleaph} {=U/oleaph,oleaph=U/oleaph} \
                 {=U/oleaph,oleaph=U/oleaph} {oleaph=rw/oleaph} {oleaph=UC/oleaph} \
                 {oleaph=C/oleaph} {oleaph=U/oleaph} {oleaph=U/oleaph} {oleaph=sA/oleaph} \
                 {oleaph=rwU/oleaph}), SELECT 1, idle",
            ),
            (
                "SELECT rolname, rolcanlogin FROM pg_roles ORDER BY rolcanlogin",
                "gives [rolname:19 rolcanlogin:16], (pg_database_owner f), (me t), SELECT 2, idle",
            ),
            (
                "SELECT pg_get_viewdef('w'::regclass) AS w, \
                 (SELECT pg_get_constraintdef(oid) FROM pg_constraint WHERE conname = 'c') AS c",
                "gives [w:25 c:25], ( SELECT k FROM public.t; CHECK ((v <> 'a)'))), SELECT 1, idle",
            ),
            ("COMMENT ON VIEW public.w IS 'one'", "COMMENT, idle"),
            (
                "SELECT obj_description('w'::regclass, 'pg_class') AS a, \
                 obj_description('w'::regclass, 'pg_type') AS b",
                "gives [a:25 b:25], (one -), SELECT 1, idle",
            ),
            ("CREATE SEQUENCE s", "CREATE SEQUENCE, idle"),
            (
                "SELECT relname, relkind FROM pg_class WHERE relnamespace = 2200 ORDER BY 1",
                "gives [relname:19 relkind:18], (s S), (t r), (t_pkey i), (w v), SELECT 4, idle",
            ),
        ];
        follow(&mut client, &script).await;
    });
}
