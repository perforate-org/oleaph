//! What a node counts of the queries that it is asked.

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use futures_util::future::join_all;
use oleaph_client::Snapshot;
use oleaph_gql::Parsed;
use oleaph_logs::{Entry as LogEntry, Limits, Logs, Owner, Query, RequestId};
use oleaph_query::{Known, Queries, State, Text, Transaction};
use oleaph_raft::rt::AsyncRuntime as _;
use oleaph_statements::{Noted, Statements};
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
    let of_space = Owner::database(HERE.get().into());
    let found = logs.find(&of_space, &Query::last(99)).unwrap();
    let failed = found.entries().iter().map(ToString::to_string);
    let failed = failed.filter_map(|said| {
        let (of, why) = said.split_once(" failed ")?;
        let (_, why) = why.split_once("failed ")?;
        Some(format!("{of}: {}", why.trim_end()))
    });
    failed.collect()
}

/// Notes every statement that is asked.
pub(crate) struct Noting {
    logs: Arc<Logs>,
    statements: Arc<Statements>,
    _dir: tempfile::TempDir,
}

impl Noting {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let logs = Arc::new(Logs::open(dir.path().join("logs"), Limits::default()).unwrap());
        let statements = Statements::noting(Noted::Every, dir.path(), &logs).unwrap();
        Self {
            logs,
            statements: Arc::new(statements),
            _dir: dir,
        }
    }

    pub(crate) fn known(&self) -> Arc<Known> {
        Arc::new(Known::counting(Arc::clone(&self.statements)))
    }

    /// The newest one.
    fn newest(&self) -> LogEntry {
        let of_space = Owner::database(HERE.get().into());
        let found = self.logs.find(&of_space, &Query::last(1)).unwrap();
        found.entries()[0].clone()
    }

    /// What the newest one is told to have done.
    pub(crate) fn last(&self) -> String {
        let newest = self.newest();
        let effort = newest.effort().map(ToString::to_string);
        effort.unwrap_or_else(|| "nothing".to_owned())
    }
}

#[test]
fn a_client_that_is_not_let_in_is_told_of_with_the_reason() {
    let noting = Noting::new();
    let from = Ipv4Addr::LOCALHOST.into();
    let why = (State::Protocol, "it speaks no TLS");
    noting.known().turned_away(HERE, from, why);
    let said = "login 127.0.0.1: 08P01 protocol_violation: it speaks no TLS";
    assert_eq!(told(&noting.logs), [said.to_owned()].into());
}

//= docs/queries.md#see-each-one-that-is-slow-or-fails
//# A slow SQL or GQL statement tells how many rows, or nodes and edges, it read and by which
//# indexes.
#[test]
fn what_a_statement_read_is_told_however_it_is_asked() {
    SimRuntime::with_seed(94).block_on(async {
        let cluster = cluster(94).await;
        let noting = Noting::new();
        let queries = Queries::knowing(&cluster, noting.known());
        let none = BTreeMap::new();
        let ages = "CREATE INDEX ages FOR (n:Person) ON (n.age)";
        let made = [
            ages,
            "INSERT (:Person {age: 1}), (:Person {age: 2}), (:Person {age: 3})",
        ];
        for text in made {
            let _made = queries.gql(HERE, text, &none).await.unwrap();
        }
        let [all, two, change] = [
            "MATCH (n:Person) RETURN n.name AS name",
            "MATCH (n:Person) WHERE n.age >= 2 RETURN n.age AS age",
            "MATCH (n:Person) WHERE n.age = 3 SET n.name = 'c'",
        ]
        .map(Text::gql);
        let mut within = Transaction::new(&queries, HERE);
        let mut own = Transaction::new(&queries, HERE);
        let table = Text::sql("CREATE TABLE t (k INT)");
        let _own = own.ask(table, &none).await.unwrap();
        for (text, told) in [
            (&all, "3 rows without an index"),
            (&two, "2 rows by ages"),
            (&change, "1 row by ages"),
        ] {
            let _answer = queries.ask(HERE, text.clone(), &none).await.unwrap();
            assert_eq!(noting.last(), told, "asked {text:?}");
            let _answers = queries.all(HERE, &[(text.clone(), &none)]).await.unwrap();
            assert_eq!(noting.last(), told, "among others {text:?}");
            for transaction in [&mut within, &mut own] {
                let _inside = transaction.ask(text.clone(), &none).await.unwrap();
                assert_eq!(noting.last(), told, "within {text:?}");
            }
        }
    });
}

#[test]
fn an_edge_that_leads_to_a_vertex_counts_as_read() {
    SimRuntime::with_seed(96).block_on(async {
        let cluster = cluster(96).await;
        let noting = Noting::new();
        let queries = Queries::knowing(&cluster, noting.known());
        let none = BTreeMap::new();
        for text in [
            "INSERT (:Person {age: 1}), (:Person {age: 2}), (:Person {age: 3})",
            "MATCH (a:Person {age: 1}), (b:Person) WHERE b.age > 1 INSERT (a)-[:LIKES]->(b)",
        ] {
            let _made = queries.gql(HERE, text, &none).await.unwrap();
        }
        let liked = Text::gql("MATCH (a:Person)-[:LIKES]->(b) RETURN b.age AS age");
        let _answer = queries.ask(HERE, liked, &none).await.unwrap();
        assert_eq!(noting.last(), "5 rows without an index");
    });
}

#[test]
fn how_long_a_change_waited_for_others_is_told_if_it_ran_again() {
    SimRuntime::with_seed(98).block_on(async {
        let cluster = cluster(98).await;
        let noting = Noting::new();
        let queries = Queries::knowing(&cluster, noting.known());
        let none = BTreeMap::new();
        let ask = |text| queries.gql(HERE, text, &none);
        let waited = || !noting.newest().effort().unwrap().waited().is_zero();
        let _made = ask("INSERT (:Count {n: 0})").await.unwrap();
        let up = "MATCH (c:Count) SET c.n = c.n + 1";
        let _alone = ask(up).await.unwrap();
        assert!(!waited(), "nobody else changed it");
        for ended in join_all([ask(up), ask(up)]).await {
            let _changed = ended.unwrap();
        }
        assert!(waited(), "the last ran once more, after the other");
    });
}

#[test]
fn what_waits_for_locks_is_counted_only_if_it_gets_none() {
    SimRuntime::with_seed(99).block_on(async {
        let cluster = cluster(99).await;
        let noting = Noting::new();
        let queries = Queries::knowing(&cluster, noting.known());
        let text = Text::sql("SELECT pg_advisory_lock(1)");
        queries.locking(HERE, &text).done();
        assert_eq!(counted(&noting.statements), BTreeMap::new());
        queries.locking(HERE, &text).failed(State::Deadlock);
        let failed = told(&noting.logs);
        assert!(failed.iter().all(|why| why.contains("40P01")), "{failed:?}");
        assert_eq!(failed.len(), 1);
        drop(queries.locking(HERE, &text));
        let counts: Vec<_> = counted(&noting.statements).into_values().collect();
        assert_eq!(counts, [(2, 2)], "one that is dropped was given up");
    });
}

//= docs/queries.md#see-each-one-that-is-slow-or-fails
//# `oleaph logs @database --request <number>` finds what was noted of it.
#[test]
fn a_statement_has_the_number_of_the_request_that_asks_it() {
    SimRuntime::with_seed(95).block_on(async {
        let cluster = cluster(95).await;
        let noting = Noting::new();
        let number = RequestId::from_bytes([5; 16]);
        let queries = Queries::knowing(&cluster, noting.known());
        let queries = queries.by(None).numbered(Some(number));
        let look = Text::gql("MATCH (n) RETURN n.age AS age");
        let none = BTreeMap::new();
        let _answer = queries.ask(HERE, look.clone(), &none).await.unwrap();
        assert_eq!(noting.newest().request(), number);
        let mut within = Transaction::new(&queries, HERE);
        let _inside = within.ask(look, &none).await.unwrap();
        assert_eq!(noting.newest().request(), number, "within a transaction");
    });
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
