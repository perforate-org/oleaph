//! Triggers, as connections have them.

use super::super::client::{Client, over};
use super::super::follow;

#[test]
fn a_trigger_is_told_of_as_postgresql_does() {
    over(194, async |server| {
        let mut client = Client::of(server).await;
        let script = [
            (
                "CREATE TABLE t (id INT PRIMARY KEY, n INT, name TEXT)",
                "CREATE TABLE, idle",
            ),
            (
                "CREATE FUNCTION f() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
                 IF NEW.n = 8 THEN RAISE EXCEPTION 'no %', TG_NAME USING ERRCODE = '23514'; END IF; \
                 IF NEW.n = 9 THEN RETURN NULL; END IF; RETURN NEW; END $$",
                "CREATE FUNCTION, idle",
            ),
            (
                "CREATE TRIGGER a BEFORE INSERT OR UPDATE OF n, name ON t FOR EACH ROW \
                 WHEN (new.n > 3) EXECUTE FUNCTION f('a''b', 2)",
                "CREATE TRIGGER, idle",
            ),
            (
                "CREATE TRIGGER \"B b\" BEFORE UPDATE OR DELETE ON t FOR EACH ROW EXECUTE FUNCTION f()",
                "CREATE TRIGGER, idle",
            ),
            (
                "SELECT pg_get_triggerdef(oid) AS w, pg_get_triggerdef(oid, true) AS s \
                 FROM pg_trigger ORDER BY tgname",
                "gives [w:25 s:25], (CREATE TRIGGER \"B b\" BEFORE DELETE OR UPDATE ON public.t \
                 FOR EACH ROW EXECUTE FUNCTION f() CREATE TRIGGER \"B b\" BEFORE DELETE OR UPDATE \
                 ON t FOR EACH ROW EXECUTE FUNCTION f()), (CREATE TRIGGER a BEFORE INSERT OR \
                 UPDATE OF n, name ON public.t FOR EACH ROW WHEN ((new.n > 3)) EXECUTE FUNCTION \
                 f('a''b', '2') CREATE TRIGGER a BEFORE INSERT OR UPDATE OF n, name ON t \
                 FOR EACH ROW WHEN (new.n > 3) EXECUTE FUNCTION f('a''b', '2')), SELECT 2, idle",
            ),
            (
                "SELECT tgname, tgtype, tgenabled, tgnargs, tgattr, tgargs, tgrelid::regclass AS r, \
                 tgfoid::regproc AS f, tgisinternal AS i FROM pg_trigger ORDER BY tgname",
                "gives [tgname:19 tgtype:21 tgenabled:18 tgnargs:21 tgattr:22 tgargs:17 r:25 f:25 \
                 i:16], (B b 27 O 0  \\x t f f), (a 23 O 2 2 3 \\x612762003200 t f f), SELECT 2, idle",
            ),
            (
                "SELECT trigger_name AS n, event_manipulation AS e, action_order AS o, \
                 action_condition AS c, action_statement AS s FROM information_schema.triggers \
                 WHERE event_object_table = 't' AND action_timing = 'BEFORE' \
                 AND action_orientation = 'ROW' ORDER BY 1, 2",
                "gives [n:19 e:25 o:23 c:25 s:25], (B b DELETE 1 - EXECUTE FUNCTION f()), \
                 (B b UPDATE 1 - EXECUTE FUNCTION f()), \
                 (a INSERT 1 (new.n > 3) EXECUTE FUNCTION f('a''b', '2')), \
                 (a UPDATE 2 (new.n > 3) EXECUTE FUNCTION f('a''b', '2')), SELECT 4, idle",
            ),
            (
                "SELECT relhastriggers AS h FROM pg_class WHERE relname = 't'",
                "gives [h:16], (t), SELECT 1, idle",
            ),
            ("INSERT INTO t VALUES (1, 8, 'a')", "error 23514, idle"),
            (
                "INSERT INTO t VALUES (1, 9, 'a'), (2, 1, 'b')",
                "INSERT 0 1, idle",
            ),
            ("DROP FUNCTION f()", "error 2BP01, idle"),
            (
                "DROP TRIGGER IF EXISTS c ON t",
                "note 00000, DROP TRIGGER, idle",
            ),
            ("DROP TRIGGER c ON t", "error 42704, idle"),
            ("DROP TRIGGER a ON t", "DROP TRIGGER, idle"),
            ("DROP TRIGGER \"B b\" ON t", "DROP TRIGGER, idle"),
            (
                "SELECT relhastriggers AS h FROM pg_class WHERE relname = 't'",
                "gives [h:16], (f), SELECT 1, idle",
            ),
            (
                "CREATE TRIGGER a BEFORE INSERT ON nope FOR EACH ROW EXECUTE FUNCTION f()",
                "error 42P01, idle",
            ),
            (
                "CREATE TRIGGER a BEFORE INSERT ON t FOR EACH ROW EXECUTE FUNCTION nope()",
                "error 42883, idle",
            ),
            ("SELECT f()", "error 0A000, idle"),
        ];
        follow(&mut client, &script).await;
    });
}

#[test]
fn a_trigger_that_is_not_there_is_not_one_of_the_relation() {
    over(195, async |server| {
        let mut client = Client::of(server).await;
        let _made = client.sql("CREATE TABLE t (id INT PRIMARY KEY)").await;
        let _made = client.sql("CREATE VIEW v AS SELECT id FROM t").await;
        for (text, fields) in [
            (
                "DROP TRIGGER IF EXISTS a ON t",
                vec![
                    "V NOTICE",
                    "M trigger \"a\" for relation \"t\" does not exist, skipping",
                ],
            ),
            (
                "DROP TRIGGER a ON t",
                vec!["M trigger \"a\" for table \"t\" does not exist"],
            ),
            (
                "CREATE TRIGGER a BEFORE INSERT ON v FOR EACH ROW EXECUTE FUNCTION f()",
                vec!["M \"v\" is a view", "P 35"],
            ),
        ] {
            assert_eq!(client.fields(text).await, fields, "{text}");
        }
    });
}
