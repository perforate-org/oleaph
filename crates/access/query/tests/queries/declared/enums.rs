//! Columns whose values are labels, wherever their rows are.

use oleaph_query::{Queries, Value};

use super::together::Within;
use super::{Asked, over, text};
use crate::graph::HERE;

const MOOD: &str = "CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy')";
const PERSON: &str = "CREATE TABLE person (id INT PRIMARY KEY, m mood DEFAULT 'ok', each mood[] \
                      DEFAULT '{ok,sad}')";
const PEOPLE: &str = "INSERT INTO person VALUES (1, 'happy'), (2, 'sad'), (3, NULL)";
const MOODS: &str = "SELECT m FROM person ORDER BY m";

async fn declare(asked: &Asked<'_>) {
    for statement in [MOOD, PERSON, PEOPLE] {
        asked.does(statement).await;
    }
}

/// The rows that `query` comes to, with a space between columns and what is not
/// there as `-`.
async fn told(asked: &Asked<'_>, query: &str) -> Vec<String> {
    let rows = asked.sql(query).await;
    let cells = rows.iter().map(|row| {
        let cells = row.iter().map(|cell| {
            if let Value::Text(text) = cell {
                text.clone()
            } else if *cell == Value::Null {
                "-".to_owned()
            } else {
                cell.to_string()
            }
        });
        cells.collect::<Vec<_>>().join(" ")
    });
    cells.collect()
}

#[test]
fn who_knows_of_older_labels_hears_of_the_newer() {
    over(740, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        // One that keeps what it knows, while others change it.
        let queries = Queries::new(cluster);
        let ask = async |query: &str| {
            let answer = queries.sql(HERE, query, &[]).await;
            answer.map(|answer| answer.rows().to_vec())
        };
        let moods = [[text("sad")], [text("happy")], [Value::Null]];
        assert_eq!(ask(MOODS).await.unwrap(), moods);
        asked
            .does("ALTER TYPE mood ADD VALUE 'worst' BEFORE 'sad'")
            .await;
        let _none = ask("UPDATE person SET m = 'worst' WHERE m = 'happy'")
            .await
            .unwrap();
        let worse = [[text("worst")], [text("sad")], [Value::Null]];
        assert_eq!(ask(MOODS).await.unwrap(), worse);
        asked
            .does("ALTER TYPE mood RENAME VALUE 'sad' TO 'low'")
            .await;
        let low = [[text("worst")], [text("low")], [Value::Null]];
        assert_eq!(ask(MOODS).await.unwrap(), low);
        let _nothing = ask("INSERT INTO person VALUES (4, 'low')").await.unwrap();
        let refused = ask("INSERT INTO person VALUES (5, 'sad')").await;
        assert!(
            refused
                .unwrap_err()
                .to_string()
                .contains("invalid input value for enum mood")
        );
        assert_eq!(
            told(&asked, "SELECT id FROM person WHERE m = 'low' ORDER BY id").await,
            ["2", "4"]
        );
    });
}

#[test]
fn a_type_goes_with_the_columns_of_it() {
    over(741, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        asked.sql_fails("DROP TYPE mood", "person").await;
        asked.does("ALTER TYPE mood RENAME TO feeling").await;
        asked.sql_fails("DROP TYPE mood", "mood").await;
        asked.does("DROP TYPE feeling CASCADE").await;
        assert_eq!(
            told(&asked, "SELECT * FROM person ORDER BY id").await,
            ["1", "2", "3"]
        );
        asked.does("DROP TYPE IF EXISTS feeling").await;
        asked.does(MOOD).await;
        asked.sql_fails(MOOD, "mood").await;
        asked
            .does("ALTER TYPE mood ADD VALUE IF NOT EXISTS 'ok'")
            .await;
    });
}

#[test]
fn a_type_is_made_within_a_transaction() {
    over(742, async |cluster| {
        let asked = Asked(cluster);
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        within.does(&[MOOD, PERSON, PEOPLE]).await;
        let seen = within.ask(MOODS).await.unwrap();
        assert_eq!(seen, [[text("sad")], [text("happy")], [Value::Null]]);
        asked.sql_fails("DROP TYPE mood", "mood").await;
        within.commit().await;
        assert_eq!(told(&asked, MOODS).await, ["sad", "happy", "-"]);

        let mut later = Within::new(&queries);
        later
            .does(&["ALTER TYPE mood RENAME VALUE 'sad' TO 'low'"])
            .await;
        let changed = later.ask(MOODS).await.unwrap();
        assert_eq!(changed, [[text("low")], [text("happy")], [Value::Null]]);
        assert_eq!(told(&asked, MOODS).await, ["sad", "happy", "-"]);
        later.commit().await;
        assert_eq!(told(&asked, MOODS).await, ["low", "happy", "-"]);
    });
}

#[test]
fn a_type_is_made_anew_within_a_transaction() {
    // As Prisma has it.
    const RENAMED: [&str; 7] = [
        "CREATE TYPE \"mood_new\" AS ENUM ('happy', 'sad')",
        "ALTER TABLE \"person\" ALTER COLUMN \"m\" DROP DEFAULT",
        "ALTER TABLE \"person\" ALTER COLUMN \"m\" TYPE \"mood_new\" \
         USING (\"m\"::text::\"mood_new\")",
        "ALTER TYPE \"mood\" RENAME TO \"mood_old\"",
        "ALTER TYPE \"mood_new\" RENAME TO \"mood\"",
        "DROP TYPE \"public\".\"mood_old\"",
        "ALTER TABLE \"person\" ALTER COLUMN \"m\" SET DEFAULT 'happy'",
    ];
    // As Drizzle has it.
    const DROPPED: [&str; 6] = [
        "ALTER TABLE \"person\" ALTER COLUMN \"m\" SET DATA TYPE text",
        "ALTER TABLE \"person\" ALTER COLUMN \"m\" SET DEFAULT 'sad'::text",
        "DROP TYPE \"public\".\"mood\"",
        "CREATE TYPE \"public\".\"mood\" AS ENUM('sad', 'glad', 'happy')",
        "ALTER TABLE \"person\" ALTER COLUMN \"m\" SET DEFAULT 'sad'::\"public\".\"mood\"",
        "ALTER TABLE \"person\" ALTER COLUMN \"m\" SET DATA TYPE \"public\".\"mood\" \
         USING \"m\"::\"public\".\"mood\"",
    ];
    over(745, async |cluster| {
        let asked = Asked(cluster);
        let person = "CREATE TABLE person (id INT PRIMARY KEY, m mood DEFAULT 'ok')";
        for statement in [MOOD, person, PEOPLE] {
            asked.does(statement).await;
        }
        let queries = Queries::new(cluster);
        for (steps, moods, added) in [
            (
                &RENAMED[..],
                ["happy", "sad", "-"],
                "INSERT INTO person VALUES (4)",
            ),
            (
                &DROPPED[..],
                ["sad", "happy", "happy"],
                "INSERT INTO person VALUES (5, 'glad')",
            ),
        ] {
            let mut within = Within::new(&queries);
            within.does(steps).await;
            within.commit().await;
            assert_eq!(told(&asked, &format!("{MOODS} LIMIT 3")).await, moods);
            asked.does(added).await;
        }
        asked
            .sql_fails(
                "UPDATE person SET m = 'ok'",
                "invalid input value for enum mood",
            )
            .await;
        assert_eq!(
            told(&asked, MOODS).await,
            ["sad", "glad", "happy", "happy", "-"]
        );
    });
}

#[test]
fn the_system_tells_of_labels() {
    over(743, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        for statement in [
            "CREATE TYPE \"Size\" AS ENUM ('s')",
            "COMMENT ON TYPE mood IS 'how one is'",
            "CREATE TABLE felt (id INT PRIMARY KEY, m mood NOT NULL)",
            "CREATE VIEW moods AS SELECT m, id FROM person",
            "CREATE VIEW told AS SELECT m, ARRAY[m] AS ms, ARRAY[id] AS ids, \
             ARRAY[to_jsonb(id)] AS js FROM felt",
        ] {
            asked.does(statement).await;
        }
        for (query, wanted) in [
            (
                "SELECT t.typname, e.enumsortorder, e.enumlabel FROM pg_type t \
                 JOIN pg_enum e ON e.enumtypid = t.oid ORDER BY 1, 2",
                vec!["Size 1 s", "mood 1 sad", "mood 2 ok", "mood 3 happy"],
            ),
            (
                "SELECT t.typname, t.typtype, a.typname, n.nspname, t.typlen, a.typlen \
                 FROM pg_type t \
                 JOIN pg_type a ON a.oid = t.typarray JOIN pg_namespace n ON \
                 n.oid = t.typnamespace WHERE t.typtype = 'e' ORDER BY 1",
                vec!["Size e _Size public 4 -1", "mood e _mood public 4 -1"],
            ),
            (
                "SELECT c.relname, a.attname, format_type(a.atttypid, a.atttypmod), \
                 pg_get_expr(d.adbin, d.adrelid) FROM pg_attribute a \
                 JOIN pg_class c ON c.oid = a.attrelid \
                 LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum \
                 WHERE c.relname IN ('person', 'moods', 'told') ORDER BY 1, a.attnum",
                vec![
                    "moods m mood -",
                    "moods id integer -",
                    "person id integer -",
                    "person m mood 'ok'::mood",
                    "person each mood[] '{ok,sad}'::mood[]",
                    "told m mood -",
                    "told ms mood[] -",
                    "told ids integer[] -",
                    "told js jsonb[] -",
                ],
            ),
            (
                "SELECT attname, attlen, attalign, attstorage FROM pg_attribute \
                 WHERE attrelid = 'person'::regclass ORDER BY attnum",
                vec!["id 4 i p", "m 4 i p", "each -1 i x"],
            ),
            (
                "SELECT column_name, data_type, udt_schema, udt_name FROM \
                 information_schema.columns WHERE table_name = 'person' ORDER BY ordinal_position",
                vec![
                    "id integer pg_catalog int4",
                    "m USER-DEFINED public mood",
                    "each ARRAY public _mood",
                ],
            ),
            (
                "SELECT obj_description('mood'::regtype, 'pg_type'), 'mood[]'::regtype::text, \
                 '\"Size\"'::regtype::text, 'public._mood'::regtype::text",
                vec!["how one is mood[] \"Size\" mood[]"],
            ),
            (
                "SELECT pg_char_to_encoding('UTF8'), pg_char_to_encoding('latin1')",
                vec!["6 -1"],
            ),
        ] {
            assert_eq!(told(&asked, query).await, wanted, "{query}");
        }
        let renamed = "ALTER TYPE mood RENAME TO feeling";
        asked.does(renamed).await;
        let query = "SELECT obj_description(oid) FROM pg_type WHERE typname = 'feeling'";
        assert_eq!(told(&asked, query).await, ["how one is"]);
    });
}
