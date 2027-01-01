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
                    "H Perhaps you need a different \"DateStyle\" setting.",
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

#[test]
fn what_is_wrong_with_a_value_says_what_is_wanted() {
    over(181, async |server| {
        let mut one = Client::of(server).await;
        let script = [
            (
                "SELECT 'a' LIKE 'b' ESCAPE 'cc'",
                "22025",
                "M invalid escape string",
                Some("H Escape string must be empty or one character."),
            ),
            (
                "SELECT to_date('ab', 'YYYY')",
                "22007",
                "M invalid value \"ab\" for \"YYYY\"",
                Some("D Value must be an integer."),
            ),
            (
                "SELECT to_date('2020 Foo', 'YYYY Mon')",
                "22007",
                "M invalid value \"Foo\" for \"Mon\"",
                Some("D The given value did not match any of the allowed values for this field."),
            ),
            (
                "SELECT to_date('99999999999', 'YYYY')",
                "22008",
                "M value for \"YYYY\" in source string is out of range",
                Some("D Value must be in the range -2147483648 to 2147483647."),
            ),
            (
                "SELECT to_timestamp('13', 'HH12')",
                "22007",
                "M hour \"13\" is invalid for the 12-hour clock",
                Some("H Use the 24-hour clock, or give an hour between 1 and 12."),
            ),
            (
                "SELECT format('%y', 1)",
                "22023",
                "M unrecognized format() type specifier \"y\"",
                Some("H For a single \"%\" use \"%%\"."),
            ),
            (
                "SELECT 9223372036854775807 + 1",
                "22003",
                "M bigint out of range",
                None,
            ),
            (
                "SELECT 2147483647 + 1",
                "22003",
                "M integer out of range",
                None,
            ),
            (
                "SELECT (ARRAY['{1,2'])[1]::int[]",
                "22P02",
                "M malformed array literal: \"{1,2\"",
                Some("D Unexpected end of input."),
            ),
            (
                "SELECT date '2020-01-01' + 2147483647",
                "22008",
                "M date out of range",
                None,
            ),
        ];
        for (sql, code, said, more) in script {
            assert_eq!(one.sql(sql).await, format!("error {code}, idle"), "{sql}");
            let fields: Vec<_> = [Some(said), more].into_iter().flatten().collect();
            assert_eq!(one.fields(sql).await, fields, "{sql}");
        }
        // The same, where it is found in a row.
        let made = one.fields("CREATE TABLE t (id INT PRIMARY KEY, s TEXT)");
        assert_eq!(made.await, Vec::<String>::new());
        let filled = one.fields("INSERT INTO t VALUES (1, 'ab')").await;
        assert_eq!(filled, Vec::<String>::new());
        assert_eq!(
            one.fields("SELECT to_date(s, 'YYYY') FROM t").await,
            [
                "M invalid value \"ab\" for \"YYYY\"",
                "D Value must be an integer."
            ]
        );
    });
}

#[test]
fn what_is_wrong_is_found_where_it_is_said() {
    over(182, async |server| {
        let mut one = Client::of(server).await;
        let made = one.sql("CREATE TABLE t (a INT PRIMARY KEY)").await;
        assert!(!made.contains("error"), "{made}");
        // A `^` is before what is wrong, if anything tells where that is.
        let column = "M column \"nope\" does not exist";
        let missing = "M type \"nope\" does not exist";
        let script = [
            ("CREATE TABLE z (a ^nope)", missing),
            ("SELECT 1;\n CREATE TABLE z (a INT,\n b ^nope);", missing),
            ("ALTER TABLE t ADD b ^nope", missing),
            ("ALTER TABLE t ALTER a TYPE INT USING ^nope;", column),
            ("CREATE TABLE z AS SELECT ^nope FROM t;", column),
            (
                "CREATE TABLE IF NOT EXISTS z AS\n  SELECT a,\n ^nope FROM t",
                column,
            ),
            ("CREATE MATERIALIZED VIEW z AS SELECT ^nope FROM t", column),
            ("CREATE VIEW z AS SELECT ^nope FROM t", column),
            ("EXPLAIN SELECT ^nope FROM t;", column),
            ("SELECT 1; EXPLAIN ANALYZE SELECT ^nope FROM t;", column),
            ("PREPARE p AS SELECT ^nope FROM t;", column),
            (
                "DECLARE c CURSOR WITH HOLD FOR SELECT ^nope FROM t;",
                column,
            ),
            ("COPY (SELECT ^nope FROM t) TO STDOUT;", column),
            // The query of it is not written.
            ("COPY t (nope) TO STDOUT", column),
        ];
        for (marked, said) in script {
            let sql = marked.replace('^', "");
            let mut wanted = vec![said.to_owned()];
            if let Some(before) = marked.find('^') {
                wanted.push(format!("P {}", before + 1));
            }
            assert_eq!(one.fields(&sql).await, wanted, "{marked}");
        }
    });
}

#[test]
fn a_statement_says_what_it_lacks() {
    over(183, async |server| {
        let mut one = Client::of(server).await;
        let script = [
            (
                "SELECT 1 +;",
                "42601",
                "syntax error at or near \";\"",
                Some("H SQL has an expression here."),
            ),
            (
                "SELECT CASE WHEN true THEN ARRAY[1] ELSE ARRAY['a'::text] END",
                "42846",
                "CASE/WHEN could not convert type integer[] to text[]",
                None,
            ),
            (
                "SELECT row_number()",
                "42809",
                "window function row_number requires an OVER clause",
                None,
            ),
            (
                "CREATE TABLE z (a INT PRIMARY KEY, PRIMARY KEY (a))",
                "42P16",
                "multiple primary keys for table \"z\" are not allowed",
                None,
            ),
            (
                "CREATE TABLE z (a INT DEFAULT now())",
                "42804",
                "column \"a\" is of type integer but default expression is of type timestamp with \
                 time zone",
                Some("H You will need to rewrite or cast the expression."),
            ),
        ];
        for (sql, code, said, more) in script {
            assert_eq!(one.sql(sql).await, format!("error {code}, idle"), "{sql}");
            let mut fields = one.fields(sql).await;
            fields.retain(|field| !field.starts_with('P'));
            let wanted: Vec<_> = [Some(format!("M {said}")), more.map(str::to_owned)]
                .into_iter()
                .flatten()
                .collect();
            assert_eq!(fields, wanted, "{sql}");
        }
    });
}
