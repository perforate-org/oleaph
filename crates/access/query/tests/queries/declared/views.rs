//! Queries that are read by a name, wherever they were declared.

use oleaph_query::{Queries, Text, USER, Value};

use super::together::Within;
use super::{Asked, over, text};
use crate::graph::HERE;

const PERSON: &str = "CREATE TABLE person (id INT PRIMARY KEY, name VARCHAR(40), age SMALLINT)";
const PEOPLE: &str = "INSERT INTO person VALUES (1, 'Ann', 40), (2, 'Bob', 17), (3, 'Cy', 18)";
const GROWN: &str = "CREATE VIEW grown AS SELECT id, name FROM person WHERE age >= 18";
const NAMES: &str = "SELECT name FROM grown ORDER BY name";

async fn declare(asked: &Asked<'_>) {
    for statement in [PERSON, PEOPLE, GROWN] {
        asked.does(statement).await;
    }
}

/// The one column that `query` comes to, with what is not there as `-`.
async fn column(asked: &Asked<'_>, query: &str) -> Vec<String> {
    let rows = asked.sql(query).await;
    let cells = rows.iter().map(|row| match &**row {
        [Value::Null] => "-".to_owned(),
        [Value::Text(text)] => text.clone(),
        [other] => other.to_string(),
        other => panic!("{query}: {other:?}"),
    });
    cells.collect()
}

#[test]
fn who_knows_of_an_older_view_hears_of_the_newer() {
    over(730, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        // One that keeps what it knows, while others change it.
        let queries = Queries::new(cluster);
        let names = async || {
            let answer = queries.sql(HERE, NAMES, &[]).await;
            answer
                .map(|answer| answer.rows().to_vec())
                .map_err(|error| error.to_string())
        };
        assert_eq!(names().await.unwrap(), [[text("Ann")], [text("Cy")]]);
        asked
            .does("CREATE OR REPLACE VIEW grown AS SELECT id, name FROM person WHERE age < 18")
            .await;
        assert_eq!(names().await.unwrap(), [[text("Bob")]]);
        asked.does("DROP VIEW grown").await;
        // Vertices may have that label, and none does.
        assert!(names().await.unwrap().is_empty());
        asked.does("CREATE TABLE grown (name TEXT)").await;
        asked.does("INSERT INTO grown VALUES ('Dee')").await;
        assert_eq!(names().await.unwrap(), [[text("Dee")]]);
    });
}

#[test]
fn a_view_is_made_and_dropped_within_a_transaction() {
    over(731, async |cluster| {
        let asked = Asked(cluster);
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        within.does(&[PERSON, PEOPLE, GROWN]).await;
        let seen = within.ask(NAMES).await.unwrap();
        assert_eq!(seen, [[text("Ann")], [text("Cy")]]);
        asked.sql_fails("DROP VIEW grown", "there is no view").await;
        within.commit().await;
        assert_eq!(column(&asked, NAMES).await, ["Ann", "Cy"]);

        let mut later = Within::new(&queries);
        later
            .does(&["ALTER TABLE person DROP COLUMN age CASCADE"])
            .await;
        let gone = later.ask(NAMES).await.unwrap();
        assert!(gone.is_empty(), "{gone:?}");
        assert_eq!(
            column(&asked, NAMES).await,
            ["Ann", "Cy"],
            "nobody else sees it"
        );
    });
}

#[test]
fn a_view_may_ask_when_it_is() {
    over(732, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE event (id INT PRIMARY KEY, at TIMESTAMPTZ)",
            "INSERT INTO event VALUES (1, '1900-01-01T00:00:00Z'), (2, '2200-01-01T00:00:00Z')",
            "CREATE VIEW past AS SELECT id FROM event WHERE at < now()",
        ] {
            asked.does(statement).await;
        }
        assert_eq!(column(&asked, "SELECT * FROM past").await, ["1"]);
    });
}

#[test]
fn the_system_tells_of_views() {
    over(733, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        for statement in [
            "CREATE VIEW \"Few\" (who, long) AS SELECT name, 2.5 FROM grown",
            "COMMENT ON VIEW grown IS 'of age'",
            "CREATE SEQUENCE s",
        ] {
            asked.does(statement).await;
        }
        let of = "c.relname IN ('grown', 'Few')";
        for (query, wanted) in [
            (
                "SELECT viewname || ': ' || definition FROM pg_views WHERE schemaname = 'public' \
                 ORDER BY 1"
                    .to_owned(),
                vec![
                    "Few:  SELECT * FROM (SELECT name, 2.5 FROM grown) AS \"Few\" (who, long);",
                    "grown:  SELECT id, name FROM person WHERE age >= 18;",
                ],
            ),
            (
                "SELECT table_name || view_definition FROM information_schema.views \
                 WHERE table_schema = 'public' AND table_name = 'grown'"
                    .to_owned(),
                vec!["grown SELECT id, name FROM person WHERE age >= 18;"],
            ),
            (
                "SELECT table_name || ' ' || table_type || ' ' || is_insertable_into \
                 FROM information_schema.tables WHERE table_schema = 'public' ORDER BY 1"
                    .to_owned(),
                vec!["Few VIEW NO", "grown VIEW NO", "person BASE TABLE YES"],
            ),
            (
                "SELECT table_name || '.' || column_name || ' ' || is_updatable \
                 FROM information_schema.columns \
                 WHERE table_schema = 'public' AND ordinal_position = 1 ORDER BY 1"
                    .to_owned(),
                vec!["Few.who NO", "grown.id NO", "person.id YES"],
            ),
            (
                format!("SELECT relkind::text FROM pg_class c WHERE {of} AND relhasrules"),
                vec!["v", "v"],
            ),
            (
                format!(
                    "SELECT c.relname || '.' || a.attname || ' ' || \
                     format_type(a.atttypid, a.atttypmod) FROM pg_attribute a \
                     JOIN pg_class c ON c.oid = a.attrelid WHERE {of} ORDER BY 1"
                ),
                vec![
                    "Few.long numeric",
                    "Few.who character varying(40)",
                    "grown.id integer",
                    "grown.name character varying(40)",
                ],
            ),
            (
                "SELECT pg_get_viewdef('grown'::regclass, true)".to_owned(),
                vec![" SELECT id, name FROM person WHERE age >= 18;"],
            ),
            (
                "SELECT pg_get_viewdef('person'::regclass)".to_owned(),
                vec!["-"],
            ),
            (
                "SELECT obj_description('grown'::regclass, 'pg_class')".to_owned(),
                vec!["of age"],
            ),
            (
                // What each view reads, as clients put them in order by.
                "SELECT v.relname || ' ' || t.relname || '.' || a.attname FROM pg_depend d \
                 JOIN pg_rewrite r ON r.oid = d.objid AND d.classid = 'pg_rewrite'::regclass \
                 JOIN pg_class v ON v.oid = r.ev_class JOIN pg_class t ON t.oid = d.refobjid \
                 JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = d.refobjsubid \
                 WHERE d.deptype = 'n' ORDER BY 1"
                    .to_owned(),
                vec![
                    "Few grown.name",
                    "grown person.age",
                    "grown person.id",
                    "grown person.name",
                ],
            ),
        ] {
            assert_eq!(column(&asked, &query).await, wanted, "{query}");
        }
        asked.does("DROP VIEW \"Few\"").await;
        asked.does("DROP VIEW grown").await;
    });
}

#[test]
fn a_view_is_a_rule_of_its_own() {
    over(735, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        asked
            .does("CREATE VIEW \"Few\" (who) AS SELECT name FROM grown")
            .await;
        for (query, wanted) in [
            (
                "SELECT pg_get_ruledef(r.oid) FROM pg_rewrite r JOIN pg_class c \
                 ON c.oid = r.ev_class WHERE c.relname IN ('grown', 'Few') ORDER BY c.relname",
                vec![
                    "CREATE RULE \"_RETURN\" AS\n    ON SELECT TO public.\"Few\" DO INSTEAD  SELECT \
                     * FROM (SELECT name FROM grown) AS \"Few\" (who);",
                    "CREATE RULE \"_RETURN\" AS\n    ON SELECT TO public.grown DO INSTEAD  SELECT \
                     id, name FROM person WHERE age >= 18;",
                ],
            ),
            (
                "SELECT split_part(pg_get_ruledef('grown'::regclass::oid, true), chr(10), 2)",
                vec![
                    "    ON SELECT TO grown DO INSTEAD  SELECT id, name FROM person \
                     WHERE age >= 18;",
                ],
            ),
            ("SELECT pg_get_ruledef('person'::regclass::oid)", vec!["-"]),
        ] {
            assert_eq!(column(&asked, query).await, wanted, "{query}");
        }
    });
}

#[test]
fn a_view_that_asks_who_asks_is_told() {
    over(734, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE VIEW me AS SELECT current_user AS who")
            .await;
        let queries = Queries::new(cluster);
        let user = [(USER.to_owned(), text("yan"))].into();
        let answer = queries
            .ask(HERE, Text::sql("SELECT * FROM me"), &user)
            .await;
        assert_eq!(answer.unwrap().rows(), [[text("yan")]]);
    });
}
