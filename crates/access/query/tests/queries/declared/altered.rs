//! Columns that are declared anew over shards, and several changes at once.

use std::collections::BTreeSet;
use std::pin::pin;
use std::time::Duration;

use futures_util::future::select;
use oleaph_query::{Catalogs, Queries, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use openraft_rt_sim::SimRuntime;

use super::together::Within;
use super::{Asked, over, text};
use crate::graph::HERE;

const ITEM: &str = "CREATE TABLE item (no INTEGER PRIMARY KEY, name TEXT, price TEXT UNIQUE)";

#[test]
fn a_column_is_declared_anew_or_stays_as_it_was() {
    over(370, async |cluster| {
        let asked = Asked(cluster);
        asked.does(ITEM).await;
        asked
            .does("INSERT INTO item VALUES (1, 'tea', '30'), (2, NULL, '05'), (3, 'milk', NULL)")
            .await;
        let old = Queries::new(cluster);
        let _known = old.sql(HERE, "SELECT * FROM item", &[]).await.unwrap();
        let needed = "ALTER TABLE item ALTER COLUMN name SET NOT NULL";
        asked.sql_fails(needed, "may not be null").await;
        asked.does("INSERT INTO item (no) VALUES (4)").await;
        asked
            .does("UPDATE item SET name = 'none' WHERE name IS NULL")
            .await;
        asked.does(needed).await;
        // One that has not heard of it keeps to it as well.
        let insert = "INSERT INTO item (no) VALUES (5)";
        let late = old.sql(HERE, insert, &[]).await;
        assert!(late.is_err(), "{late:?}");
        asked
            .does("ALTER TABLE item ALTER COLUMN name DROP NOT NULL")
            .await;
        let _done = old.sql(HERE, insert, &[]).await.unwrap();

        asked
            .does("ALTER TABLE item ALTER COLUMN price TYPE INTEGER")
            .await;
        let price = "SELECT no FROM item WHERE price = 5";
        assert_eq!(asked.sql(price).await, [[Value::Int32(2)]]);
        let found = old.sql(HERE, price, &[]).await.unwrap();
        assert_eq!(found.rows(), [[Value::Int32(2)]]);
        asked
            .sql_fails(
                "INSERT INTO item (no, price) VALUES (6, 30)",
                "only one may",
            )
            .await;
        asked
            .sql_fails("ALTER TABLE item ALTER COLUMN name TYPE DATE", "name")
            .await;
        let names = "SELECT name FROM item WHERE no = 1";
        assert_eq!(asked.sql(names).await, [[text("tea")]]);
    });
}

//= docs/postgresql.md#transactions
//# `ALTER TABLE` takes several changes separated by commas, all or none.
#[test]
fn a_statement_makes_all_of_its_changes_or_none() {
    over(371, async |cluster| {
        let asked = Asked(cluster);
        asked.does(ITEM).await;
        asked
            .does("INSERT INTO item VALUES (1, 'tea', '30'), (2, NULL, '5')")
            .await;
        asked
            .sql_fails(
                "ALTER TABLE item ADD COLUMN much SMALLINT DEFAULT 1, ADD UNIQUE (much)",
                "only one may",
            )
            .await;
        asked.sql_fails("SELECT much FROM item", "much").await;
        asked
            .does(
                "ALTER TABLE item ADD COLUMN nth SERIAL, DROP COLUMN name, \
                 ALTER COLUMN price SET DEFAULT '7', ADD CONSTRAINT both_of UNIQUE (nth, price)",
            )
            .await;
        asked.does("INSERT INTO item (no) VALUES (3)").await;
        let all = asked
            .sql("SELECT nth, price FROM item WHERE no = 3 OR nth > 2")
            .await;
        assert_eq!(all, [[Value::Int32(3), text("7")]]);
        asked
            .does("ALTER TABLE item ALTER COLUMN nth DROP DEFAULT, ALTER COLUMN nth DROP NOT NULL")
            .await;
        asked
            .does("INSERT INTO item (no, price) VALUES (4, 'x')")
            .await;
        let nth = asked.sql("SELECT nth FROM item WHERE no = 4").await;
        assert_eq!(nth, [[Value::Null]]);
        // The columns of a primary key come to need something.
        asked
            .does("ALTER TABLE item DROP CONSTRAINT item_pkey, ALTER COLUMN no DROP NOT NULL")
            .await;
        asked.does("INSERT INTO item (price) VALUES ('y')").await;
        let key = "ALTER TABLE item ADD PRIMARY KEY (no)";
        asked.sql_fails(key, "may not be null").await;
        asked.does("INSERT INTO item (price) VALUES ('z')").await;
        asked.does("DELETE FROM item WHERE no IS NULL").await;
        asked.does(key).await;
        asked
            .sql_fails("INSERT INTO item (price) VALUES ('w')", "may not be null")
            .await;
    });
}

/// How many versions of the catalog others see while `change` is made.
async fn versions(cluster: &Cluster, change: impl Future<Output = ()>) -> usize {
    let mut seen = BTreeSet::new();
    let watch = async {
        loop {
            let catalog = Catalogs::new(cluster).read(HERE).await.unwrap();
            let _is_new = seen.insert(catalog.version());
            SimRuntime::sleep(Duration::from_millis(1)).await;
        }
    };
    let _made = Box::pin(select(pin!(change), pin!(watch))).await;
    seen.len()
}

#[test]
fn others_see_each_step_of_a_change_but_not_those_of_a_transaction() {
    over(795, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE TABLE a (x INT)").await;
        // Whoever writes on has to know of the column before the rows are read.
        let alone = asked.does("ALTER TABLE a ADD COLUMN y INT NOT NULL DEFAULT 1");
        let alone = versions(cluster, alone).await;
        assert!(alone > 2, "{alone}");
        let queries = Queries::new(cluster);
        let within = versions(cluster, async {
            let mut within = Within::new(&queries);
            let other = "ALTER TABLE a ADD COLUMN z INT NOT NULL DEFAULT 1";
            within.does(&[other]).await;
            within.commit().await;
        });
        assert!(Box::pin(within).await <= 2);
    });
}

/// Ints, as a row holds them.
fn ints(row: [i32; 2]) -> Vec<Value> {
    row.map(Value::Int32).to_vec()
}

#[test]
fn a_column_comes_to_have_what_is_worked_out_of_each_row() {
    over(791, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does(
                "CREATE TABLE item (no INT PRIMARY KEY, a TEXT, b INT NOT NULL, \
                 twice BIGINT GENERATED ALWAYS AS (b * 2) STORED)",
            )
            .await;
        asked
            .does("INSERT INTO item VALUES (1, ' x=10', 4), (2, NULL, 5), (3, 'x=30', 6)")
            .await;
        // Something else than the column says, and what other columns say.
        asked
            .does("ALTER TABLE item ALTER COLUMN a TYPE INT USING substr(trim(a), 3)::int + b")
            .await;
        let all = "SELECT a, b FROM item WHERE a IS NOT NULL ORDER BY no";
        assert_eq!(asked.sql(all).await, [ints([14, 4]), ints([36, 6])]);
        asked
            .does("INSERT INTO item (no, a, b) VALUES (4, 7, 7)")
            .await;
        // Of the same type, each time that it is asked.
        let more = "ALTER TABLE item ALTER COLUMN a TYPE INT USING coalesce(a, 0) + 1";
        asked.does(more).await;
        asked.does(more).await;
        let sums = asked.sql("SELECT a FROM item ORDER BY no").await;
        let wanted = [16, 2, 38, 9].map(|a| vec![Value::Int32(a)]);
        assert_eq!(sums, wanted);
        let read = "ALTER TABLE item ALTER COLUMN b TYPE INT USING b * 10";
        asked.sql_fails(read, "others are computed of").await;
        let computed = "ALTER TABLE item ALTER COLUMN twice TYPE BIGINT USING twice + 1";
        asked.sql_fails(computed, "a column that is computed").await;
        let kept = asked.sql("SELECT b, twice FROM item WHERE no = 1").await;
        assert_eq!(kept, [[Value::Int32(4), Value::Int64(8)]]);
    });
}

#[test]
fn what_is_worked_out_keeps_to_what_the_table_is_held_to() {
    over(792, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE TABLE kind (id INT PRIMARY KEY, name TEXT UNIQUE)")
            .await;
        asked
            .does(
                "CREATE TABLE item (no INT PRIMARY KEY, a INT NOT NULL CHECK (a < 100), \
                 kind INT REFERENCES kind)",
            )
            .await;
        asked
            .does("INSERT INTO kind VALUES (1, 'one'), (2, 'two')")
            .await;
        asked
            .does("INSERT INTO item VALUES (1, 10, 1), (2, 20, 2)")
            .await;
        let failing = [
            ("item ALTER a TYPE INT USING nullif(a, 20)", "null"),
            ("item ALTER a TYPE INT USING a * 9", "item_a_check"),
            ("item ALTER a TYPE INT USING a / (no - 1)", "division"),
            ("item ALTER no TYPE INT USING 1", "only one may"),
            ("item ALTER kind TYPE INT USING kind + 1", "item_kind_fkey"),
            ("kind ALTER name TYPE TEXT USING 'x'", "only one may"),
        ];
        for (change, why) in failing {
            asked.sql_fails(&format!("ALTER TABLE {change}"), why).await;
        }
        let all = "SELECT no, a FROM item ORDER BY no";
        assert_eq!(asked.sql(all).await, [ints([1, 10]), ints([2, 20])]);
        // Two that trade places are each the only one of theirs.
        asked
            .does("ALTER TABLE item ALTER no TYPE INT USING 3 - no")
            .await;
        assert_eq!(asked.sql(all).await, [ints([1, 20]), ints([2, 10])]);
        let found = asked.sql("SELECT a FROM item WHERE no = 1").await;
        assert_eq!(found, [[Value::Int32(20)]]);
    });
}

#[test]
fn a_transaction_works_out_a_column_of_rows_of_its_own() {
    over(793, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE TABLE item (no INT PRIMARY KEY, a INT)")
            .await;
        asked.does("INSERT INTO item VALUES (1, 10)").await;
        let queries = Queries::new(cluster);
        let doubled = "ALTER TABLE item ALTER a TYPE INT USING a * 2";
        let mut within = Within::new(&queries);
        within
            .does(&["INSERT INTO item VALUES (2, 20)", doubled])
            .await;
        let all = "SELECT no, a FROM item ORDER BY no";
        assert_eq!(
            within.ask(all).await.unwrap(),
            [ints([1, 20]), ints([2, 40])]
        );
        drop(within);
        assert_eq!(asked.sql(all).await, [ints([1, 10])]);
        let mut later = Within::new(&queries);
        later.does(&[doubled, doubled]).await;
        later.commit().await;
        assert_eq!(asked.sql(all).await, [ints([1, 40])]);
    });
}
