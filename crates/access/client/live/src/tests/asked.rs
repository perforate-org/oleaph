//! What a question learns of the shards that it reads: what whoever keeps its
//! answer knows of them.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use oleaph_client::{Call, Reply, Request, Shards};
use oleaph_consensus::NodeId;
use oleaph_meta::Assurance;
use oleaph_meta::keepers::Layouts;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{
    Abort, Allowance, AppName, Deadline, Digest, Editions, Pauses, Searchable, Settling, TxnId,
};

use crate::{Found, Keeper, Listening, Session, Source, Unfound};

/// Shards of which everything is known, and nobody answers.
#[derive(Debug, Default)]
struct Known {
    layouts: Arc<Layouts>,
}

fn whole() -> Shard {
    Shard::whole(SpaceId::DEFAULT, ShardId::new(3))
}

impl Shards for Known {
    fn locate(&self, _space: SpaceId, _key: &[u8]) -> Option<ShardId> {
        Some(whole().id())
    }

    fn located(&self, _space: SpaceId, _key: &[u8]) -> Option<Shard> {
        Some(whole())
    }

    fn assurance(&self, _space: SpaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        vec![whole()]
    }

    async fn call(&self, _shard: ShardId, _call: Call) -> Option<Reply> {
        None
    }

    fn now(&self) -> Deadline {
        Deadline::from_millis(9)
    }

    async fn pause(&self, _length: Duration) {
        std::future::pending::<()>().await;
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(8)
    }

    fn holders(&self, _shard: ShardId) -> Option<BTreeSet<NodeId>> {
        Some([NodeId::new(4), NodeId::new(5)].into())
    }

    async fn ask_one(&self, _node: NodeId, _request: Request) -> Option<Reply> {
        Some(Reply::Failed("asked alone".to_owned()))
    }

    fn layouts(&self) -> Arc<Layouts> {
        Arc::clone(&self.layouts)
    }

    fn nodes(&self) -> BTreeSet<NodeId> {
        [NodeId::new(4), NodeId::new(5), NodeId::new(6)].into()
    }

    fn searchable(&self, _space: SpaceId) -> Option<Searchable> {
        Some(Searchable::Text)
    }

    fn installed(&self, _space: SpaceId, _app: &AppName) -> Option<(Editions, Allowance)> {
        Some((Editions::new(Digest::component(b"app")), Allowance::DEFAULT))
    }

    fn paused(&self, _space: SpaceId, _app: &AppName) -> Pauses {
        "/a@7".parse().unwrap()
    }

    fn settling(&self, _refused: Option<(Settling, &Abort)>) -> Settling {
        Settling::Apart
    }
}

/// Compares what it reads through with [`Known`].
struct Comparing;

impl Source<Known> for Comparing {
    type Ask = ();
    type Answer = ();

    async fn answer(&self, (): &(), shards: &Listening<'_, Known>) -> Result<Found<()>, Unfound> {
        let (known, space, app) = (Known::default(), SpaceId::DEFAULT, "app".parse().unwrap());
        let shard = whole().id();
        assert_eq!(shards.locate(space, b""), known.locate(space, b""));
        assert_eq!(shards.located(space, b""), known.located(space, b""));
        assert_eq!(shards.assurance(space), known.assurance(space));
        assert_eq!(shards.refresh().await, known.refresh().await);
        assert_eq!(
            shards.refresh_of(space).await,
            known.refresh_of(space).await
        );
        assert_eq!(shards.next_txn(), known.next_txn());
        assert_eq!(shards.holders(shard), known.holders(shard));
        let asking = || Request::Shard(shard, Call::Procedures);
        let asked = shards.ask_one(NodeId::new(4), asking()).await;
        assert_eq!(asked, known.ask_one(NodeId::new(4), asking()).await);
        assert_eq!(shards.nodes(), known.nodes());
        assert_eq!(shards.searchable(space), known.searchable(space));
        assert_eq!(shards.installed(space, &app), known.installed(space, &app));
        assert_eq!(shards.paused(space, &app), known.paused(space, &app));
        assert_eq!(shards.settling(None), known.settling(None));
        // The one that knows it, and the test.
        assert_eq!(Arc::strong_count(&shards.layouts()), 2, "its own");
        Ok(Found::new(()))
    }
}

#[test]
fn a_question_knows_of_the_shards_what_its_keeper_does() {
    let keeper = Arc::new(Keeper::new(Known::default(), Comparing, NonZeroUsize::MIN).unwrap());
    let mut session = Session::new(keeper);
    session.follow("a", ());
    let news = session.next().now_or_never();
    assert_eq!(news.expect("an answer").changed, ["a"]);
}
