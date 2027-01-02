//! Triggers after statements, of tables whose rows are on two shards.

use oleaph_query::{Queries, Value};

use crate::declared::together::Within;
use crate::declared::{Asked, over};

const fn count(n: i64) -> Value {
    Value::Int64(n)
}

const THERE: &[&str] = &[
    "CREATE TABLE item (id INT PRIMARY KEY, n INT, parts INT DEFAULT 0)",
    "CREATE TABLE part (id INT PRIMARY KEY, item INT REFERENCES item (id) ON DELETE CASCADE)",
    "CREATE TABLE log (no BIGSERIAL PRIMARY KEY, id INT, said TEXT)",
    "CREATE FUNCTION says() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
       IF TG_OP = 'DELETE' THEN \
         INSERT INTO log (id, said) VALUES (OLD.id, TG_TABLE_NAME || ' gone'); \
       ELSE INSERT INTO log (id, said) VALUES (NEW.id, TG_OP || NEW.n); END IF; \
       RETURN NULL; END $$",
    "CREATE FUNCTION counts() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
       UPDATE item SET parts = parts + 1 WHERE id = NEW.item; RETURN NULL; END $$",
    "CREATE TRIGGER says AFTER INSERT OR UPDATE OF n OR DELETE ON item \
     FOR EACH ROW EXECUTE FUNCTION says()",
    "CREATE TRIGGER says AFTER DELETE ON part FOR EACH ROW EXECUTE FUNCTION says()",
    "CREATE TRIGGER counts AFTER INSERT ON part FOR EACH ROW EXECUTE FUNCTION counts()",
];

const ROWS: &str = "INSERT INTO item (id, n) SELECT n, n FROM generate_series(1, 40) AS s (n)";
const PARTS: &str = "INSERT INTO part SELECT n, n % 10 + 1 FROM generate_series(1, 30) AS s (n)";
const LOG: &str = "SELECT count(*), count(DISTINCT id), count(DISTINCT no), \
                   count(*) FILTER (WHERE said LIKE '%gone') FROM log";

#[test]
fn rows_on_every_shard_have_their_triggers_called() {
    over(814, async |cluster| {
        let asked = Asked(cluster);
        for text in THERE.iter().chain(&[ROWS]) {
            asked.does(text).await;
        }
        let first = [40, 40, 40, 0].map(count);
        assert_eq!(asked.sql(LOG).await, [first]);
        asked.does(PARTS).await;
        let parts = "SELECT parts, count(*) FROM item GROUP BY parts ORDER BY parts";
        let wanted = [(0, 30), (3, 10)].map(|(n, many)| [Value::Int32(n), count(many)]);
        assert_eq!(asked.sql(parts).await, wanted);
        asked.does("DELETE FROM item WHERE id <= 5").await;
        assert_eq!(asked.sql(LOG).await, [[60, 40, 60, 20].map(count)]);
    });
}

#[test]
fn triggers_are_called_within_a_transaction() {
    over(815, async |cluster| {
        let asked = Asked(cluster);
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        within.does(THERE).await;
        within
            .does(&[ROWS, PARTS, "DELETE FROM item WHERE id <= 5"])
            .await;
        let wanted = [[60, 40, 60, 20].map(count)];
        assert_eq!(within.ask(LOG).await.unwrap(), wanted);
        within.commit().await;
        assert_eq!(asked.sql(LOG).await, wanted);
    });
}
