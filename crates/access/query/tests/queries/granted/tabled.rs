//! Who may do what to the rows of tables, as SQL grants and revokes it.

use std::collections::BTreeMap;

use oleaph_client::Error::Contended;
use oleaph_query::{Answer, Broken, Fault, Queries, Text, Transaction, Unanswered, Value};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_sim::Cluster;
use openraft_rt_sim::SimRuntime;

use super::someone;
use crate::graph::{HERE, cluster};

async fn sql(queries: &Queries<'_, Cluster>, text: &str) -> Result<Answer, Unanswered> {
    queries.ask(HERE, Text::sql(text), &BTreeMap::new()).await
}

async fn all(queries: &Queries<'_, Cluster>, texts: &[&str]) {
    for text in texts {
        let told = sql(queries, text).await;
        assert!(told.is_ok(), "{text}: {told:?}");
    }
}

/// The titles of the posts that `queries` sees.
async fn titles(queries: &Queries<'_, Cluster>) -> Vec<String> {
    let text = "SELECT title FROM post ORDER BY title";
    let told = sql(queries, text).await.unwrap();
    let title = |row: &Vec<Value>| {
        let Value::Text(title) = &row[0] else {
            panic!("a title: {row:?}");
        };
        title.clone()
    };
    told.rows().iter().map(title).collect()
}

const fn is_forbidden(told: &Result<Answer, Unanswered>) -> bool {
    matches!(
        told,
        Err(Unanswered::Broken(Broken::Fault(Fault::Forbidden(_))))
    )
}

/// Two posts of the first and the second of all people, of which that of the
/// second is public.
async fn posts(trusted: &Queries<'_, Cluster>) {
    let [ada, bob] = [1, 2].map(someone);
    let rows = format!("INSERT INTO post VALUES (1, 'a', '{ada}', FALSE), (2, 'b', '{bob}', TRUE)");
    let table = "CREATE TABLE post (id INTEGER PRIMARY KEY, title TEXT, owner TEXT, \
                 public BOOLEAN)";
    all(trusted, &[table, &rows]).await;
}

#[test]
fn everyone_has_the_rows_that_a_condition_says() {
    SimRuntime::with_seed(171).block_on(async {
        let cluster = cluster(171).await;
        let trusted = Queries::new(&cluster);
        posts(&trusted).await;
        let [mine, theirs, public] =
            [Some(1), Some(2), None].map(|who| Queries::new(&cluster).by(who.map(someone)));
        assert_eq!(titles(&public).await, ["a", "b"], "nobody ever said");

        let own = "WHERE owner = current_user TO PUBLIC";
        for grant in [
            "GRANT SELECT ON post WHERE public OR owner = current_user TO PUBLIC",
            &format!("GRANT INSERT, UPDATE (title), DELETE ON post {own}"),
        ] {
            all(&trusted, &[grant]).await;
        }
        assert_eq!(titles(&mine).await, ["a", "b"]);
        assert_eq!(titles(&theirs).await, ["b"]);
        assert_eq!(titles(&public).await, ["b"]);

        // The key is of rows that one does not see, and whether it is taken
        // would tell of them.
        let made = format!("INSERT INTO post VALUES (3, 'c', '{}', FALSE)", someone(1));
        assert!(sql(&mine, &made).await.is_err());
        all(&trusted, &["GRANT SELECT (id) ON post TO PUBLIC"]).await;
        all(&mine, &[&made, "UPDATE post SET title = 'd' WHERE id = 1"]).await;
        for refused in [
            "INSERT INTO post VALUES (4, 'e', 'someone', FALSE)",
            "UPDATE post SET title = 'e' WHERE id = 2",
            "UPDATE post SET public = TRUE WHERE id = 1",
            "DELETE FROM post WHERE id = 2",
        ] {
            let told = sql(&mine, refused).await;
            assert!(is_forbidden(&told), "{refused}: {told:?}");
        }
        assert_eq!(titles(&trusted).await, ["b", "c", "d"]);
        all(&mine, &["DELETE FROM post WHERE id = 3"]).await;
        assert_eq!(titles(&trusted).await, ["b", "d"]);
        let grants = sql(&mine, "GRANT DELETE ON post TO PUBLIC").await;
        assert!(matches!(grants, Err(Unanswered::Denied(_))), "{grants:?}");
    });
}

//= docs/queries.md#granting-in-sql
//# `REVOKE` takes back everything that it covers
#[test]
fn what_is_revoked_is_all_that_it_covers() {
    SimRuntime::with_seed(172).block_on(async {
        let cluster = cluster(172).await;
        let trusted = Queries::new(&cluster);
        posts(&trusted).await;
        let public = Queries::new(&cluster).by(None);
        let mine = Queries::new(&cluster).by(Some(someone(1)));
        all(
            &trusted,
            &[
                "GRANT SELECT (id, title) ON post TO PUBLIC",
                "GRANT SELECT ON post WHERE public TO PUBLIC",
                &format!("GRANT SELECT (title) ON post TO \"{}\"", someone(1)),
                "REVOKE SELECT (id) ON post FROM PUBLIC",
                // It is as well where nobody has it.
                "REVOKE DELETE ON post FROM PUBLIC",
            ],
        )
        .await;
        assert_eq!(titles(&public).await, ["a", "b"]);
        all(&trusted, &["REVOKE SELECT ON post FROM PUBLIC"]).await;
        assert!(titles(&public).await.is_empty(), "nothing is left of it");
        assert_eq!(titles(&mine).await, ["a", "b"], "it is their own");

        let mut graph = "GRANT MATCH ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC";
        let none = BTreeMap::new();
        for more in [graph, "GRANT READ ON GRAPH CURRENT_GRAPH NODES * TO PUBLIC"] {
            graph = more;
            let _all = trusted.gql(HERE, graph, &none).await.unwrap();
        }
        // What is of all nodes is not taken back with one of their tables.
        all(&trusted, &["REVOKE SELECT ON post FROM PUBLIC"]).await;
        assert_eq!(titles(&public).await, ["a", "b"]);
        let every = "REVOKE ALL ON ALL TABLES IN SCHEMA public FROM PUBLIC";
        all(&trusted, &[every]).await;
        assert!(titles(&public).await.is_empty());
    });
}

//= docs/queries.md#granting-in-sql
//# `GRANT` and `REVOKE`, in either language, can be part of a transaction.
#[test]
fn a_transaction_grants_with_all_else_that_it_does() {
    SimRuntime::with_seed(173).block_on(async {
        let cluster = cluster(173).await;
        let trusted = Queries::new(&cluster);
        posts(&trusted).await;
        let public = Queries::new(&cluster).by(None);
        let none = BTreeMap::new();
        let grant = Text::sql("GRANT SELECT ON post TO PUBLIC");
        let revoke = Text::sql("REVOKE SELECT ON post FROM PUBLIC");
        let more = Text::sql("INSERT INTO post VALUES (3, 'c', 'someone', FALSE)");

        // One that goes back does not grant what it did since.
        let mut undone = Transaction::new(&trusted, HERE);
        let _granted = undone.ask(grant.clone(), &none).await.unwrap();
        let saved = undone.save();
        let _revoked = undone.ask(revoke.clone(), &none).await.unwrap();
        undone.back(saved);
        undone.commit().await.unwrap();
        assert_eq!(titles(&public).await, ["a", "b"]);

        // One that is let go of leaves nothing.
        let mut dropped = Transaction::new(&trusted, HERE);
        let _dropped = dropped.ask(revoke.clone(), &none).await.unwrap();
        drop(dropped);
        assert_eq!(titles(&public).await, ["a", "b"]);

        let mut closed = Transaction::new(&trusted, HERE);
        for text in [grant.clone(), revoke, more] {
            let _done = closed.ask(text, &none).await.unwrap();
        }
        assert_eq!(titles(&public).await, ["a", "b"], "it is not made yet");
        closed.commit().await.unwrap();
        assert!(titles(&public).await.is_empty());
        assert_eq!(titles(&trusted).await, ["a", "b", "c"]);

        // Of two at once, one goes by what the other did.
        let mut first = Transaction::new(&trusted, HERE);
        let mut second = Transaction::new(&trusted, HERE);
        let _first = first.ask(grant.clone(), &none).await.unwrap();
        let other = Text::sql("GRANT DELETE ON post TO PUBLIC");
        let _second = second.ask(other, &none).await.unwrap();
        first.commit().await.unwrap();
        let told = second.commit().await;
        let is_contended = matches!(told, Err(Unanswered::Broken(Broken::Unread(Contended))));
        assert!(is_contended, "{told:?}");
        assert_eq!(titles(&public).await, ["a", "b", "c"]);
        let kept = sql(&public, "DELETE FROM post").await;
        assert!(matches!(kept, Err(Unanswered::Denied(_))), "{kept:?}");
    });
}
