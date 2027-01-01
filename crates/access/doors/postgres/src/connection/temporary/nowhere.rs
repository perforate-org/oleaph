//! The shards that the tables of one connection are on: none that hold anything.

use std::sync::atomic::{AtomicU64, Ordering};

use oleaph_client::{Call, Look, Reply, Shards, Sight, Swept};
use oleaph_graph::Refusal;
use oleaph_meta::Assurance;
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_storage::{Deadline, TxnId, Version};

/// One shard that holds everything of any space, which is nothing: a transaction over
/// it finds what it made itself, and nothing else.
#[derive(Debug)]
pub(super) struct Nowhere;

/// The moment it always is there.
const NOW: Deadline = Deadline::from_millis(1);

/// How many ids were drawn.
static DRAWN: AtomicU64 = AtomicU64::new(0);

impl Nowhere {
    /// What `look` finds.
    fn sight(look: &Look) -> Option<Sight> {
        Some(match look {
            Look::Vertex(read) => Sight::Vertex(Err(Refusal::Unheld(read.vgp()))),
            Look::Vertices(_) | Look::Tied(_) => Sight::Vertices(Vec::new()),
            Look::Count(_) => Sight::Count(0),
            Look::Value(_) => Sight::Value(None),
            Look::Lifetime(_) => Sight::Lifetime(None),
            Look::Sweep(_) => Sight::Swept(Swept::new(Vec::new(), None)),
            Look::Start(_) => Sight::Start {
                shard: Shard::whole(SpaceId::DEFAULT, ShardId::FIRST),
                at: Version::ZERO,
            },
            Look::Mind(_) => Sight::Minded(Version::ZERO),
            Look::Rows(_) | Look::Walk(_) | Look::Common(_) | _ => return None,
        })
    }
}

impl Shards for Nowhere {
    fn locate(&self, _: SpaceId, _: &[u8]) -> Option<ShardId> {
        Some(ShardId::FIRST)
    }

    fn assurance(&self, _: SpaceId) -> Option<Assurance> {
        Some(Assurance::Cft)
    }

    async fn refresh(&self) -> Vec<Shard> {
        vec![Shard::whole(SpaceId::DEFAULT, ShardId::FIRST)]
    }

    async fn call(&self, _: ShardId, call: Call) -> Option<Reply> {
        let Call::AsOf(asked) = call else {
            return None;
        };
        let sights = asked.looks().iter().map(Self::sight);
        sights.collect::<Option<_>>().map(Reply::AsOf)
    }

    fn now(&self) -> Deadline {
        NOW
    }

    fn next_txn(&self) -> TxnId {
        TxnId::new(DRAWN.fetch_add(1, Ordering::Relaxed).into())
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use oleaph_client::Shards as _;
    use oleaph_shard::{ShardId, SpaceId};
    use oleaph_storage::Deadline;

    use super::Nowhere;

    #[test]
    fn nothing_is_there_and_everything_would_be() {
        let nowhere = Nowhere;
        assert_ne!(nowhere.next_txn(), nowhere.next_txn());
        assert_eq!(nowhere.now(), Deadline::from_millis(1));
        assert_eq!(
            nowhere.locate(SpaceId::DEFAULT, b"any"),
            Some(ShardId::FIRST)
        );
        assert!(nowhere.assurance(SpaceId::DEFAULT).is_some());
        let shards = nowhere.refresh().now_or_never().unwrap();
        assert_eq!(shards.len(), 1);
    }
}
