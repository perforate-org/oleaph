//! Triggers of tables whose rows are on two shards.

use oleaph_query::{Queries, Value};

use crate::declared::together::Within;
use crate::declared::{Asked, over};
use crate::graph::HERE;

const ITEM: &str = "CREATE TABLE item (id INT PRIMARY KEY, n INT, name TEXT, at TIMESTAMPTZ)";
const TOUCH: &str = "CREATE FUNCTION touch() RETURNS trigger LANGUAGE plpgsql AS $$ \
    BEGIN NEW.at := now(); RETURN NEW; END $$";
const TOUCHED: &str = "CREATE TRIGGER touched BEFORE INSERT OR UPDATE ON item \
    FOR EACH ROW EXECUTE FUNCTION touch()";
const FEWER: &str = "CREATE FUNCTION fewer() RETURNS trigger LANGUAGE plpgsql AS $$ \
    BEGIN \
      IF TG_OP = 'DELETE' THEN \
        IF OLD.n % 2 = 1 THEN RETURN NULL; END IF; \
        RETURN OLD; \
      END IF; \
      IF NEW.n % 4 = 0 THEN RETURN NULL; END IF; \
      NEW.name := TG_ARGV[0] || NEW.n; \
      RETURN NEW; \
    END $$";
const ROWS: &str = "INSERT INTO item (id, n) SELECT n, n FROM generate_series(1, 40) AS s (n)";

const fn int(n: i32) -> Value {
    Value::Int32(n)
}

const fn count(n: i64) -> Value {
    Value::Int64(n)
}

#[test]
fn rows_on_every_shard_go_by_their_triggers() {
    over(810, async |cluster| {
        let asked = Asked(cluster);
        for text in [
            ITEM,
            TOUCH,
            TOUCHED,
            FEWER,
            "CREATE TRIGGER fewer BEFORE INSERT OR UPDATE OF n OR DELETE ON item \
             FOR EACH ROW EXECUTE FUNCTION fewer('n')",
            ROWS,
        ] {
            asked.does(text).await;
        }
        let all = "SELECT count(*), count(at), sum(n), min(name) FROM item";
        let text = Value::Text("n1".to_owned());
        let wanted = [[count(30), count(30), int(600), text]];
        assert_eq!(asked.sql(all).await, wanted);
        asked
            .does("UPDATE item SET n = n + 1, name = 'x', at = NULL")
            .await;
        // Those that would have come to a multiple of four stay as they were.
        let left = "SELECT count(*), count(at), sum(n) FROM item";
        assert_eq!(asked.sql(left).await, [[count(30), count(30), int(620)]]);
        asked.does("UPDATE item SET name = 'x' WHERE id = 1").await;
        let one = asked.sql("SELECT n, name FROM item WHERE id = 1").await;
        assert_eq!(one, [[int(2), Value::Text("x".to_owned())]]);
        asked.does("DELETE FROM item").await;
        let odd = "SELECT count(*) FROM item WHERE n % 2 = 1";
        assert_eq!(
            asked.sql(odd).await,
            asked.sql("SELECT count(*) FROM item").await
        );
        // No trigger sees what goes with a whole table.
        asked.does("TRUNCATE item").await;
        assert_eq!(asked.sql("SELECT count(*) FROM item").await, [[count(0)]]);
    });
}

#[test]
fn a_trigger_goes_with_what_it_names() {
    over(811, async |cluster| {
        let asked = Asked(cluster);
        for text in [
            ITEM,
            TOUCH,
            TOUCHED,
            FEWER,
            "CREATE TRIGGER named BEFORE UPDATE OF name ON item FOR EACH ROW \
             WHEN (new.\"n\" > 3 AND old.name <> 'n') EXECUTE FUNCTION fewer('a')",
            "INSERT INTO item VALUES (1, 5, 'a')",
            // The trigger goes on with its column, and what a function says is its own.
            "ALTER TABLE item RENAME COLUMN n TO \"No\"",
        ] {
            asked.does(text).await;
        }
        let named = "UPDATE item SET name = 'b'";
        asked.sql_fails(named, "n").await;
        asked.does("UPDATE item SET \"No\" = 6").await;
        asked
            .does(
                "CREATE OR REPLACE FUNCTION fewer() RETURNS trigger LANGUAGE plpgsql AS $$ \
                 BEGIN NEW.\"No\" := OLD.\"No\" + 1; RETURN NEW; END $$",
            )
            .await;
        asked.does(named).await;
        assert_eq!(asked.sql("SELECT \"No\" FROM item").await, [[int(7)]]);
        for (text, why) in [
            (
                "ALTER TABLE item DROP COLUMN name",
                "the trigger named needs that",
            ),
            ("DROP FUNCTION touch", "something that is there"),
        ] {
            asked.sql_fails(text, why).await;
        }
        for text in [
            "ALTER TABLE item DROP COLUMN name CASCADE",
            "UPDATE item SET \"No\" = 9, at = NULL",
        ] {
            asked.does(text).await;
        }
        let all = "SELECT \"No\", at IS NULL FROM item";
        assert_eq!(asked.sql(all).await, [[int(9), Value::Bool(false)]]);
        asked.does("DROP FUNCTION touch CASCADE").await;
        asked.does("UPDATE item SET at = NULL").await;
        assert_eq!(asked.sql(all).await, [[int(9), Value::Bool(true)]]);
        asked.does("DROP FUNCTION fewer").await;
    });
}

#[test]
fn a_trigger_is_declared_within_a_transaction() {
    over(812, async |cluster| {
        let asked = Asked(cluster);
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        within.does(&[ITEM, TOUCH, TOUCHED, ROWS]).await;
        let found = within.ask("SELECT count(at) FROM item").await.unwrap();
        assert_eq!(found, [[count(40)]]);
        within.commit().await;
        asked.does("INSERT INTO item (id) VALUES (50)").await;
        let answer = queries.sql(HERE, "SELECT count(at) FROM item", &[]).await;
        assert_eq!(answer.unwrap().rows(), [[count(41)]]);
    });
}

#[test]
fn rows_on_every_shard_are_looked_for_by_what_triggers_make_of_them() {
    over(813, async |cluster| {
        let asked = Asked(cluster);
        for text in [
            "CREATE TABLE tag (name TEXT PRIMARY KEY, n INT)",
            "CREATE FUNCTION lowered() RETURNS trigger LANGUAGE plpgsql AS $$ \
             BEGIN NEW.name := lower(NEW.name); RETURN NEW; END $$",
            "CREATE TRIGGER lowered BEFORE INSERT ON tag \
             FOR EACH ROW EXECUTE FUNCTION lowered()",
            "INSERT INTO tag SELECT 'Tag' || n, 1 FROM generate_series(1, 20) AS s (n)",
            "INSERT INTO tag SELECT 'TAG' || n, 2 FROM generate_series(11, 30) AS s (n) \
             ON CONFLICT (name) DO UPDATE SET n = tag.n + excluded.n",
            "INSERT INTO tag SELECT 'tAg' || n, 9 FROM generate_series(1, 31) AS s (n) \
             ON CONFLICT DO NOTHING",
        ] {
            asked.does(text).await;
        }
        let all = "SELECT n, count(*), count(*) FILTER (WHERE name LIKE 'tag%') FROM tag \
                   GROUP BY n ORDER BY n";
        let wanted = [(1, 10), (2, 10), (3, 10), (9, 1)];
        let wanted = wanted.map(|(n, many)| [int(n), count(many), count(many)]);
        assert_eq!(asked.sql(all).await, wanted);
    });
}
