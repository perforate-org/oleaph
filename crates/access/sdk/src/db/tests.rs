use futures_util::FutureExt as _;
use oleaph_client::{Answered, Call, Hit, Quality, Reply, Routed, Shards};
use oleaph_meta::Assurance;
use oleaph_shard::{NamespaceId, Shard, ShardId};
use oleaph_storage::{Deadline, TxnId};

use super::Db;

/// One shard of the default namespace, whose leader routes no question
/// and finds one passage of what it is asked, scored by how many hits it
/// was asked for, and a judge that scores each passage 7.
struct Found;

impl Shards for Found {
    fn locate(&self, _namespace: NamespaceId, _key: &[u8]) -> Option<ShardId> {
        Some(ShardId::FIRST)
    }

    fn assurance(&self, _namespace: NamespaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        Vec::new()
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the database makes no other call of it"
    )]
    async fn call(&self, _shard: ShardId, call: Call) -> Option<Reply> {
        let search = match call {
            Call::Search(search) => search,
            Call::Route(_) => return Some(Reply::Routed(Routed::Abstained)),
            _ => return None,
        };
        let hit = Hit::new(
            b"tea".to_vec(),
            0,
            // What it was asked.
            search.query().to_owned(),
            u64::from(search.most()),
        );
        Some(Reply::Found(
            Shard::whole(NamespaceId::DEFAULT, ShardId::FIRST),
            vec![hit],
        ))
    }

    fn now(&self) -> Deadline {
        Deadline::new(0)
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(1)
    }

    async fn judge(&self, judging: &oleaph_client::Judging) -> Option<Vec<oleaph_client::Placed>> {
        (0..judging.passages().len())
            .map(|place| Some(oleaph_client::Placed::new(u16::try_from(place).ok()?, 7)))
            .collect()
    }
}

#[test]
fn a_search_finds_what_the_shards_found() {
    let found = Db::new(&Found)
        .search(NamespaceId::DEFAULT, "green tea", 3, Quality::Fast)
        .now_or_never()
        .unwrap()
        .unwrap();
    assert_eq!(
        found,
        vec![Hit::new(b"tea".to_vec(), 0, "green tea".to_owned(), 3)],
        "the query and the limit asked for"
    );
}

#[test]
fn a_question_is_answered_with_what_a_search_found() {
    let answered = Db::new(&Found)
        .ask(NamespaceId::DEFAULT, "green tea", Quality::Judged)
        .now_or_never()
        .unwrap()
        .unwrap();
    assert_eq!(
        answered,
        Answered::Passages(vec![Hit::new(
            b"tea".to_vec(),
            0,
            "green tea".to_owned(),
            7
        )]),
        "the passages a search of the question found, as the judge scored them"
    );
}
