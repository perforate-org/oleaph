//! Seating the keepers of chunks ([`oleaph_meta::keepers`]).
//!
//! The node whose replica leads the meta shard says which keeper keeps which
//! piece of which chunk, and says so anew as keepers come, go, or fall
//! silent.
//!
//! It asks each keeper now and then whether it is there. One that has not
//! answered for [`SILENT`] has its seats given to others, if there are
//! enough for the code: its pieces are made again from the others'. It gets
//! seats again once it answers. A node that has just begun to lead waits as
//! long before it takes anyone to be silent.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use oleaph_consensus::{Duty, Replicated as _};
use oleaph_meta::Reported;
use oleaph_meta::keepers::{Keeper, Layouts};
use oleaph_net::{Quic, Steer, Store};
use oleaph_raft::NodeId;
use oleaph_shard::ShardId;

#[cfg(doc)]
use crate::chores::split;

/// How long a keeper may be silent before others take its seats: longer
/// than a restart, or a repair of the network, as its pieces are made and
/// sent anew.
pub const SILENT: Duration = Duration::from_secs(3_600);

/// When each keeper was last heard, counted from when the seating began.
#[derive(Debug, Default)]
struct Heard(BTreeMap<NodeId, Duration>);

impl Heard {
    /// The nodes of `keepers` silent at `now`, where those `answering`
    /// answer. One seen first is taken to have answered.
    fn silent(
        &mut self,
        keepers: &[Keeper],
        answering: &BTreeSet<NodeId>,
        now: Duration,
    ) -> BTreeSet<NodeId> {
        self.0 = keepers
            .iter()
            .map(|keeper| {
                let node = keeper.node();
                let before = self.0.get(&node).filter(|_| !answering.contains(&node));
                (node, before.copied().unwrap_or(now))
            })
            .collect();
        let silent = self.0.iter();
        silent
            .filter(|(_, heard)| now.saturating_sub(**heard) >= SILENT)
            .map(|(node, _)| *node)
            .collect()
    }
}

/// What a layout follows from: the keepers, those of them that are silent,
/// and the layout before.
type Given = (Vec<Keeper>, BTreeSet<NodeId>, u64);

/// The seating of a cluster's keepers, by the node that leads it.
#[derive(Debug)]
pub struct Seating {
    began: Instant,
    heard: Heard,
    /// What it found last that nothing was to change for.
    settled: Option<Given>,
}

impl Default for Seating {
    /// One that begins now.
    fn default() -> Self {
        Self {
            began: Instant::now(),
            heard: Heard::default(),
            settled: None,
        }
    }
}

impl Seating {
    /// Run every [`split::EVERY`].
    ///
    /// If the replica of the meta shard of the node `me` leads it, asks each
    /// keeper through `ask` whether it is there, and records the layout that
    /// follows, if it is another: whether it did.
    pub async fn next(&mut self, store: &Store, ask: &Quic, me: NodeId) -> Option<Reported> {
        let meta = store.inbox().replica(ShardId::META)?;
        if meta.duty() != Duty::Mine {
            *self = Self::default();
            return None;
        }
        let registry = oleaph_meta::registry(&meta).await.ok()?;
        let keepers: Vec<Keeper> = registry.keepers().cloned().collect();
        let peers = store.inbox().memberships().nodes();
        let answering = answering(&keepers, me, |node| {
            let peer = peers.get(&node);
            async move {
                match peer {
                    Some(peer) => ask.steer(node, peer, &Steer::Busy).await.is_ok(),
                    None => false,
                }
            }
        });
        let answering = answering.await;
        let silent = self
            .heard
            .silent(&keepers, &answering, self.began.elapsed());
        let layouts = registry.into_layouts();
        let given = (keepers, silent, layouts.version());
        if self.settled.as_ref() == Some(&given) {
            return None;
        }
        if let Some(next) = worked_out(layouts, given.clone()).await? {
            return oleaph_meta::seat(&meta, &next).await.ok();
        }
        self.settled = Some(given);
        None
    }
}

/// The nodes of `keepers` that are there: `me`, and those that `ask` finds
/// to answer.
async fn answering<Asked: Future<Output = bool>>(
    keepers: &[Keeper],
    me: NodeId,
    ask: impl Fn(NodeId) -> Asked,
) -> BTreeSet<NodeId> {
    let nodes = keepers.iter().map(Keeper::node);
    let asked = nodes.filter(|node| *node != me).map(|node| {
        let answers = ask(node);
        async move { answers.await.then_some(node) }
    });
    let answered = join_all(asked).await.into_iter().flatten();
    answered.chain([me]).collect()
}

/// What follows `layouts` for the keepers `given`, worked out off the
/// runtime's threads: `None` when it was not, and `Some(None)` when they are
/// as they should be.
async fn worked_out(layouts: Layouts, (keepers, silent, _): Given) -> Option<Option<Layouts>> {
    tokio::task::spawn_blocking(move || layouts.next(&keepers, &silent))
        .await
        .ok()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::time::Duration;

    use oleaph_meta::keepers::Keeper;
    use oleaph_raft::NodeId;

    use super::{Heard, SILENT, answering};

    #[tokio::test]
    async fn a_node_does_not_ask_itself_whether_it_is_there() {
        let [me, there, gone] = [1, 2, 3].map(NodeId::new);
        let keepers = [me, there, gone].map(|id| Keeper::new(id, "1".parse().unwrap(), None));
        let answer = |node| {
            assert_ne!(node, me);
            std::future::ready(node == there)
        };
        let answered = answering(&keepers, me, answer).await;
        assert_eq!(answered, BTreeSet::from([me, there]));
    }

    #[test]
    fn a_keeper_is_silent_once_it_did_not_answer_for_long() {
        let [one, two] = [1, 2].map(NodeId::new);
        let keepers = [one, two].map(|id| Keeper::new(id, "1".parse().unwrap(), None));
        let mut heard = Heard::default();
        let mut silent = |answering: &[NodeId], later| {
            let answering: BTreeSet<NodeId> = answering.iter().copied().collect();
            heard.silent(&keepers, &answering, later)
        };
        let second = Duration::from_secs(1);
        assert!(silent(&[], Duration::ZERO).is_empty(), "just seen");
        assert!(silent(&[one], SILENT.checked_sub(second).unwrap()).is_empty());
        assert_eq!(silent(&[], SILENT), BTreeSet::from([two]));
        assert!(silent(&[two], SILENT).is_empty(), "it is back");
    }
}
