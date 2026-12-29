//! What is said of what is declared.

use oleaph_query::Value;

use super::{Asked, over};

/// All that is said, in the order of the texts.
const SAID: &str = "SELECT description FROM pg_description \
                    WHERE classoid <> 'pg_namespace'::regclass ORDER BY description";

/// The texts that `question` comes to.
async fn told(asked: &Asked<'_>, question: &str) -> Vec<String> {
    let rows = asked.sql(question).await;
    let texts = rows.iter().map(|row| match &**row {
        [Value::Text(text)] => text.clone(),
        [Value::Null] => "-".to_owned(),
        other => panic!("{question}: {other:?}"),
    });
    texts.collect()
}

/// Declares tables with all that something may be said of, and says it.
async fn declare(asked: &Asked<'_>) {
    for statement in [
        "CREATE TABLE users (id INT PRIMARY KEY, name TEXT, CONSTRAINT short CHECK (name < 'z'))",
        "CREATE TABLE orders (id INT PRIMARY KEY, buyer INT, \
         CONSTRAINT bought FOREIGN KEY (buyer) REFERENCES users)",
        "CREATE INDEX by_name ON users (name)",
        "CREATE SEQUENCE s",
        "COMMENT ON TABLE public.users IS 'who buys'",
        "COMMENT ON COLUMN public.users.name IS 'as they say it'",
        "COMMENT ON CONSTRAINT short ON users IS 'a condition'",
        "COMMENT ON CONSTRAINT users_pkey ON users IS 'a key'",
        "COMMENT ON CONSTRAINT bought ON orders IS 'a reference'",
        "COMMENT ON INDEX by_name IS 'an index'",
        "COMMENT ON SEQUENCE s IS 'a sequence'",
    ] {
        asked.does(statement).await;
    }
}

#[test]
fn what_is_said_is_told() {
    over(720, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        let all = [
            "a condition",
            "a key",
            "a reference",
            "a sequence",
            "an index",
            "as they say it",
            "who buys",
        ];
        assert_eq!(told(&asked, SAID).await, all);
        for (question, wanted) in [
            ("obj_description('users'::regclass, 'pg_class')", "who buys"),
            ("obj_description('users'::regclass)", "who buys"),
            ("obj_description('users'::regclass, 'pg_constraint')", "-"),
            ("obj_description('orders'::regclass)", "-"),
            ("obj_description('by_name'::regclass)", "an index"),
            ("obj_description('s'::regclass, 'pg_class')", "a sequence"),
            ("col_description('users'::regclass, 2)", "as they say it"),
            ("col_description('users'::regclass, 1)", "-"),
            ("col_description('users'::regclass, NULL)", "-"),
            ("col_description('orders'::regclass, 2)", "-"),
        ] {
            let asks = format!("SELECT {question}");
            assert_eq!(told(&asked, &asks).await, [wanted], "{question}");
        }
        let rules = "SELECT d.description FROM pg_description d JOIN pg_constraint c \
                     ON c.oid = d.objoid AND d.classoid = 'pg_constraint'::regclass \
                     WHERE c.conname = 'bought' AND d.objsubid = 0";
        assert_eq!(told(&asked, rules).await, ["a reference"]);
    });
}

#[test]
fn what_is_said_goes_with_what_it_is_of() {
    over(721, async |cluster| {
        let asked = Asked(cluster);
        declare(&asked).await;
        asked.does("COMMENT ON TABLE users IS 'buyers'").await;
        asked.does("COMMENT ON INDEX by_name IS NULL").await;
        asked.does("COMMENT ON INDEX by_name IS NULL").await;
        asked
            .does("COMMENT ON CONSTRAINT users_pkey ON users IS ''")
            .await;
        asked
            .does("ALTER TABLE users DROP COLUMN name CASCADE")
            .await;
        let left = ["a reference", "a sequence", "buyers"];
        assert_eq!(told(&asked, SAID).await, left);
        asked
            .does("ALTER TABLE orders DROP CONSTRAINT bought")
            .await;
        asked.does("DROP SEQUENCE s").await;
        assert_eq!(told(&asked, SAID).await, ["buyers"]);
        asked.does("DROP TABLE users").await;
        asked.does("CREATE TABLE users (id INT)").await;
        assert_eq!(told(&asked, SAID).await, [""; 0]);
    });
}

#[test]
fn nothing_is_said_of_what_is_not_there() {
    over(722, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE TABLE t (id INT)").await;
        for (statement, why) in [
            ("TABLE u IS 'x'", "u"),
            ("COLUMN u.id IS 'x'", "u"),
            ("COLUMN t.a IS 'x'", "a"),
            ("CONSTRAINT c ON t IS 'x'", "c"),
            ("CONSTRAINT c ON u IS 'x'", "u"),
            ("INDEX i IS 'x'", "there is no index called i"),
            ("SEQUENCE s IS 'x'", "s"),
        ] {
            asked
                .sql_fails(&format!("COMMENT ON {statement}"), why)
                .await;
        }
        assert_eq!(told(&asked, SAID).await, [""; 0]);
    });
}
