//! What each row of a table meets, on more shards than one.

use futures_util::future::join;
use oleaph_query::{Text, Unanswered, Value};

use super::references::busy;
use super::{Asked, over};

const ITEM: &str = "CREATE TABLE item (no INTEGER PRIMARY KEY, price INTEGER)";
const CHEAP: &str = "ALTER TABLE item ADD CONSTRAINT cheap CHECK (price < 10)";

#[test]
fn rows_meet_what_their_table_says() {
    over(370, async |cluster| {
        let asked = Asked(cluster);
        asked.does(ITEM).await;
        asked
            .does("INSERT INTO item VALUES (1, 5), (2, 10), (3, NULL)")
            .await;
        let unmet = "a row of the table item does not meet cheap";
        asked.sql_fails(CHEAP, unmet).await;
        // Nothing of it is left behind.
        asked.does("INSERT INTO item VALUES (4, 11)").await;
        asked.does("DELETE FROM item WHERE price > 9").await;
        asked.does(CHEAP).await;
        asked.sql_fails(CHEAP, "cheap").await;
        asked
            .sql_fails("INSERT INTO item VALUES (4, 11)", unmet)
            .await;
        asked
            .gql_fails("MATCH (i:item {no: 1}) SET i.price = 10", unmet)
            .await;
        let size = "ALTER TABLE item ADD COLUMN size INTEGER DEFAULT 2";
        asked
            .sql_fails(&format!("{size} CHECK (size > 2)"), "item_size_check")
            .await;
        asked.does(&format!("{size} CHECK (size > 1)")).await;
        let narrower = "ALTER TABLE item ALTER COLUMN price TYPE BIGINT, ADD CHECK (price < 5)";
        asked.sql_fails(narrower, "item_price_check").await;
        asked
            .does("ALTER TABLE item ALTER COLUMN price TYPE BIGINT")
            .await;
        asked
            .sql_fails("INSERT INTO item VALUES (4, 11)", unmet)
            .await;
        asked.does("ALTER TABLE item DROP CONSTRAINT cheap").await;
        asked.does("INSERT INTO item VALUES (4, 11)").await;
    });
}

#[test]
fn no_row_breaks_a_condition_that_comes_while_others_write() {
    for seed in 371..373 {
        over(seed, async |cluster| {
            let asked = Asked(cluster);
            asked.does(ITEM).await;
            let prices = (0..7).chain([10]).enumerate();
            let items = prices.map(|(no, x)| format!("INSERT INTO item VALUES ({no}, {x})"));
            let write = busy(cluster, items.collect());
            let (done, bound) = Box::pin(join(write, asked.ask(Text::sql(CHEAP)))).await;
            assert!(done >= 7, "{done} were written");
            let dear = asked.sql("SELECT no FROM item WHERE price >= 10").await;
            match bound {
                Ok(_) => assert_eq!(dear, Vec::<Vec<Value>>::new()),
                Err(Unanswered::Broken(_) | Unanswered::Breach { .. }) => {
                    assert_eq!(dear, [[Value::Int32(7)]]);
                }
                Err(error) => panic!("{CHEAP}: {error}"),
            }
        });
    }
}

#[test]
fn a_condition_binds_what_is_written_and_later_all() {
    over(783, async |cluster| {
        let asked = Asked(cluster);
        asked.does(ITEM).await;
        asked.does("INSERT INTO item VALUES (1, 5), (2, 10)").await;
        asked.does(&format!("{CHEAP} NOT VALID")).await;
        let unmet = "a row of the table item does not meet cheap";
        asked
            .sql_fails("INSERT INTO item VALUES (3, 11)", unmet)
            .await;
        asked
            .sql_fails("UPDATE item SET no = 4 WHERE no = 2", unmet)
            .await;
        let all = "ALTER TABLE item VALIDATE CONSTRAINT cheap";
        asked.sql_fails(all, unmet).await;
        // It is as it was, and may be asked for again.
        asked
            .sql_fails("INSERT INTO item VALUES (3, 11)", unmet)
            .await;
        asked.does("INSERT INTO item VALUES (3, 9)").await;
        asked.does("DELETE FROM item WHERE no = 2").await;
        asked.does(all).await;
        asked.does(all).await;
        asked
            .sql_fails("INSERT INTO item VALUES (2, 10)", unmet)
            .await;
        asked.does("CREATE UNIQUE INDEX one ON item (price)").await;
        asked
            .sql_fails("ALTER TABLE item ADD PRIMARY KEY USING INDEX one", "key")
            .await;
        asked.does("INSERT INTO item VALUES (5, NULL)").await;
        asked
            .does("ALTER TABLE item ADD CONSTRAINT price UNIQUE USING INDEX one")
            .await;
        asked.sql_fails("DROP INDEX price", "table item").await;
        asked.does("ALTER TABLE item DROP CONSTRAINT price").await;
        asked.does("INSERT INTO item VALUES (4, 9)").await;
    });
}

#[test]
fn no_row_breaks_a_condition_that_comes_to_bind_all_while_others_write() {
    for seed in 784..786 {
        over(seed, async |cluster| {
            let asked = Asked(cluster);
            asked.does(ITEM).await;
            asked.does("INSERT INTO item VALUES (100, 5)").await;
            let prices = (0..7).chain([10]).enumerate();
            let items = prices.map(|(no, x)| format!("INSERT INTO item VALUES ({no}, {x})"));
            let write = busy(cluster, items.collect());
            let bind = async {
                let _coming = asked.ask(Text::sql(format!("{CHEAP} NOT VALID"))).await?;
                let all = "ALTER TABLE item VALIDATE CONSTRAINT cheap";
                asked.ask(Text::sql(all)).await
            };
            let (done, bound) = Box::pin(join(write, bind)).await;
            assert!(done >= 7, "{done} were written");
            let dear = asked.sql("SELECT no FROM item WHERE price >= 10").await;
            match bound {
                Ok(_) => assert_eq!(dear, Vec::<Vec<Value>>::new()),
                Err(Unanswered::Broken(_) | Unanswered::Breach { .. }) => {
                    assert_eq!(dear, [[Value::Int32(7)]]);
                }
                Err(error) => panic!("{CHEAP}: {error}"),
            }
        });
    }
}
