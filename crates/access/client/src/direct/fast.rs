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
/// ended once it is dropped: that the client gave up on it, unless it
/// heard otherwise.
pub(super) struct Finishing<'a, S: Shards> {
    shards: &'a S,
    shard: ShardId,
    write: Witnesses,
    batch: &'a WriteBatch,
    end: Ended,
}

impl<'a, S: Shards> Finishing<'a, S> {
    /// `write` of `batch` on `shard`.
    pub(super) const fn new(
        shards: &'a S,
        shard: ShardId,
        write: Witnesses,
        batch: &'a WriteBatch,
    ) -> Self {
        Self {
            shards,
            shard,
            write,
            batch,
            end: Ended::GaveUp,
        }
    }

    /// Sends the write to its shard's leader and, as a witness, to
    /// each of its replicas, and counts what they answer.
    pub(super) async fn send(&self) -> Sent {
        let Self {
            shards,
            shard,
            ref write,
            batch,
            ..
        } = *self;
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

    /// Asks the shard's leader to append the write again, and to answer
    /// once it applied it.
    pub(super) async fn settle(&self) -> Sent {
        let call = Call::Accept {
            id: self.write.id(),
            given_up: self.write.given_up().clone(),
            batch: self.batch.clone(),
            wait: Wait::Applied,
        };
        self.shards
            .call(self.shard, call)
            .await
            .map_or(Sent::Unsure, settled)
    }

    /// Notes that the write applied.
    pub(super) const fn applied(&mut self) {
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
mod tests;
