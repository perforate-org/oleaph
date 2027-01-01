//! Where in what a client sent it is told that something is wrong.

use super::super::client::{Asks, Client, over};

/// What is asked by `marked`, without the `^` that is before what is wrong with
/// it, and which character that is, from 1.
fn unmarked(marked: &str) -> (String, Option<String>) {
    let before = marked.split_once('^').map(|(before, _)| before);
    let place = before.map(|before| format!("P {}", before.chars().count().saturating_add(1)));
    (marked.replace('^', ""), place)
}

/// Of `fields`, the one that says where something is wrong.
fn place(fields: Vec<String>) -> Option<String> {
    fields.into_iter().find(|field| field.starts_with("P "))
}

#[test]
fn a_client_is_told_which_character_is_wrong() {
    over(175, async |server| {
        let mut one = Client::of(server).await;
        let made = one.fields("CREATE TABLE t (id INT PRIMARY KEY, s TEXT)");
        assert_eq!(made.await, Vec::<String>::new());
        for marked in [
            "SELECT ^nocol FROM t",
            "SELECT 'é' AS \"ü\",\n\n  id, ^nocol\nFROM t",
            "  /* é */ SELECT ^nocol FROM t;",
            "SELECT 'é'; SELECT 1;\n SELECT ^nocol FROM t; SELECT 2",
            "SELECT 1 wrong ^2",
            "SELECT 1 +^",
            "SELECT 1; SELECT ^'é",
            "INSERT INTO t (id, ^nocol) VALUES (1, 2)",
            "UPDATE t SET id = ^nocol",
            "DELETE FROM t WHERE ^nocol = 1",
            "EXPLAIN SELECT ^nocol FROM t",
            "PREPARE p AS SELECT ^nocol FROM t",
            "SELECT 1; EXPLAIN (COSTS OFF)\n SELECT id,\n ^nocol FROM t",
            // Nothing of what was sent tells these.
            "SELECT 1/0",
            "INSERT INTO t (id) VALUES (NULL)",
            "DO $$ BEGIN PERFORM nocol FROM t; END $$",
        ] {
            let (sql, wanted) = unmarked(marked);
            assert_eq!(place(one.fields(&sql).await), wanted, "{marked}");
        }
        let (sql, wanted) = unmarked("BEGIN; DECLARE c CURSOR FOR SELECT ^nocol FROM t");
        assert_eq!(place(one.fields(&sql).await), wanted);
        let _over = one.sql("ROLLBACK").await;
    });
}

#[test]
fn what_is_wrong_is_found_in_what_is_prepared_and_after_rows() {
    over(176, async |server| {
        let mut one = Client::of(server).await;
        let made = one.fields("CREATE TABLE t (id INT PRIMARY KEY, s TEXT)");
        assert_eq!(made.await, Vec::<String>::new());
        let (prepared, there) = unmarked(" SELECT ^nocol FROM t WHERE id = $1");
        let parse = Asks::default().parse("", &prepared, &[]).sync();
        assert_eq!(place(one.fields_of(parse).await), there);
        let (copy, after) = unmarked("COPY t FROM STDIN; SELECT 'é', ^nocol FROM t");
        let copy = Asks::default().copy(&copy, "1\ta\n");
        assert_eq!(place(one.fields_of(copy).await), after);
        // Its columns are asked for by a statement that the client did not send.
        let own = one.fields("CREATE TEMP TABLE own (id INT)");
        assert_eq!(own.await, Vec::<String>::new());
        let (sql, wanted) = unmarked("SELECT id, ^nocol FROM own");
        assert_eq!(place(one.fields(&sql).await), wanted);
    });
}

#[test]
fn a_client_is_told_what_else_it_may_mean() {
    over(177, async |server| {
        let mut one = Client::of(server).await;
        let made = one.fields("CREATE TABLE t (id INT PRIMARY KEY, s TEXT)");
        assert_eq!(made.await, Vec::<String>::new());
        let script: [(&str, &[&str]); 2] = [
            (
                "SELECT t.id FROM t AS a",
                &[
                    "M invalid reference to FROM-clause entry for table \"t\"",
                    "H Perhaps you meant to reference the table alias \"a\".",
                    "P 8",
                ],
            ),
            (
                "SELECT sum(s) FROM t",
                &[
                    "M function sum(text) does not exist",
                    "H No function matches the given name and argument types. \
                     You might need to add explicit type casts.",
                    "P 8",
                ],
            ),
        ];
        for (sql, fields) in script {
            assert_eq!(one.fields(sql).await, fields, "{sql}");
        }
    });
}
