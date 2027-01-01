//! What a client is told of values that are of other types than what is asked of them, and of
//! statements that are given other parameters than they take.

use super::super::client::{Asks, Client, over};

const NO_OPERATOR: &str = "H No operator matches the given name and argument types. \
                           You might need to add explicit type casts.";

/// Has `one` send each statement of `script`, of which it is told the fields beside it.
async fn told(one: &mut Client, script: &[(&str, &[&str])]) {
    for (sql, fields) in script {
        assert_eq!(one.fields(sql).await, *fields, "{sql}");
    }
}

#[test]
fn values_of_other_types_are_refused_as_postgresql_refuses_them() {
    over(178, async |server| {
        let mut one = Client::of(server).await;
        let made = one.fields("CREATE TABLE t (id INT PRIMARY KEY, s TEXT, d DATE)");
        assert_eq!(made.await, Vec::<String>::new());
        let script: &[(&str, &[&str])] = &[
            (
                "SELECT id = s FROM t",
                &[
                    "M operator does not exist: integer = text",
                    NO_OPERATOR,
                    "P 11",
                ],
            ),
            (
                "SELECT -s FROM t",
                &[
                    "M operator does not exist: - text",
                    "H No operator matches the given name and argument type. \
                     You might need to add an explicit type cast.",
                    "P 8",
                ],
            ),
            (
                "INSERT INTO t (id, d) VALUES (1, 2)",
                &[
                    "M column \"d\" is of type date but expression is of type integer",
                    "H You will need to rewrite or cast the expression.",
                    "P 34",
                ],
            ),
            (
                "SELECT 1 WHERE 2",
                &[
                    "M argument of WHERE must be type boolean, not type integer",
                    "P 16",
                ],
            ),
            // No row is there to be compared, and each is told of.
            (
                "SELECT id FROM t WHERE id = 'x'",
                &["M invalid input syntax for type integer: \"x\"", "P 29"],
            ),
            (
                "UPDATE t SET d = '2020-13-01'",
                &[
                    "M date/time field value out of range: \"2020-13-01\"",
                    "P 18",
                ],
            ),
        ];
        told(&mut one, script).await;
        assert_eq!(
            one.sql("SELECT id FROM t WHERE id = 'x'").await,
            "error 22P02, idle"
        );
        assert_eq!(one.sql("SELECT 1 LIMIT -1").await, "error 2201W, idle");
        assert_eq!(one.sql("SELECT 1 OFFSET -1").await, "error 2201X, idle");
    });
}

#[test]
fn a_column_does_not_get_a_type_that_its_condition_is_not_of() {
    over(179, async |server| {
        let mut one = Client::of(server).await;
        let made = one.fields("CREATE TABLE t (id INT PRIMARY KEY, n INT CHECK (n > 1))");
        assert_eq!(made.await, Vec::<String>::new());
        // The condition is none that this statement says anywhere.
        let script: &[(&str, &[&str])] = &[(
            "ALTER TABLE t ALTER COLUMN n TYPE TEXT",
            &["M operator does not exist: text > integer", NO_OPERATOR],
        )];
        told(&mut one, script).await;
    });
}

#[test]
fn as_many_parameters_are_given_as_there_are() {
    over(180, async |server| {
        let mut one = Client::of(server).await;
        assert_eq!(
            one.fields("PREPARE p (INT) AS SELECT $1").await,
            Vec::<String>::new()
        );
        let script: &[(&str, &[&str])] = &[
            (
                "EXECUTE p",
                &[
                    "M wrong number of parameters for prepared statement \"p\"",
                    "D Expected 1 parameters but got 0.",
                ],
            ),
            (
                "EXECUTE p (1, 2)",
                &[
                    "M wrong number of parameters for prepared statement \"p\"",
                    "D Expected 1 parameters but got 2.",
                ],
            ),
            ("SELECT $1", &["M there is no parameter $1"]),
        ];
        told(&mut one, script).await;
        assert_eq!(one.sql("SELECT $1").await, "error 42P02, idle");
        let bind = Asks::default().parse("q", "SELECT $1::int", &[]);
        let bind = bind.bind(("", "q"), &[Some("1"), Some("2")]).sync();
        assert_eq!(
            one.fields_of(bind).await,
            ["M bind message supplies 2 parameters, but prepared statement \"q\" requires 1"]
        );
    });
}
