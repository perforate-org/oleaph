//! Tables whose rows are what a query said when it was asked last.

use oleaph_query::{Queries, Value};

use super::{Asked, Within, over};

const PAY: &str = "CREATE TABLE pay (id INT PRIMARY KEY, team TEXT, amount INT)";
const PAID: &str = "INSERT INTO pay VALUES (1, 'a', 5), (2, 'b', 7), (3, 'a', 9)";
const TOTAL: &str = "CREATE MATERIALIZED VIEW total AS \
                     SELECT team, sum(amount) AS paid FROM pay GROUP BY team";
const READ: &str = "SELECT _id, team, paid FROM total ORDER BY team";

async fn declare(asked: &Asked<'_>) {
    for statement in [PAY, PAID, TOTAL] {
        asked.does(statement).await;
    }
}

/// What the rows of `total` have, each as `team paid`, and their ids.
async fn total(asked: &Asked<'_>) -> (Vec<String>, Vec<Value>) {
    let rows = asked.sql(READ).await.into_iter();
    let rows = rows.map(|row| (format!("{} {}", row[1], row[2]), row[0].clone()));
    rows.unzip()
}

#[test]
fn a_query_is_asked_again_when_it_is_said_and_what_is_the_same_stays() {
    over(773, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        let (rows, before) = total(&asked).await;
        assert_eq!(rows, ["a 14", "b 7"]);
        asked
            .does("INSERT INTO pay VALUES (4, 'c', 1), (5, 'b', 1)")
            .await;
        assert_eq!(total(&asked).await, (rows, before.clone()));
        asked.does("REFRESH MATERIALIZED VIEW total").await;
        let (now, after) = total(&asked).await;
        assert_eq!(now, ["a 14", "b 8", "c 1"]);
        assert_eq!(after[0], before[0], "what is the same is not written again");
        assert_ne!(after[1], before[1]);
        // What the query reads of a table is what it had then.
        asked.does("ALTER TABLE pay ADD COLUMN more INT").await;
        asked.does("DELETE FROM pay WHERE team <> 'b'").await;
        asked
            .does("REFRESH MATERIALIZED VIEW CONCURRENTLY total")
            .await;
        assert_eq!(total(&asked).await.0, ["b 8"]);
    });
}

#[test]
fn a_row_of_any_kind_is_known_again() {
    over(774, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE TYPE mood AS ENUM ('ok', 'sad')").await;
        asked.does("CREATE TABLE one (n INT)").await;
        asked.does("INSERT INTO one VALUES (1), (1), (2)").await;
        asked
            .does(
                "CREATE MATERIALIZED VIEW kinds (whole, half, exact) AS SELECT n, \
                 n / 2.0::float8, n::numeric(9, 2), n::numeric / 3 AS third, 'ok'::mood AS m, \
                 ARRAY[n, NULL] AS list, NULL::text AS nothing, 'x'::char(3) AS padded, \
                 '{\"a\": 1.50}'::jsonb AS doc, '2020-01-02 03:04:05'::timestamp AS at, \
                 '1 day'::interval AS age, n::smallint AS small, n > 1 AS more FROM one",
            )
            .await;
        let ids = "SELECT _id FROM kinds ORDER BY whole, _id";
        let before = asked.sql(ids).await;
        assert_eq!(before.len(), 3, "also of those that are the same");
        asked.does("REFRESH MATERIALIZED VIEW kinds").await;
        assert_eq!(asked.sql(ids).await, before);
        asked.does("DELETE FROM one WHERE n = 2").await;
        asked.does("INSERT INTO one VALUES (1)").await;
        asked.does("REFRESH MATERIALIZED VIEW kinds").await;
        let after = asked.sql(ids).await;
        let left = before.iter().filter(|id| after.contains(id));
        assert_eq!((after.len(), left.count()), (3, 2));
        let same = "SELECT count(DISTINCT k) FROM (SELECT whole, half, exact, third, m, list, \
                    nothing, padded, doc, at, age, small, more FROM kinds) AS k";
        assert_eq!(asked.sql(same).await, [[Value::Int64(1)]]);
    });
}

#[test]
fn nobody_else_changes_what_a_query_says() {
    over(775, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        asked.does("CREATE VIEW seen AS SELECT team FROM pay").await;
        let kept = "cannot change materialized view \"total\"";
        for text in [
            "INSERT INTO total VALUES ('z', 1)",
            "UPDATE total SET paid = 1 WHERE false",
            "DELETE FROM total",
            "MERGE INTO total USING pay ON false WHEN NOT MATCHED THEN INSERT VALUES ('z', 1)",
            "WITH gone AS (DELETE FROM total RETURNING team) SELECT team FROM gone",
        ] {
            asked.sql_fails(text, kept).await;
        }
        for text in [
            "INSERT (:total {team: 'z'})",
            "MATCH (t:total) SET t.team = 'z'",
            "MATCH (t:total) DELETE t",
            "MATCH (t:total) REMOVE t:total",
            "MATCH (p:pay) SET p:total",
        ] {
            asked.gql_fails(text, kept).await;
        }
        for text in [
            "TRUNCATE total",
            "DROP TABLE total",
            "ALTER TABLE total ADD COLUMN x INT",
            "ALTER TABLE total DROP COLUMN paid",
            "CREATE EDGE TABLE of (FROM total TO pay)",
        ] {
            asked.sql_fails(text, "\"total\" is not a table").await;
        }
        for (text, why) in [
            ("DROP VIEW total", "total"),
            (
                "DROP MATERIALIZED VIEW pay",
                "\"pay\" is not a materialized view",
            ),
            (
                "DROP MATERIALIZED VIEW seen",
                "\"seen\" is not a materialized view",
            ),
            (
                "REFRESH MATERIALIZED VIEW pay",
                "\"pay\" is not a materialized view",
            ),
            ("REFRESH MATERIALIZED VIEW nope", "nope"),
            (
                "ALTER MATERIALIZED VIEW pay RENAME TO x",
                "\"pay\" is not a materialized view",
            ),
            (
                "COMMENT ON MATERIALIZED VIEW seen IS 'x'",
                "\"seen\" is not a materialized view",
            ),
            (TOTAL, "total"),
            ("CREATE TABLE total (a INT)", "total"),
            ("CREATE VIEW total AS SELECT 1 AS a", "total"),
            ("DROP TABLE pay", "the view"),
            ("ALTER TABLE pay DROP COLUMN amount", "total"),
        ] {
            asked.sql_fails(text, why).await;
        }
        asked.does("DROP MATERIALIZED VIEW IF EXISTS nope").await;
        asked
            .does("CREATE MATERIALIZED VIEW IF NOT EXISTS total AS SELECT 1 AS a")
            .await;
        assert_eq!(total(&asked).await.0, ["a 14", "b 7"]);
    });
}

#[test]
fn what_no_query_filled_yet_is_not_read() {
    over(776, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        let blank = "materialized view \"total\" has not been populated";
        for text in [
            "REFRESH MATERIALIZED VIEW total WITH NO DATA",
            "CREATE VIEW big AS SELECT team FROM total WHERE paid > 7",
            "CREATE MATERIALIZED VIEW second AS SELECT team FROM total WITH NO DATA",
        ] {
            asked.does(text).await;
        }
        for text in [READ, "SELECT count(*) FROM total", "SELECT * FROM big"] {
            asked.sql_fails(text, blank).await;
        }
        asked
            .gql_fails("MATCH (t:total) RETURN count(*)", blank)
            .await;
        asked
            .sql_fails("REFRESH MATERIALIZED VIEW second", blank)
            .await;
        asked.sql_fails("DELETE FROM total", "cannot change").await;
        asked
            .sql_fails("SELECT * FROM second", "\"second\" has not")
            .await;
        for text in [
            "REFRESH MATERIALIZED VIEW total",
            "REFRESH MATERIALIZED VIEW second",
        ] {
            asked.does(text).await;
        }
        assert_eq!(total(&asked).await.0, ["a 14", "b 7"]);
        assert_eq!(asked.sql("SELECT * FROM second ORDER BY 1").await.len(), 2);
        assert_eq!(asked.sql("SELECT * FROM big").await.len(), 1);
    });
}

#[test]
fn what_reads_another_goes_with_it_where_that_is_said() {
    over(777, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        let names = "SELECT count(*) FROM total";
        for (gone, rest) in [
            ("DROP TABLE pay CASCADE", "DROP TABLE IF EXISTS pay"),
            (
                "ALTER TABLE pay DROP COLUMN amount CASCADE",
                "DROP TABLE pay",
            ),
            ("DROP MATERIALIZED VIEW total CASCADE", "DROP TABLE pay"),
        ] {
            for text in [
                "CREATE VIEW big AS SELECT team FROM total WHERE paid > 7",
                "CREATE MATERIALIZED VIEW second AS SELECT team FROM big",
            ] {
                asked.does(text).await;
            }
            asked.sql_fails("DROP MATERIALIZED VIEW total", "big").await;
            assert_eq!(asked.sql(names).await, [[Value::Int64(2)]]);
            asked.does("DELETE FROM pay").await;
            asked.does(gone).await;
            for text in ["total", "big", "second"] {
                let left = asked.sql(&format!("SELECT 1 FROM {text}")).await;
                assert!(left.is_empty(), "{gone}: {text}");
            }
            asked.does(rest).await;
            declare(&asked).await;
        }
        asked.does("DROP MATERIALIZED VIEW total").await;
        asked.does("CREATE TYPE mood AS ENUM ('ok')").await;
        asked
            .does("CREATE MATERIALIZED VIEW moods AS SELECT 'ok'::mood AS m, id FROM pay")
            .await;
        asked.does("DROP TYPE mood CASCADE").await;
        assert!(asked.sql("SELECT 1 FROM moods").await.is_empty());
    });
}

#[test]
fn all_of_it_is_done_within_a_transaction_or_nothing_is() {
    over(778, async |cluster| {
        let asked = Asked(cluster);
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        for text in [PAY, PAID, TOTAL, "INSERT INTO pay VALUES (4, 'a', 1)"] {
            within.does(&[text]).await;
        }
        within.does(&["REFRESH MATERIALIZED VIEW total"]).await;
        let rows = within.ask("SELECT paid FROM total ORDER BY team").await;
        assert_eq!(rows.unwrap(), [[Value::Int64(15)], [Value::Int64(7)]]);
        within.commit().await;
        assert_eq!(total(&asked).await.0, ["a 15", "b 7"]);
        // One that is given up leaves no trace.
        let mut given_up = Within::new(&queries);
        given_up
            .does(&[
                "ALTER MATERIALIZED VIEW total RENAME TO sums",
                "COMMENT ON MATERIALIZED VIEW sums IS 'x'",
                "DELETE FROM pay",
                "REFRESH MATERIALIZED VIEW sums",
                "DROP MATERIALIZED VIEW sums",
            ])
            .await;
        drop(given_up);
        assert_eq!(total(&asked).await.0, ["a 15", "b 7"]);
        for text in [
            "CREATE UNIQUE INDEX ON total (team)",
            "UPDATE pay SET amount = amount + 1",
            "ALTER MATERIALIZED VIEW total RENAME TO sums",
            "REFRESH MATERIALIZED VIEW CONCURRENTLY sums",
        ] {
            asked.does(text).await;
        }
        let sums = asked.sql("SELECT paid FROM sums WHERE team = 'a'").await;
        assert_eq!(sums, [[Value::Int64(18)]]);
        assert!(asked.sql("SELECT 1 FROM total").await.is_empty());
    });
}
