//! Functions that are written in SQL, of a graph on two shards.

use oleaph_query::{Queries, Text, Value};

use crate::declared::together::Within;
use crate::declared::{Asked, over};
use crate::graph::HERE;

const PLUS: &str = "CREATE FUNCTION plus(a INT) RETURNS INT LANGUAGE sql AS 'SELECT a + 1'";
const ITEM: &str = "CREATE TABLE item (id INT PRIMARY KEY, n INT)";
const ROWS: &str = "INSERT INTO item SELECT n, n FROM generate_series(1, 40) AS s (n)";

const fn int(n: i32) -> Value {
    Value::Int32(n)
}

//= docs/tables.md#functions
//# A function that something calls stays.
#[test]
fn rows_on_every_shard_go_by_functions() {
    over(806, async |cluster| {
        let asked = Asked(cluster);
        for text in [
            PLUS,
            "CREATE DOMAIN small AS INT CHECK (plus(VALUE) < 50)",
            "CREATE TABLE item (id INT PRIMARY KEY, n small DEFAULT plus(8), \
             m INT, CHECK (plus(m) > 0))",
            "INSERT INTO item SELECT n, n, n FROM generate_series(1, 40) AS s (n)",
            "CREATE FUNCTION most() RETURNS INT LANGUAGE sql AS 'SELECT max(n) FROM item'",
            "CREATE FUNCTION n_of(which INT) RETURNS INT LANGUAGE sql \
             AS 'SELECT n FROM item WHERE id = which'",
        ] {
            asked.does(text).await;
        }
        let found = asked.sql("SELECT id FROM item WHERE plus(n) = 30").await;
        assert_eq!(found, [[int(29)]]);
        let told = asked.sql("SELECT most(), n_of(7), n_of(41)").await;
        assert_eq!(told, [[int(40), int(7), Value::Null]]);
        asked
            .does("UPDATE item SET n = plus(n) WHERE id > 38")
            .await;
        assert_eq!(asked.sql("SELECT most()").await, [[int(41)]]);
        for (refused, why) in [
            ("UPDATE item SET n = n + 9", "small"),
            ("INSERT INTO item VALUES (50, 50, 1)", "small"),
            ("INSERT INTO item VALUES (50, 1, -1)", "item"),
            ("DROP FUNCTION plus", ""),
        ] {
            asked.sql_fails(refused, why).await;
        }
        asked.does("INSERT INTO item (id) VALUES (50)").await;
        assert_eq!(asked.sql("SELECT n_of(50)").await, [[int(9)]]);
        asked.does("DROP FUNCTION plus CASCADE").await;
        asked.does("INSERT INTO item VALUES (51, 500, -1)").await;
        assert_eq!(asked.sql("SELECT most()").await, [[int(500)]]);
    });
}

#[test]
fn who_knows_of_an_older_function_learns_of_the_newer() {
    over(807, async |cluster| {
        let asked = Asked(cluster);
        let queries = Queries::new(cluster);
        let ask = async |text: &str| {
            let answer = queries.sql(HERE, text, &[]).await;
            answer.unwrap().rows().to_vec()
        };
        asked.does(ITEM).await;
        asked.does(ROWS).await;
        assert_eq!(ask("SELECT n FROM item WHERE id = 1").await, [[int(1)]]);

        asked.does(PLUS).await;
        let text = Text::sql("SELECT plus(1)");
        let lent = queries.lent(HERE, &text).await.unwrap();
        assert!(!lent.is_empty(), "it is there by now");
        assert_eq!(ask("SELECT plus(1)").await, [[int(2)]]);
        let none = queries.lent(HERE, &Text::sql("SELECT nope(1)")).await;
        assert!(none.unwrap().is_empty());
    });
}

#[test]
fn a_function_is_declared_within_a_transaction() {
    over(808, async |cluster| {
        let asked = Asked(cluster);
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        within.does(&[ITEM, ROWS, PLUS]).await;
        let found = within.ask("SELECT max(plus(n)) FROM item").await.unwrap();
        assert_eq!(found, [[int(41)]]);
        let lent = within.0.lent(&Text::sql("SELECT plus(1)")).await.unwrap();
        assert!(!lent.is_empty(), "its own");
        asked.sql_fails("SELECT plus(1)", "plus").await;
        within.commit().await;
        assert_eq!(asked.sql("SELECT plus(1)").await, [[int(2)]]);
    });
}

#[test]
fn a_function_gives_rows_of_every_shard() {
    over(809, async |cluster| {
        let asked = Asked(cluster);
        for text in [
            ITEM,
            ROWS,
            "CREATE FUNCTION above(low INT) RETURNS SETOF item LANGUAGE sql \
             AS 'SELECT * FROM item WHERE id > low'",
            "CREATE FUNCTION near(of_id INT) RETURNS TABLE (a INT, b INT) LANGUAGE sql \
             AS 'SELECT id, n FROM item WHERE id IN (of_id, of_id + 1)'",
        ] {
            asked.does(text).await;
        }
        let found = asked.sql("SELECT id FROM above(38) ORDER BY id").await;
        assert_eq!(found, [[int(39)], [int(40)]]);
        let text = "SELECT i.id, r.b FROM item AS i, near(i.id) AS r WHERE i.id > 38 ORDER BY 1, 2";
        let found = asked.sql(text).await;
        let wanted = [[39, 39], [39, 40], [40, 40]].map(|row| row.map(int));
        assert_eq!(found, wanted);
        asked
            .does("UPDATE item SET n = 0 FROM above(39) AS a WHERE a.id = item.id")
            .await;
        assert_eq!(asked.sql("SELECT b FROM near(40)").await, [[int(0)]]);
        asked.sql_fails("DROP TABLE item", "above").await;
        asked.does("DROP TABLE item CASCADE").await;
        asked.sql_fails("SELECT * FROM above(1)", "above").await;
    });
}
