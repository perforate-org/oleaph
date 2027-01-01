//! Keys and indexes of several columns, which come and go by themselves.

use std::collections::BTreeMap;

use futures_util::future::join3;
use oleaph_query::{Queries, Text, Unanswered, Value};
use oleaph_sim::Cluster;

use super::together::Within;
use super::{Asked, over, text};
use crate::graph::HERE;

const PAGE: &str = "CREATE TABLE page (book INTEGER NOT NULL, nth INTEGER NOT NULL, says TEXT, \
                    UNIQUE (says, nth))";

#[test]
fn keys_and_indexes_of_a_table_come_and_go() {
    over(330, async |cluster| {
        let asked = Asked(cluster);
        asked.does(PAGE).await;
        asked
            .does("INSERT INTO page VALUES (1, 1, 'a'), (1, 2, 'a'), (2, 1, 'b'), (1, 2, NULL)")
            .await;
        asked
            .sql_fails("INSERT INTO page VALUES (3, 1, 'a')", "only one may")
            .await;
        let key = "ALTER TABLE page ADD PRIMARY KEY (book, nth)";
        asked.sql_fails(key, "only one may").await;
        asked
            .sql_fails("ALTER TABLE page ADD PRIMARY KEY (says)", "may not be null")
            .await;
        // Nothing of it is left behind.
        asked.does("INSERT INTO page VALUES (1, 2, 'c')").await;
        asked
            .does("DELETE FROM page WHERE says IS NULL OR says = 'c'")
            .await;
        asked.does(key).await;
        asked
            .sql_fails("INSERT INTO page VALUES (1, 2, 'c')", "only one may")
            .await;
        asked
            .gql_fails("INSERT (:page {book: 2, nth: 1})", "only one may")
            .await;
        asked
            .does("CREATE INDEX lately ON page (book, says DESC)")
            .await;
        asked
            .does("CREATE INDEX IF NOT EXISTS lately ON page (nth)")
            .await;
        asked
            .sql_fails("CREATE INDEX lately ON page (nth)", "lately")
            .await;
        let last = "SELECT says FROM page WHERE book = 1 ORDER BY says DESC, nth DESC LIMIT 1";
        assert_eq!(asked.sql(last).await, [[text("a")]]);
        asked.sql_fails("DROP INDEX page_pkey", "needs that").await;
        asked.does("DROP INDEX lately").await;
        asked.sql_fails("DROP INDEX lately", "lately").await;
        asked.does("DROP INDEX IF EXISTS lately").await;
        let gone = "ALTER TABLE page DROP CONSTRAINT page_pkey";
        asked.does(gone).await;
        asked.sql_fails(gone, "page_pkey").await;
        asked.does("INSERT INTO page VALUES (1, 2, 'c')").await;
        asked
            .does("ALTER TABLE page DROP CONSTRAINT IF EXISTS page_pkey")
            .await;
        asked
            .does("ALTER TABLE page ADD COLUMN IF NOT EXISTS says TEXT")
            .await;
        asked.does("ALTER TABLE page DROP COLUMN nth").await;
        asked.does("INSERT INTO page VALUES (3, 'a')").await;
    });
}

#[test]
fn nulls_are_told_apart_or_not_as_a_key_says() {
    over(332, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE TABLE seat (a INTEGER, b INTEGER)").await;
        asked
            .does("INSERT INTO seat VALUES (1, NULL), (1, NULL)")
            .await;
        let alike = "ALTER TABLE seat ADD CONSTRAINT alike UNIQUE NULLS NOT DISTINCT (a, b)";
        asked.sql_fails(alike, "only one may").await;
        asked
            .does("ALTER TABLE seat ADD CONSTRAINT apart UNIQUE (a, b)")
            .await;
        // The one does not see to what the other does.
        asked.sql_fails(alike, "only one may").await;
        asked.does("DELETE FROM seat").await;
        asked.does(alike).await;
        asked
            .sql_fails(
                "INSERT INTO seat VALUES (NULL, 1), (NULL, 1)",
                "only one may",
            )
            .await;
        asked.sql_fails("DROP INDEX alike", "needs that").await;
        asked.does("ALTER TABLE seat DROP CONSTRAINT alike").await;
        asked
            .does("INSERT INTO seat VALUES (NULL, 1), (NULL, 1)")
            .await;
        let index = "CREATE UNIQUE INDEX few ON seat (b) NULLS NOT DISTINCT WHERE a IS NOT NULL";
        asked.does(index).await;
        asked
            .does("INSERT INTO seat VALUES (NULL, NULL), (NULL, NULL), (1, NULL)")
            .await;
        asked
            .sql_fails("INSERT INTO seat VALUES (2, NULL)", "only one may")
            .await;
    });
}

#[test]
fn a_table_whose_key_has_the_name_of_another_index_does_not_come_to_be() {
    over(331, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE TABLE other (a INTEGER)").await;
        asked.does("CREATE INDEX mine ON other (a)").await;
        let table = "CREATE TABLE page (a INTEGER, b INTEGER, CONSTRAINT mine UNIQUE (a, b))";
        asked.sql_fails(table, "mine").await;
        asked.does("CREATE TABLE page (a TEXT)").await;
        asked.does("DROP TABLE page").await;
        asked.does("DROP INDEX mine").await;
        asked.does(table).await;
    });
}

/// Writes pages of which another may have some, and says how many it wrote.
async fn busy(cluster: &Cluster, from: i64) -> i64 {
    let queries = Queries::new(cluster);
    let mut written = 0;
    for nth in from..from + 10 {
        let insert = format!("INSERT INTO page VALUES (1, {nth}, NULL)");
        match queries
            .ask(HERE, Text::sql(&insert), &BTreeMap::default())
            .await
        {
            Ok(_) => written += 1,
            Err(Unanswered::Taken(_)) => {}
            Err(error) => panic!("{insert}: {error}"),
        }
    }
    written
}

#[test]
fn a_key_comes_while_others_write_or_not_at_all() {
    let mut came = 0;
    for seed in 340..342 {
        let outcome = std::cell::Cell::new(false);
        over(seed, async |cluster| {
            let asked = Asked(cluster);
            asked.does(PAGE).await;
            let key = "ALTER TABLE page ADD CONSTRAINT once UNIQUE (book, nth)";
            let bind = asked.ask(Text::sql(key));
            let (one, two, bound) = Box::pin(join3(
                busy(cluster, 0),
                busy(cluster, if seed % 2 == 0 { 5 } else { 10 }),
                bind,
            ))
            .await;
            let counted = "SELECT count(*) FROM page";
            assert_eq!(asked.sql(counted).await, [[Value::Int64(one + two)]]);
            let twice = "SELECT nth FROM page GROUP BY nth HAVING count(*) > 1";
            let again = asked.ask(Text::sql("INSERT INTO page VALUES (1, 0, NULL)"));
            match bound {
                Ok(_) => {
                    outcome.set(true);
                    assert_eq!(asked.sql(twice).await, Vec::<Vec<Value>>::new());
                    assert!(again.await.is_err());
                }
                Err(Unanswered::Taken(_)) => {
                    assert_ne!(asked.sql(twice).await, Vec::<Vec<Value>>::new());
                    assert!(again.await.is_ok());
                }
                Err(error) => panic!("{key}: {error}"),
            }
        });
        came += usize::from(outcome.get());
    }
    assert!(came >= 1, "it does where no two are the same");
}

#[test]
fn a_row_is_read_beside_a_group_that_its_primary_key_settles() {
    over(751, async |cluster| {
        let asked = Asked(cluster);
        for statement in [
            "CREATE TABLE team (id INT PRIMARY KEY, name TEXT)",
            "CREATE TABLE pay (a INT, b INT, says TEXT, mail TEXT UNIQUE, PRIMARY KEY (a, b))",
            "INSERT INTO team VALUES (1, 'red'), (2, 'blue')",
            "INSERT INTO pay VALUES (1, 1, 'x', 'p'), (1, 2, 'y', NULL), (2, 1, 'z', NULL)",
        ] {
            asked.does(statement).await;
        }
        let by_one = "SELECT t.name, count(*) FROM team t JOIN pay p ON p.a = t.id \
                      GROUP BY t.id ORDER BY t.name";
        let wanted =
            [("blue", 1), ("red", 2)].map(|(name, count)| [text(name), Value::Int64(count)]);
        assert_eq!(asked.sql(by_one).await, wanted);
        let by_two = "SELECT says FROM pay GROUP BY b, a ORDER BY says";
        assert_eq!(
            asked.sql(by_two).await,
            ["x", "y", "z"].map(|says| [text(says)])
        );
        // Of several rows: those with a part of the key, or without what may be NULL.
        for key in ["a", "mail"] {
            let sql = format!("SELECT says FROM pay GROUP BY {key}");
            asked
                .sql_fails(&sql, "\"pay.says\" must appear in the GROUP BY clause")
                .await;
        }
    });
}

/// Writes notes of a tag that all have and of some that few have, and takes some of
/// these away.
async fn noting(cluster: &Cluster, from: i64) {
    let asked = Asked(cluster);
    for id in from..from + 4 {
        let few = id % 5;
        let note = format!("({id}, '{{all,t{few}}}', '{{\"n\": {few}, \"all\": [true]}}')");
        asked.does(&format!("INSERT INTO note VALUES {note}")).await;
    }
    let less = format!("UPDATE note SET tags = '{{all}}', doc = doc - 'n' WHERE id = {from}");
    asked.does(&less).await;
    let none = format!("DELETE FROM note WHERE id = {from} + 1");
    asked.does(&none).await;
}

#[test]
fn what_is_in_a_column_is_found_by_an_index_of_it() {
    over(780, async |cluster| {
        let asked = Asked(cluster);
        let note = "CREATE TABLE note (id INT PRIMARY KEY, tags TEXT[], doc JSONB)";
        asked.does(note).await;
        // More of one tag than are read at first, on both shards.
        let many = "INSERT INTO note SELECT n, ARRAY['all', 't' || n % 300], \
                    jsonb_build_object('n', n % 300, 'all', jsonb_build_array(true)) \
                    FROM generate_series(100, 999) AS s (n)";
        asked.does(many).await;
        let index = "CREATE INDEX had ON note USING gin (tags, doc jsonb_path_ops)";
        let made = Box::pin(join3(
            noting(cluster, 0),
            noting(cluster, 10),
            asked.does(index),
        ));
        let ((), (), ()) = made.await;
        for (condition, wanted) in [
            ("tags @> '{t3,all}'", &[3, 13, 303, 603, 903][..]),
            (
                "doc @> '{\"n\": 3, \"all\": [true]}'",
                &[3, 13, 303, 603, 903],
            ),
            (
                "doc @> '{\"n\": 7}' OR 't8' = ANY (tags)",
                &[307, 308, 607, 608, 907, 908],
            ),
            ("tags && '{t0,t10}' AND doc @> '{\"all\": true}'", &[]),
            ("tags && '{t0,t1}'", &[300, 301, 600, 601, 900, 901]),
        ] {
            let text = format!("SELECT id FROM note WHERE {condition} ORDER BY id");
            let wanted: Vec<_> = wanted.iter().map(|id| [Value::Int32(*id)]).collect();
            assert_eq!(asked.sql(&text).await, wanted, "{condition}");
        }
        let all = "SELECT count(*) FROM note WHERE tags @> ARRAY['all'] AND tags && ARRAY['all']";
        let every = "SELECT count(*) FROM note";
        assert_eq!(asked.sql(all).await, asked.sql(every).await);
        asked
            .does("ALTER TABLE note RENAME COLUMN tags TO marks")
            .await;
        let marked = "SELECT id FROM note WHERE marks @> '{all,t2}' ORDER BY id";
        let wanted = [2, 12, 302, 602, 902].map(|id| [Value::Int32(id)]);
        assert_eq!(asked.sql(marked).await, wanted);
        // A transaction finds them by the same index, and what it wrote itself.
        let queries = Queries::new(cluster);
        let mut within = Within::new(&queries);
        let fewer = "DELETE FROM note WHERE marks @> '{all,t2}' AND id > 300";
        let more = "INSERT INTO note VALUES (5, '{t2,all}', '{}')";
        within.does(&[fewer, more]).await;
        let left = [2, 5, 12].map(|id| [Value::Int32(id)]);
        assert_eq!(within.ask(marked).await.unwrap(), left);
        within.commit().await;
        assert_eq!(asked.sql(marked).await, left);
    });
}
