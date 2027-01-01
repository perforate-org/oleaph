//! What a client follows, kept up to date by what does so for a server.

use std::time::Duration;

use futures_util::FutureExt as _;
use hyper::StatusCode;
use oleaph_client::{Reply, Shards};
use oleaph_meta::Assurance;
use oleaph_query::Known;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{Call, Deadline, Reads, TxnId};
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::super::reader::Live;
use super::{Echo, client, lines, say};
use crate::asked::rates::Tab;
use crate::socket::live::asks::Ask;

/// Shards that nobody answers for, whose clock goes on while someone waits.
#[derive(Debug, Default)]
struct Silent(Mutex<Duration>);

impl Shards for Silent {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        Some(ShardId::FIRST)
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    async fn call(&self, _shard: ShardId, _call: oleaph_client::Call) -> Option<Reply> {
        None
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(1).after(*self.0.lock())
    }

    async fn pause(&self, length: Duration) {
        tokio::time::advance(length).await;
        let mut passed = self.0.lock();
        *passed = passed.saturating_add(length);
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }
}

fn live() -> Live {
    Live::of(Silent::default(), Known::nothing, |_, _| Reads::Agreed).unwrap()
}

/// A message to follow a query that no database has an answer to.
fn wrong(query: &str) -> Value {
    let body = json!({ "query": query }).to_string();
    json!({"follow": "a", "method": "POST", "path": "/open/_gql", "body": body})
}

/// The question that it is.
async fn asked(query: &str) -> Ask {
    let (mut following, script) = client(&std::sync::Arc::new(Echo::default()), &[]);
    assert!(say(&mut following, wrong(query)).await.is_empty());
    super::asked(&script.acts())
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_is_the_same_is_told_once() {
    let live = live();
    let mut session = live.session();
    session.follow("a".to_owned(), asked("MATCH").await);
    assert!(session.answer(&"a".to_owned()).is_none());
    let first = session.next().await;
    assert_eq!(first.changed, ["a"]);
    let told = session.answer(&"a".to_owned()).expect("an answer");
    let said = lines(&[told.line("a")]).remove(0);
    let status = StatusCode::BAD_REQUEST.as_u16();
    assert_eq!(
        (&said["name"], &said["status"]),
        (&json!("a"), &json!(status))
    );

    // It is asked again after a minute.
    let mut last = first.moment;
    while last.since(first.moment) < Duration::from_secs(150) {
        let news = session.next().await;
        assert!(news.changed.is_empty(), "the same at {last}");
        last = news.moment;
    }
    session.exchange(&"a".to_owned(), asked("RETURN (").await);
    assert_eq!(session.next().await.changed, ["a"], "another answer");
    session.leave(&"a".to_owned());
    assert!(session.answer(&"a".to_owned()).is_none());
}

#[tokio::test(start_paused = true)]
async fn it_listens_for_as_long_as_it_is_polled() {
    let live = live();
    assert!(live.listen().now_or_never().is_none());
    assert_eq!(format!("{live:?}"), "Live { .. }");
}

#[tokio::test(start_paused = true)]
async fn what_a_call_read_shows_what_it_rests_on() {
    let call = Call::app(
        "site".parse().unwrap(),
        b"a".to_vec(),
        Vec::new(),
        Vec::new(),
    );
    let tab = Tab::default();
    let live = live();
    let (_called, remains) = live.watcher().run((SpaceId::DEFAULT, call), &tab).await;
    let shown = format!("{:?}", remains.expect("it read nothing that changes"));
    assert!(shown.starts_with("Resting(Rest {"), "{shown}");
}
