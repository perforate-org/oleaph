//! What queries have others told of.

use std::collections::BTreeMap;

use oleaph_query::{Broken, Queries, Text, Transaction, Unanswered};
use oleaph_sim::Cluster;

use crate::declared::{Asked, over};
use crate::graph::HERE;

/// What others are told of once `text` in SQL is done.
async fn told(queries: &Queries<'_, Cluster>, text: &str) -> Vec<(String, String)> {
    let answer = queries.ask(HERE, Text::sql(text), &BTreeMap::new()).await;
    let answer = answer.unwrap_or_else(|error| panic!("{text}: {error}"));
    let notices = answer.notices().iter();
    notices
        .map(|notice| (notice.channel().to_owned(), notice.payload().to_owned()))
        .collect()
}

fn said(notices: &[(&str, &str)]) -> Vec<(String, String)> {
    let notices = notices.iter();
    notices
        .map(|(channel, payload)| ((*channel).to_owned(), (*payload).to_owned()))
        .collect()
}

#[test]
fn an_answer_says_what_others_are_told_of() {
    over(745, async |cluster| {
        let asked = Asked(cluster);
        asked
            .does("CREATE TABLE t (k INTEGER PRIMARY KEY, v TEXT)")
            .await;
        asked
            .does("INSERT INTO t VALUES (1, 'one'), (2, NULL)")
            .await;
        let queries = Queries::new(cluster).heeded();
        let all = told(&queries, "SELECT pg_notify('a', v) FROM t ORDER BY k").await;
        assert_eq!(all, said(&[("a", "one"), ("a", "")]));
        let added = "INSERT INTO t VALUES (3, 'x') RETURNING pg_notify(v, k::text)";
        assert_eq!(told(&queries, added).await, said(&[("x", "3")]));
        assert_eq!(told(&queries, "SELECT v FROM t").await, []);
    });
}

#[test]
fn nobody_is_told_where_nobody_sees_to_it() {
    over(747, async |cluster| {
        let asked = Asked(cluster);
        asked.does("CREATE TABLE t (k INTEGER PRIMARY KEY)").await;
        let add = "INSERT INTO t VALUES (1) RETURNING pg_notify('a', 'x')";
        asked.sql_fails(add, "nobody").await;
        let queries = Queries::new(cluster);
        let mut transaction = Transaction::new(&queries, HERE);
        let within = transaction.ask(Text::sql(add), &BTreeMap::new()).await;
        let unheard = matches!(within, Err(Unanswered::Broken(Broken::Unheard)));
        assert!(unheard, "{within:?}");
        drop(transaction);
        assert_eq!(asked.sql("SELECT k FROM t").await, Vec::<Vec<_>>::new());
    });
}
