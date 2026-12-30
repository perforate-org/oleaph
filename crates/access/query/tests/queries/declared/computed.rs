//! Columns that are computed of others, and indexes of what is computed, on more
//! shards than one.

use futures_util::future::join3;
use oleaph_query::Value;

use super::{Asked, over, text, told};

const PERSON: &str = "CREATE TABLE person (id INTEGER PRIMARY KEY, mail TEXT, gone BOOL DEFAULT false, \
     low TEXT GENERATED ALWAYS AS (lower(mail)) STORED)";
const FOUR: &str =
    "INSERT INTO person (id, mail) VALUES (1, 'Ada'), (2, 'BOB'), (3, 'Cy'), (4, 'dee')";

#[test]
fn what_is_computed_follows_its_columns_and_their_names() {
    over(760, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            PERSON,
            FOUR,
            "ALTER TABLE person RENAME COLUMN mail TO address",
            "UPDATE person SET address = 'EVE' WHERE id = 2",
            "INSERT INTO person (id, address) VALUES (5, 'FAY')",
        ] {
            asked.does(statement).await;
        }
        asked
            .writes("INSERT (:person {id: 6, address: 'GUS'})")
            .await;
        let lows = "SELECT low FROM person ORDER BY id";
        assert_eq!(
            told(&asked, lows).await,
            ["ada", "eve", "cy", "dee", "fay", "gus"]
        );
        let said = "SELECT generation_expression FROM information_schema.columns \
             WHERE table_name = 'person' AND is_generated = 'ALWAYS'";
        assert_eq!(told(&asked, said).await, ["lower(address)"]);
        asked
            .sql_fails("ALTER TABLE person DROP COLUMN address", "low")
            .await;
        asked.does("ALTER TABLE person DROP COLUMN low").await;
        asked.does("ALTER TABLE person DROP COLUMN address").await;
    });
}

#[test]
fn rows_of_every_shard_get_a_column_that_is_added() {
    over(761, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE person (id INTEGER PRIMARY KEY, mail TEXT)",
            FOUR,
            "ALTER TABLE person ADD COLUMN low TEXT GENERATED ALWAYS AS (lower(mail)) STORED",
            "CREATE INDEX lows ON person (low)",
        ] {
            asked.does(statement).await;
        }
        let bob = "SELECT id FROM person WHERE low = 'bob'";
        assert_eq!(asked.sql(bob).await, [[Value::Int32(2)]]);
        asked
            .does("UPDATE person SET mail = 'Bea' WHERE id = 2")
            .await;
        assert!(asked.sql(bob).await.is_empty());
        let lows = "SELECT low FROM person WHERE low > 'b' ORDER BY low";
        assert_eq!(told(&asked, lows).await, ["bea", "cy", "dee"]);
    });
}

#[test]
fn one_value_that_is_computed_is_taken_once_over_all_shards() {
    over(762, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            PERSON,
            FOUR,
            "CREATE UNIQUE INDEX once ON person (lower(mail)) WHERE NOT gone",
            "ALTER TABLE person RENAME COLUMN mail TO address",
            "ALTER TABLE person RENAME COLUMN gone TO left_us",
        ] {
            asked.does(statement).await;
        }
        let taken = "only one may";
        asked
            .sql_fails("INSERT INTO person (id, address) VALUES (5, 'ADA')", taken)
            .await;
        asked
            .does("INSERT INTO person (id, address, left_us) VALUES (5, 'ADA', true)")
            .await;
        asked
            .sql_fails("UPDATE person SET left_us = false WHERE id = 5", taken)
            .await;
        asked
            .does(
                "INSERT INTO person (id, address) VALUES (6, 'aDA') \
                 ON CONFLICT (lower(address)) WHERE NOT left_us \
                 DO UPDATE SET address = excluded.address",
            )
            .await;
        let now = "SELECT address FROM person ORDER BY id";
        assert_eq!(told(&asked, now).await, ["aDA", "BOB", "Cy", "dee", "ADA"]);
        let made = "SELECT indexdef FROM pg_indexes WHERE indexname = 'once'";
        assert_eq!(
            told(&asked, made).await,
            ["CREATE UNIQUE INDEX once ON public.person USING btree \
              (lower(address)) WHERE (NOT left_us)"]
        );
        asked.does("ALTER TABLE person DROP COLUMN left_us").await;
        assert!(asked.sql(made).await.is_empty());
        asked
            .does("INSERT INTO person (id, address) VALUES (7, 'ada')")
            .await;
        let again = "CREATE UNIQUE INDEX once ON person (lower(address))";
        asked.sql_fails(again, taken).await;
    });
}

#[test]
fn an_index_of_what_is_computed_is_made_while_others_write() {
    over(763, async |cluster| {
        let asked = Asked(cluster);
        asked.does(PERSON).await;
        asked.does(FOUR).await;
        let writes = async |from: i32| {
            for id in (from..from + 24).step_by(2) {
                let insert = format!("INSERT INTO person (id, mail) VALUES ({id}, 'Mail{id}')");
                asked.does(&insert).await;
                let update = format!("UPDATE person SET mail = 'New{id}' WHERE id = {id}");
                asked.does(&update).await;
            }
        };
        let index = asked.does("CREATE INDEX odd ON person (upper(mail)) WHERE id > 4");
        let _done = join3(index, writes(10), writes(11)).await;
        for id in 10..34 {
            let sought = format!("SELECT id FROM person WHERE upper(mail) = 'NEW{id}' AND id > 4");
            assert_eq!(asked.sql(&sought).await, [[Value::Int32(id)]], "{id}");
        }
        let old = "SELECT mail FROM person WHERE upper(mail) = 'BOB'";
        assert_eq!(asked.sql(old).await, [[text("BOB")]]);
    });
}
