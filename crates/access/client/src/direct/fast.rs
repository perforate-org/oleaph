//! Writes on the fast path (CURP): one round trip where a write takes
//! two.
//!
//! The client sends a write to the leader of its shard and, at once, to
//! every replica as a witness. It is done once the leader answers that it
//! appended the write, durably, in a term, and enough of the voters the
//! leader names, a superquorum with the leader among them, answer that
//! they recorded it in that term: any quorum that elects a new leader
//! then holds enough records for it to take the write back. With too few,
//! the client asks the leader again, with the same id, to answer once it
//! applied the write, which it applies once however often it comes.

use std::collections::{BTreeMap, BTreeSet};

use futures_util::StreamExt as _;
use futures_util::future::Either;
use futures_util::stream::FuturesUnordered;
use oleaph_consensus::{NodeId, Wait, Witnessed};
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::{Outcome, WriteBatch};

use crate::remote::{Call, Reply, Request};
use crate::shards::{Ended, Shards, Witnesses};

/// What became of a write on the fast path, as far as the client heard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Sent {
    /// It is done: it applies, as the leader's state told.
    Done,
    /// The leader applied it, which did this.
    Applied(Outcome),
    /// The shard does not hold its keys: it split. The leader applied
    /// it, which changed nothing.
    Misrouted(Box<Shard>),
    /// Too few recorded it, or the leader did not say: it may or may not
    /// apply.
    Unsure,
}

/// A write on the fast path under way, which tells the shards how it
/// ended once it is dropped: it is given up on unless it applied, as when
/// the caller drops it.
pub(super) struct Finishing<'a, S: Shards> {
    shards: &'a S,
    shard: ShardId,
    write: Witnesses,
    end: Ended,
}

impl<'a, S: Shards> Finishing<'a, S> {
    /// `write`, on its way to `shard`, one of `shards`.
    pub(super) const fn new(shards: &'a S, shard: ShardId, write: Witnesses) -> Self {
        Self {
            shards,
            shard,
            write,
            end: Ended::GaveUp,
        }
    }

    /// Sends it, of `batch`, to the shard's leader and, as a witness, to
    /// each of its replicas, and counts what they answer.
    pub(super) async fn send(&self, batch: &WriteBatch) -> Sent {
        let (shards, shard, write) = (self.shards, self.shard, &self.write);
        let id = write.id();
        let accept = Call::Accept {
            id,
            given_up: write.given_up().clone(),
            batch: batch.clone(),
            wait: Wait::Appended,
        };
        let mut heard = FuturesUnordered::new();
        heard.push(Either::Left(async move {
            Heard::Leader(shards.call(shard, accept).await)
        }));
        for &node in write.replicas() {
            let witness = Call::Witness {
                id,
                batch: batch.clone(),
            };
            heard.push(Either::Right(async move {
                Heard::Witness(
                    node,
                    shards.ask_one(node, Request::Shard(shard, witness)).await,
                )
            }));
        }
        let mut count = Count::default();
        while let Some(one) = heard.next().await {
            match one {
                Heard::Leader(Some(Reply::Appended {
                    term,
                    voters,
                    needed,
                    ..
                })) => {
                    count.appended = Some(Appended {
                        term,
                        voters,
                        needed,
                    });
                }
                Heard::Leader(Some(reply)) => return settled(reply),
                Heard::Leader(None) => return Sent::Unsure,
                Heard::Witness(node, Some(Reply::Witnessed(Witnessed::Recorded(term)))) => {
                    let _earlier = count.records.insert(node, term);
                }
                Heard::Witness(..) => {}
            }
            if count.done() {
                return Sent::Done;
            }
        }
        Sent::Unsure
    }

    /// Asks the shard's leader to append it, of `batch`, again, and to
    /// answer once it applied it.
    pub(super) async fn settle(&self, batch: &WriteBatch) -> Sent {
        let (shards, shard, write) = (self.shards, self.shard, &self.write);
        let call = Call::Accept {
            id: write.id(),
            given_up: write.given_up().clone(),
            batch: batch.clone(),
            wait: Wait::Applied,
        };
        shards.call(shard, call).await.map_or(Sent::Unsure, settled)
    }

    /// Tells the shards that it applied.
    pub(super) fn applied(mut self) {
        self.end = Ended::Applied;
    }
}

impl<S: Shards> Drop for Finishing<'_, S> {
    fn drop(&mut self) {
        self.shards.finished(&self.write, self.end);
    }
}

/// What one replica answered.
enum Heard {
    /// The leader, if one answered.
    Leader(Option<Reply>),
    /// The replica on this node, as a witness, if it answered.
    Witness(NodeId, Option<Reply>),
}

/// The leader's answer that it appended the write.
#[derive(Debug)]
struct Appended {
    /// Its term, which the records must be of.
    term: u64,
    /// Its voters, whose records count.
    voters: BTreeSet<NodeId>,
    /// How many records, its own among them, make the write done.
    needed: usize,
}

/// The answers counted so far.
#[derive(Debug, Default)]
struct Count {
    /// What the leader answered, once it appended the write.
    appended: Option<Appended>,
    /// The term each witness recorded it in.
    records: BTreeMap<NodeId, u64>,
}

impl Count {
    /// Whether the write is done: the leader appended it, and with the
    /// leader's own record as many of its voters as it needs, a
    /// superquorum, recorded it in its term.
    fn done(&self) -> bool {
        let Some(appended) = &self.appended else {
            return false;
        };
        let recorded = self
            .records
            .iter()
            .filter(|&(node, term)| appended.voters.contains(node) && *term == appended.term)
            .count();
        recorded.saturating_add(1) >= appended.needed
    }
}

/// What the leader's `reply`, other than that it appended the write,
/// tells of it.
fn settled(reply: Reply) -> Sent {
    match reply {
        Reply::Applied(outcome) => Sent::Applied(outcome),
        Reply::Misrouted(shard) => Sent::Misrouted(Box::new(shard)),
        // Dropped for a new leader, or refused: it may still apply.
        Reply::Map { .. }
        | Reply::Begun { .. }
        | Reply::Value(_)
        | Reply::Values(..)
        | Reply::Entries(_)
        | Reply::Ranked(_)
        | Reply::Indexed(_)
        | Reply::Slice(_)
        | Reply::Graph(_)
        | Reply::AsOf(_)
        | Reply::Moved(_)
        | Reply::History(_)
        | Reply::Beside(..)
        | Reply::Fate(_)
        | Reply::Locked(_)
        | Reply::Unsettled(_)
        | Reply::Found(..)
        | Reply::Worded(_)
        | Reply::Judged(_)
        | Reply::Routed(_)
        | Reply::Procedures(_)
        | Reply::Face(..)
        | Reply::Editions(..)
        | Reply::Rollout(_)
        | Reply::Told(_)
        | Reply::Readiness(_)
        | Reply::Parted(_)
        | Reply::Noted(_)
        | Reply::Ran(_)
        | Reply::Rehearsed(_)
        | Reply::Held(_)
        | Reply::Shares(_)
        | Reply::Proof(_)
        | Reply::NotLeader(_)
        | Reply::Discarded(_)
        | Reply::Refused(_)
        | Reply::NoReplica
        | Reply::TooLarge
        | Reply::Failed(_)
        | Reply::Status(_)
        | Reply::Statuses(_)
        | Reply::Certified(_)
        | Reply::Uncertified
        | Reply::Listed(_)
        | Reply::Successions(_)
        | Reply::Reshaped(_)
        | Reply::Parcel(_)
        | Reply::Digests(_)
        | Reply::Appended { .. }
        | Reply::Witnessed(_) => Sent::Unsure,
    }
}

#[cfg(test)]
mod tests {
    //! Counting the answers to a write on the fast path.

    use std::collections::BTreeSet;

    use oleaph_consensus::NodeId;

    use super::{Appended, Count};

    fn nodes(ids: &[u64]) -> BTreeSet<NodeId> {
        ids.iter().copied().map(NodeId::new).collect()
    }

    /// A count of a write the leader appended in term 2 among `voters`, all of
    /// whose records it needs of three and four of five, which each of
    /// `records` recorded in its term.
    fn count(voters: &[u64], records: &[(u64, u64)]) -> Count {
        Count {
            appended: Some(Appended {
                term: 2,
                needed: if voters.len() == 5 { 4 } else { voters.len() },
                voters: nodes(voters),
            }),
            records: records
                .iter()
                .map(|&(node, term)| (NodeId::new(node), term))
                .collect(),
        }
    }

    #[test]
    fn a_write_is_done_once_a_superquorum_recorded_it_in_the_leaders_term() {
        assert!(
            count(&[1, 2, 3], &[(2, 2), (3, 2)]).done(),
            "three of three, the leader's own among them"
        );
        assert!(
            !count(&[1, 2, 3], &[(2, 2)]).done(),
            "two of three are too few"
        );
        assert!(
            !count(&[1, 2, 3], &[(2, 2), (3, 1)]).done(),
            "a record of another term does not count"
        );
        assert!(
            !count(&[1, 2, 3], &[(2, 2), (4, 2)]).done(),
            "nor one of a node that does not vote"
        );
        assert!(
            count(&[1, 2, 3, 4, 5], &[(2, 2), (3, 2), (4, 2)]).done(),
            "four of five"
        );
        assert!(
            !count(&[1, 2, 3, 4, 5], &[(2, 2), (3, 2)]).done(),
            "three of five are too few"
        );
    }

    #[test]
    fn a_write_the_leader_did_not_append_is_not_done() {
        let records = [(2, 2), (3, 2)].map(|(node, term)| (NodeId::new(node), term));
        let unappended = Count {
            appended: None,
            records: records.into_iter().collect(),
        };
        assert!(!unappended.done(), "every witness, but no leader");
    }
}
