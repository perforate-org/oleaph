//! Columns of domains, whose rules hold wherever their rows are.

use oleaph_query::{Queries, Value};

use crate::declared::together::Within;
use crate::declared::{Asked, over};
use crate::graph::HERE;

const POSITIVE: &str = "CREATE DOMAIN positive AS INT CHECK (VALUE > 0)";
const ITEM: &str = "CREATE TABLE item (id INT PRIMARY KEY, n positive)";
const LOW: &str = "ALTER DOMAIN positive ADD CONSTRAINT low CHECK (VALUE < 100)";

async fn declare(asked: &Asked<'_>) {
    asked.does(POSITIVE).await;
    asked.does(ITEM).await;
    asked
        .does("INSERT INTO item SELECT n, n FROM generate_series(1, 40) AS s (n)")
        .await;
}

#[test]
fn who_knows_of_fewer_rules_keeps_to_the_newer() {
    over(781, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        // One that keeps what it knows, while others change it.
        let queries = Queries::new(cluster);
        let ask = async |query: &str| {
            let answer = queries.sql(HERE, query, &[]).await;
            answer
                .map(|answer| answer.rows().to_vec())
                .map_err(|error| error.to_string())
        };
        let _known = ask("SELECT n FROM item WHERE id = 1").await.unwrap();
        asked.does(LOW).await;
        for refused in [
            "INSERT INTO item VALUES (41, 100)",
            "UPDATE item SET n = n + 60 WHERE id = 40",
        ] {
            let told = ask(refused).await.unwrap_err();
            assert!(told.contains("low"), "{refused}: {told}");
        }
        asked
            .does("ALTER DOMAIN positive DROP CONSTRAINT low")
            .await;
        let _done = ask("INSERT INTO item VALUES (41, 100)").await.unwrap();
        // What one shard has is enough to say no.
        asked.sql_fails(LOW, "positive").await;
        let _emptied = ask("UPDATE item SET n = NULL WHERE id = 41").await.unwrap();
        asked
            .sql_fails("ALTER DOMAIN positive SET NOT NULL", "positive")
            .await;
        asked.does(LOW).await;
    });
}

#[test]
fn a_domain_changes_within_a_transaction() {
    over(782, async |cluster| {
        let asked = Asked(cluster);
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        within
            .does(&[POSITIVE, ITEM, "INSERT INTO item VALUES (1, 200)"])
            .await;
        asked
            .sql_fails("DROP DOMAIN positive", "no type called")
            .await;
        within.commit().await;

        let mut later = Within::new(&queries);
        later.does(&["UPDATE item SET n = 9", LOW]).await;
        later.commit().await;
        asked
            .sql_fails("INSERT INTO item VALUES (2, 200)", "low")
            .await;
        asked.sql_fails("DROP DOMAIN positive", "item").await;
        asked.does("DROP DOMAIN positive CASCADE").await;
        assert_eq!(asked.sql("SELECT * FROM item").await, [[Value::Int32(1)]]);
    });
}
