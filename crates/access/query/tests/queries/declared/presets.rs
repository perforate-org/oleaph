//! What columns have by default, as whoever reads the schema is told it.

use oleaph_query::Value;

use super::{Asked, over};

#[test]
fn a_default_is_told_as_it_was_written() {
    over(739, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE TYPE mood AS ENUM ('ok', 'sad')").await;
        asked.does("CREATE SEQUENCE s").await;
        asked.does("CREATE TABLE t (id INTEGER PRIMARY KEY)").await;
        let mut wanted = Vec::new();
        for (name, column, shown) in [
            ("a", "TEXT DEFAULT 'it''s'", Some("'it''s'::text")),
            ("b", "INTEGER DEFAULT -1", Some("'-1'::integer")),
            ("c", "DATE DEFAULT CURRENT_DATE", Some("CURRENT_DATE")),
            ("d", "DATE DEFAULT now()", Some("now()")),
            (
                "e",
                "TEXT DEFAULT concat('a', 'b')",
                Some("concat('a', 'b')"),
            ),
            (
                "f",
                "BIGINT DEFAULT nextval('s')",
                Some("nextval('s'::regclass)"),
            ),
            ("g", "mood DEFAULT 'ok'", Some("'ok'::mood")),
            ("k", "TEXT DEFAULT CURRENT_USER", Some("CURRENT_USER")),
            ("h", "INTEGER DEFAULT NULL", None),
            ("i", "TEXT DEFAULT NULL::text", None),
        ] {
            asked
                .does(&format!("ALTER TABLE t ADD COLUMN {name} {column}"))
                .await;
            let shown = shown.map_or(Value::Null, |shown| Value::Text(shown.to_owned()));
            wanted.push([Value::Text(name.to_owned()), shown]);
        }
        let told = "SELECT a.attname::text, pg_get_expr(d.adbin, d.adrelid) FROM pg_attribute a \
                    LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                    WHERE a.attrelid = 't'::regclass AND a.attnum > 1 ORDER BY a.attnum";
        assert_eq!(asked.sql(told).await, wanted);
        // What is left of a moment is a date.
        asked.does("INSERT INTO t (id) VALUES (1)").await;
        let same = "SELECT c = d, h IS NULL, i IS NULL FROM t";
        assert_eq!(asked.sql(same).await, [vec![Value::Bool(true); 3]]);
        // Only what says when something is becomes something of that kind.
        let time = "ALTER TABLE t ADD COLUMN j TEXT DEFAULT now()";
        asked.sql_fails(time, "a default").await;
        let who = "ALTER TABLE t ADD COLUMN j UUID DEFAULT CURRENT_USER";
        asked.sql_fails(who, "a default").await;
        // Nobody says who asks here.
        let by = "SELECT k IS NULL FROM t";
        assert_eq!(asked.sql(by).await, [[Value::Bool(true)]]);
    });
}

#[test]
fn an_update_puts_a_default_back() {
    over(741, async |cluster| {
        let asked = Asked(cluster);
        for change in [
            "CREATE SEQUENCE \"Odd one\"",
            "CREATE TABLE t (id SERIAL PRIMARY KEY, a INTEGER NOT NULL DEFAULT 5, \
             n BIGINT DEFAULT nextval('\"Odd one\"'), u UUID DEFAULT gen_random_uuid(), \
             v UUID DEFAULT uuidv7(), d TIMESTAMPTZ DEFAULT now(), z TEXT)",
            "CREATE EDGE TABLE e (FROM t TO t, w INTEGER DEFAULT 7)",
            "INSERT INTO t (a, z) VALUES (1, 'x'), (2, 'y')",
            "INSERT INTO e (src, dst, w) VALUES (1, 2, 1)",
            "CREATE TABLE was (id INTEGER PRIMARY KEY, u UUID, v UUID)",
            "INSERT INTO was SELECT id, u, v FROM t",
            "UPDATE t SET id = DEFAULT, a = DEFAULT, n = DEFAULT, u = DEFAULT, \
             v = DEFAULT, d = DEFAULT, z = DEFAULT WHERE id = 1",
            "UPDATE t SET u = DEFAULT",
            "UPDATE e SET w = DEFAULT",
        ] {
            asked.does(change).await;
        }
        let long = |number| Value::Int64(number);
        let int = |number| Value::Int32(number);
        let rows = "SELECT id, a, n, z IS NULL FROM t ORDER BY id";
        assert_eq!(
            asked.sql(rows).await,
            [
                [int(2), int(2), long(2), Value::Bool(false)],
                [int(3), int(5), long(3), Value::Bool(true)],
            ]
        );
        // Each row has one of its own, and none has what it had.
        let made = "SELECT count(DISTINCT u), count(d), \
                    (SELECT count(*) FROM t JOIN was ON t.u = was.u OR t.a = 5 AND t.v = was.v) \
                    FROM t";
        assert_eq!(asked.sql(made).await, [[long(2), long(2), long(0)]]);
        assert_eq!(asked.sql("SELECT w FROM e").await, [[int(7)]]);
    });
}

#[test]
fn what_was_to_be_written_has_its_defaults() {
    over(743, async |cluster| {
        let asked = Asked(cluster);
        for change in [
            "CREATE TABLE t (id INTEGER PRIMARY KEY, a INTEGER DEFAULT 5, b INTEGER DEFAULT 6)",
            "INSERT INTO t VALUES (1, 0, 0), (2, 0, 0)",
            "INSERT INTO t (id) VALUES (1), (3) ON CONFLICT (id) DO UPDATE SET a = excluded.a",
            "INSERT INTO t (id, a) VALUES (2, 9) \
             ON CONFLICT (id) DO UPDATE SET a = DEFAULT, b = excluded.a",
        ] {
            asked.does(change).await;
        }
        let rows = asked.sql("SELECT id, a, b FROM t ORDER BY id").await;
        let wanted = [[1, 5, 0], [2, 5, 9], [3, 5, 6]];
        assert_eq!(rows, wanted.map(|row| row.map(Value::Int32)));
        // One that is made for the row is made though the row is there.
        asked
            .does("ALTER TABLE t ADD COLUMN u UUID DEFAULT gen_random_uuid()")
            .await;
        let made = "INSERT INTO t (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET u = excluded.u";
        let told = "SELECT u FROM t WHERE id = 1";
        let before = asked.sql(told).await;
        asked.does(made).await;
        let after = asked.sql(told).await;
        assert!(matches!(after[0][0], Value::Uuid(_)), "{after:?}");
        assert_ne!(before, after);
    });
}
