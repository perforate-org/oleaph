//! What a node counts of the queries that it is asked.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use oleaph_client::Snapshot;
use oleaph_gql::Parsed;
use oleaph_logs::{Limits, Logs, Owner, Place, Query};
use oleaph_query::{Known, Queries, Text, Transaction};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_statements::Statements;
use openraft_rt_sim::SimRuntime;

use crate::graph::{HERE, cluster};

/// How often each statement was asked of the space, and failed.
pub(crate) fn counted(statements: &Statements) -> BTreeMap<String, (u64, u64)> {
    let ever = UNIX_EPOCH..=UNIX_EPOCH + Duration::from_secs(u64::from(u32::MAX));
    let asked = statements.asked(HERE.get().into(), ever).unwrap();
    let counts = asked.into_iter().map(|(statement, summary)| {
        let counts = (summary.count(), summary.failed());
        (statement.text().to_owned(), counts)
    });
    counts.collect()
}

/// The statements that were slow or failed, and why.
fn told(logs: &Logs) -> BTreeSet<String> {
    let of_space = Owner::database(Place::Space(HERE.get().into()));
    let found = logs.find(&of_space, &Query::last(99)).unwrap();
    let failed = found.entries().iter().map(ToString::to_string);
    let failed = failed.filter_map(|said| {
        let (of, why) = said.split_once(" failed ")?;
        let (_, why) = why.split_once("failed ")?;
        Some(format!("{of}: {}", why.trim_end()))
    });
    failed.collect()
}

#[test]
fn a_query_is_counted_once_however_it_is_asked() {
    SimRuntime::with_seed(91).block_on(async {
        let cluster = cluster(91).await;
        let dir = tempfile::tempdir().unwrap();
        let logs = Arc::new(Logs::open(dir.path().join("logs"), Limits::default()).unwrap());
        let statements = Arc::new(Statements::open(dir.path(), &logs).unwrap());
        let known = Arc::new(Known::counting(Arc::clone(&statements)));
        let queries = Queries::knowing(&cluster, known);
        let none = BTreeMap::new();
        let [look, change, wrong] = [
            "MATCH (n) RETURN n.age AS age",
            "INSERT (:Person)",
            "MATCH (n) RETURN m.age AS age",
        ]
        .map(Text::gql);
        let mut expected = BTreeMap::new();
        let mut and = |of: &Text, failed: bool| {
            let (count, failures): &mut (u64, u64) =
                expected.entry(of.as_str().to_owned()).or_default();
            *count += 1;
            *failures += u64::from(failed);
            assert_eq!(counted(&statements), expected, "{of:?}");
        };
        for (text, failed) in [(&change, false), (&look, false), (&wrong, true)] {
            let asked = queries.ask(HERE, text.clone(), &none).await;
            assert_eq!(asked.is_err(), failed, "{asked:?}");
            and(text, failed);
            let all = queries.all(HERE, &[(text.clone(), &none)]).await;
            assert_eq!(all.is_err(), failed, "{all:?}");
            and(text, failed);
        }
        let then = Snapshot::now(&cluster, HERE).moment();
        for (text, failed) in [(&change, true), (&look, false)] {
            let read = queries.read(HERE, text.clone(), &none).await;
            assert_eq!(read.is_err(), failed, "{read:?}");
            and(text, failed);
            let was = queries.read_at((HERE, then), text.clone(), &none).await;
            assert_eq!(was.is_err(), failed, "{was:?}");
            and(text, failed);
        }
        let mut within = Transaction::new(&queries, HERE);
        for (text, failed) in [(&look, false), (&wrong, true)] {
            assert_eq!(within.ask(text.clone(), &none).await.is_err(), failed);
            and(text, failed);
        }
        // One that names what it does not have is misspelt: only who asked it is told.
        let why = ["gql INSERT (:Person): 0A000 feature_not_supported"];
        assert_eq!(told(&logs), why.map(str::to_owned).into());
    });
}

#[test]
fn a_statement_that_fits_no_table_is_counted_before_it_is_asked() {
    SimRuntime::with_seed(92).block_on(async {
        let cluster = cluster(92).await;
        let dir = tempfile::tempdir().unwrap();
        let logs = Arc::new(Logs::open(dir.path().join("logs"), Limits::default()).unwrap());
        let statements = Arc::new(Statements::open(dir.path(), &logs).unwrap());
        let known = Arc::new(Known::counting(Arc::clone(&statements)));
        let queries = Queries::knowing(&cluster, known);
        let table = Text::sql("CREATE TABLE t (k INT)");
        let _made = queries.ask(HERE, table, &BTreeMap::new()).await.unwrap();
        let [fits, wrong] = ["SELECT k FROM t", "SELECT nosuch FROM t"]
            .map(|text| Parsed::of(&Text::sql(text)).unwrap());
        assert!(queries.shape(HERE, &fits).await.is_ok());
        assert!(queries.shape(HERE, &wrong).await.is_err());
        let mut within = Transaction::new(&queries, HERE);
        let own = Text::sql("CREATE TABLE u (k INT)");
        for one in 1..3 {
            assert!(within.shape(&fits).await.is_ok());
            assert!(within.shape(&wrong).await.is_err());
            let counts = counted(&statements);
            assert_eq!(counts.get("SELECT k FROM t"), None, "it was not asked");
            assert_eq!(counts["SELECT nosuch FROM t"], (one + 1, one + 1));
            // From then on it goes by what it declared itself.
            let _own = within.ask(own.clone(), &BTreeMap::new()).await;
        }
        let why = "sql SELECT nosuch FROM t: 42703 undefined_column";
        assert!(told(&logs).contains(why), "{:?}", told(&logs));
    });
}
