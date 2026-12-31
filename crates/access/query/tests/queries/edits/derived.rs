//! Tables that are made of the rows of a query.

use std::collections::BTreeMap;

use oleaph_query::{Queries, Text, Value};

use crate::declared::together::Within;
use crate::declared::{Asked, over, told};
use crate::graph::HERE;

/// The rows that `text`, whose parameters are `values`, says that it made.
async fn made(queries: &Queries<'_, oleaph_sim::Cluster>, text: &str, values: &[Value]) -> u64 {
    let values = oleaph_query::numbered(values.iter().cloned());
    let answer = queries.ask(HERE, Text::counted(text), &values).await;
    let answer = answer.unwrap_or_else(|error| panic!("{text}: {error}"));
    assert!(answer.rows().is_empty(), "{text}");
    answer.count().try_into().unwrap()
}

const PEOPLE: [&str; 3] = [
    "CREATE TYPE mood AS ENUM ('ok', 'so so')",
    "CREATE TABLE person (id INT PRIMARY KEY, name VARCHAR(9) NOT NULL, pay NUMERIC(8, 2), \
     feels mood DEFAULT 'ok', tags TEXT[])",
    "INSERT INTO person VALUES (1, 'ann', 10.5, 'so so', '{a,b}'), (2, 'bob', NULL, 'ok', NULL), \
     (3, 'cid', 7, 'ok', '{}')",
];

/// The columns of the table `$1` and what they are of.
fn columns(table: &str) -> String {
    format!(
        "SELECT attname || ' ' || format_type(atttypid, atttypmod) \
         || CASE WHEN attnotnull THEN ' NOT NULL' ELSE '' END \
         FROM pg_attribute WHERE attrelid = '{table}'::regclass AND attnum > 0 ORDER BY attnum"
    )
}

#[test]
fn a_table_is_made_of_the_rows_of_a_query() {
    over(766, async |cluster| {
        let asked = Asked::of(cluster);
        for statement in PEOPLE {
            asked.does(statement).await;
        }
        let queries = Queries::new(cluster);
        let all = "CREATE TABLE copied AS SELECT * FROM person";
        assert_eq!(made(&queries, all, &[]).await, 3);
        // What the values are of goes along, and nothing that was said of them.
        assert_eq!(
            told(&asked, &columns("copied")).await,
            [
                "id integer",
                "name character varying(9)",
                "pay numeric(8,2)",
                "feels mood",
                "tags text[]",
            ]
        );
        let both = "SELECT count(*)::text FROM copied c JOIN person p ON c.id = p.id \
                    WHERE c.name = p.name AND c.feels = p.feels \
                    AND c.pay IS NOT DISTINCT FROM p.pay AND c.tags IS NOT DISTINCT FROM p.tags";
        assert_eq!(told(&asked, both).await, ["3"]);
        asked
            .does("INSERT INTO copied (id) VALUES (1), (NULL)")
            .await;

        let some = "CREATE TABLE paid (who, much) AS SELECT name, pay + $1 AS more, id \
                    FROM person WHERE pay IS NOT NULL";
        assert_eq!(made(&queries, some, &[Value::Int32(1)]).await, 2);
        let rows = "SELECT who || ' ' || much || ' ' || id FROM paid ORDER BY id";
        assert_eq!(told(&asked, rows).await, ["ann 11.50 1", "cid 8.00 3"]);

        let into = "SELECT DISTINCT feels, 'x' AS said INTO moods FROM person ORDER BY 1 DESC";
        assert_eq!(made(&queries, into, &[]).await, 2);
        assert_eq!(
            told(&asked, "SELECT feels || said FROM moods ORDER BY feels").await,
            ["okx", "so sox"]
        );
        let none = "CREATE TABLE bare AS SELECT id FROM person WITH NO DATA";
        assert_eq!(made(&queries, none, &[]).await, 0);
        assert_eq!(told(&asked, &columns("bare")).await, ["id integer"]);
        assert_eq!(told(&asked, "SELECT id::text FROM bare").await, [""; 0]);

        // One that is there stays as it is, or is told of.
        let again = "CREATE TABLE IF NOT EXISTS bare AS SELECT 1 AS id";
        assert_eq!(made(&queries, again, &[]).await, 0);
        assert_eq!(told(&asked, "SELECT id::text FROM bare").await, [""; 0]);
        for (statement, why) in [
            ("CREATE TABLE bare AS SELECT 1 AS id", "bare"),
            ("CREATE TABLE other AS SELECT nope FROM person", "nope"),
            ("CREATE TABLE other AS SELECT * FROM other", "other"),
            ("CREATE TABLE other AS SELECT 1 / 0 AS id", "zero"),
        ] {
            asked.sql_fails(statement, why).await;
        }
        let there = "SELECT relname FROM pg_class WHERE relname = 'other'";
        assert_eq!(told(&asked, there).await, [""; 0]);
    });
}

#[test]
fn a_table_is_made_of_what_a_transaction_did_or_not_at_all() {
    over(767, async |cluster| {
        let asked = Asked::of(cluster);
        for statement in PEOPLE {
            asked.does(statement).await;
        }
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        within
            .does(&[
                "DELETE FROM person WHERE id = 2",
                "CREATE TABLE copied AS SELECT id FROM person",
                "INSERT INTO copied VALUES (9)",
                "CREATE TABLE again AS SELECT max(id) AS most, count(*) AS n FROM copied",
            ])
            .await;
        // Whoever went by the rows that were there has to begin anew.
        let mut late = Within::new(&queries);
        late.does(&["CREATE TABLE late AS SELECT id FROM person"])
            .await;
        within.commit().await;
        late.comes_to_nothing("came first").await;
        let rows = "SELECT most || ' ' || n FROM again";
        assert_eq!(told(&asked, rows).await, ["9 3"]);
        let there = "SELECT relname FROM pg_class WHERE relname IN ('late', 'copied')";
        assert_eq!(told(&asked, there).await, ["copied"]);
    });
}

#[test]
fn a_table_of_rows_is_for_whoever_may_declare_one() {
    over(768, async |cluster| {
        let asked = Asked::of(cluster);
        for statement in PEOPLE {
            asked.does(statement).await;
        }
        let queries = Queries::new(cluster);
        let anyone = queries.by(None);
        let text = Text::sql("CREATE TABLE copied AS SELECT id FROM person");
        let answer = anyone.ask(HERE, text.clone(), &BTreeMap::new()).await;
        assert!(answer.is_err());
        let read = queries.read(HERE, text, &BTreeMap::new()).await;
        assert!(read.is_err());
    });
}

#[test]
fn a_table_is_made_like_another() {
    over(769, async |cluster| {
        let asked = Asked::of(cluster);
        for statement in PEOPLE {
            asked.does(statement).await;
        }
        for statement in [
            "CREATE TABLE \"It's\" (id SERIAL PRIMARY KEY, name TEXT NOT NULL DEFAULT 'x', \
             age INT CONSTRAINT grown CHECK (age > 1), \
             twice INT GENERATED ALWAYS AS (age * 2) STORED, \
             nth INT GENERATED BY DEFAULT AS IDENTITY, mail TEXT UNIQUE)",
            "CREATE INDEX by_name ON \"It's\" (name)",
            "CREATE UNIQUE INDEX by_age ON \"It's\" (lower(name), age DESC) WHERE age > 30",
            "COMMENT ON COLUMN \"It's\".name IS 'it''s theirs'",
            "COMMENT ON CONSTRAINT grown ON \"It's\" IS 'no baby'",
            "CREATE TABLE bare (LIKE \"It's\")",
            "CREATE TABLE whole (LIKE \"It's\" INCLUDING ALL, more INT)",
            "CREATE TABLE IF NOT EXISTS whole (LIKE person INCLUDING ALL)",
            "CREATE TABLE twice (LIKE bare, LIKE person INCLUDING DEFAULTS EXCLUDING DEFAULTS)",
        ] {
            if statement.contains("TABLE twice") {
                asked.sql_fails(statement, "id").await;
            } else {
                asked.does(statement).await;
            }
        }
        let bare = [
            "id integer NOT NULL",
            "name text NOT NULL",
            "age integer",
            "twice integer",
            "nth integer NOT NULL",
            "mail text",
        ];
        assert_eq!(told(&asked, &columns("bare")).await, bare);
        assert_eq!(
            told(&asked, &columns("whole")).await,
            [&bare[..], &["more integer"]].concat()
        );
        let rules = |table: &str| {
            format!(
                "SELECT conname || ' ' || pg_get_constraintdef(oid) FROM pg_constraint \
                 WHERE conrelid = '{table}'::regclass AND contype <> 'n' ORDER BY conname"
            )
        };
        assert_eq!(told(&asked, &rules("bare")).await, [""; 0]);
        assert_eq!(
            told(&asked, &rules("whole")).await,
            [
                "grown CHECK ((age > 1))",
                "whole_mail_key UNIQUE (mail)",
                "whole_pkey PRIMARY KEY (id)",
            ]
        );
        let indexes = "SELECT indexdef FROM pg_indexes WHERE tablename = 'whole' ORDER BY 1";
        assert_eq!(
            told(&asked, indexes).await,
            [
                "CREATE INDEX whole_name_idx ON public.whole USING btree (name)",
                "CREATE UNIQUE INDEX whole_lower_age_idx ON public.whole USING btree \
                 (lower(name), age DESC) WHERE (age > 30)",
                "CREATE UNIQUE INDEX whole_mail_key ON public.whole USING btree (mail)",
                "CREATE UNIQUE INDEX whole_pkey ON public.whole USING btree (id)",
            ]
        );
        let remarks = "SELECT col_description('whole'::regclass, 2) UNION ALL \
                       SELECT obj_description(oid, 'pg_constraint') FROM pg_constraint \
                       WHERE conrelid = 'whole'::regclass AND contype = 'c'";
        assert_eq!(told(&asked, remarks).await, ["it's theirs", "no baby"]);
        asked
            .does("INSERT INTO whole (age, mail) VALUES (4, 'a')")
            .await;
        let row = "SELECT concat_ws(' ', id, name, twice, nth) FROM whole";
        assert_eq!(told(&asked, row).await, ["1 x 8 1"]);
        asked
            .sql_fails("CREATE TABLE other (LIKE nothing)", "nothing")
            .await;
    });
}
