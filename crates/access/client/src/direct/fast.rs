//! Writes on the fast path (CURP): one round trip where a write takes
//! two.
//!
//! The client sends a write to the leader of its shard and, at once, to
//! every replica as a witness. It is done once the leader answers that it
//! appended the write, durably, in a term, and enough of the voters the
//! leader names, a superquorum with the leader, answer that they recorded
//! it in that term, in the incarnation the leader names, as one that lost
//! its disk since lost the record: any quorum that elects a new leader then
//! holds enough records for it to take the write back. With too few,
//! the client asks the leader again, with the same id, to answer once it
//! applied the write, which it applies once however often it comes.

use std::collections::BTreeMap;

use futures_util::StreamExt as _;
use futures_util::future::Either;
use futures_util::stream::FuturesUnordered;
use oleaph_consensus::{GivenUp, NodeId, Wait, Witnessed};
use oleaph_shard::{Shard, ShardId};
use oleaph_storage::{Abort, Command, Outcome, WriteBatch};

use crate::across::resolve::clear;
use crate::remote::{Call, Reply, Request};
use crate::shards::{Ended, Error, Shards, Witnesses};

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

/// What became of a write on the fast path, once that is settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Settled {
    /// It applied.
    Applied,
    /// It changed nothing: the shard does not hold its keys.
    Elsewhere,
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
                    witnesses,
                    needed,
                    ..
                })) => {
                    count.appended = Some(Appended {
                        term,
                        witnesses,
                        needed,
                    });
                }
                Heard::Leader(Some(reply)) => return settled(reply),
                Heard::Leader(None) => return Sent::Unsure,
                Heard::Witness(
                    node,
                    Some(Reply::Witnessed(Witnessed::Recorded { term, incarnation })),
                ) => {
                    let _earlier = count.records.insert(node, Record { term, incarnation });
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
    /// The other voters whose records count, each in its incarnation.
    witnesses: BTreeMap<NodeId, u64>,
    /// How many of their records make the write done.
    needed: usize,
}

/// A witness's record of the write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Record {
    /// The term it made it in.
    term: u64,
    /// The incarnation it holds it in.
    incarnation: u64,
}

/// The answers counted so far.
#[derive(Debug, Default)]
struct Count {
    /// What the leader answered, once it appended the write.
    appended: Option<Appended>,
    /// What each witness recorded.
    records: BTreeMap<NodeId, Record>,
}

impl Count {
    /// Whether the write is done: the leader appended it, and as many of
    /// the voters it names as it needs, a superquorum with itself, hold a
    /// record of its term in the incarnation it names.
    fn done(&self) -> bool {
        let Some(appended) = &self.appended else {
            return false;
        };
        let recorded = appended
            .witnesses
            .iter()
            .filter(|&(node, &incarnation)| {
                let counts = Record {
                    term: appended.term,
                    incarnation,
                };
                self.records.get(node) == Some(&counts)
            })
            .count();
        recorded >= appended.needed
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
        | Reply::Stopped(_)
        | Reply::Grasped(_)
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

/// What the leader of `shard` replies to a proposal of `command`.
pub(super) async fn proposed(
    shards: &impl Shards,
    shard: ShardId,
    command: Command,
) -> Result<Reply, Error> {
    settle_given_up(shards, shard).await?;
    match shards.call(shard, Call::Propose(command)).await {
        // A new leader dropped it from the log: it may have applied
        // elsewhere, as may one that never answered.
        Some(Reply::Discarded(_)) | None => Err(Error::Uncertain),
        Some(reply) => Ok(reply),
    }
}

/// As [`Direct::refused`](super::Direct::refused).
pub(super) async fn refused(
    shards: &impl Shards,
    shard: ShardId,
    abort: Abort,
) -> Result<Error, Error> {
    match abort {
        Abort::Conflict { .. } | Abort::Unreadable(_) => Ok(Error::Contended),
        Abort::Crowded | Abort::Starting | Abort::Undrawn => Ok(Error::Refused(abort)),
        Abort::Locked { .. } | Abort::Held { .. } => {
            clear(shards, shard, &abort).await;
            Ok(Error::Refused(abort))
        }
        Abort::RolledBack(_) | Abort::Fenced(_) | Abort::Unlisted(_) | _ => {
            Err(Error::Refused(abort))
        }
    }
}

/// Before a write on `shard` that does not go on the fast path, has its
/// leader apply an empty write on the fast path that names the writes
/// the client gave up on, if any: none of them applies after.
///
/// # Errors
///
/// [`Error::Unanswered`] when the leader did not tell that it applied
/// it: the write that was to follow is not sent.
async fn settle_given_up(shards: &impl Shards, shard: ShardId) -> Result<(), Error> {
    let Some(write) = shards.fast(shard) else {
        return Ok(());
    };
    if write.given_up() == &GivenUp::default() {
        return Ok(());
    }
    let finishing = Finishing::new(shards, shard, write);
    match finishing.settle(&WriteBatch::new()).await {
        Sent::Done | Sent::Applied(Outcome::Committed(_)) => {
            finishing.applied();
            Ok(())
        }
        Sent::Applied(_) | Sent::Misrouted(_) | Sent::Unsure => Err(Error::Unanswered),
    }
}

#[cfg(test)]
mod tests {
    //! Counting the answers to a write on the fast path.

    use oleaph_consensus::NodeId;

    use super::{Appended, Count, Record};

    /// The incarnation the leader heard from each witness in.
    const HEARD: u64 = 7;

    /// A count of a write the leader appended in term 2, of which it needs the
    /// records of both of two `witnesses` and of three of four, and which each of
    /// `records` recorded in its term and incarnation.
    fn count(witnesses: &[u64], records: &[(u64, u64, u64)]) -> Count {
        Count {
            appended: Some(Appended {
                term: 2,
                needed: if witnesses.len() == 4 {
                    3
                } else {
                    witnesses.len()
                },
                witnesses: witnesses
                    .iter()
                    .map(|&node| (NodeId::new(node), HEARD))
                    .collect(),
            }),
            records: records
                .iter()
                .map(|&(node, term, incarnation)| (NodeId::new(node), Record { term, incarnation }))
                .collect(),
        }
    }

    #[test]
    fn a_write_is_done_once_a_superquorum_recorded_it_in_the_leaders_term() {
        assert!(
            count(&[2, 3], &[(2, 2, HEARD), (3, 2, HEARD)]).done(),
            "three of three with the leader"
        );
        assert!(
            !count(&[2, 3], &[(2, 2, HEARD)]).done(),
            "two of three are too few"
        );
        assert!(
            !count(&[2, 3], &[(2, 2, HEARD), (3, 1, HEARD)]).done(),
            "a record of another term does not count"
        );
        assert!(
            !count(&[2, 3], &[(2, 2, HEARD), (4, 2, HEARD)]).done(),
            "nor one of a node that the leader does not name"
        );
        assert!(
            count(
                &[2, 3, 4, 5],
                &[(2, 2, HEARD), (3, 2, HEARD), (4, 2, HEARD)]
            )
            .done(),
            "four of five"
        );
        assert!(
            !count(&[2, 3, 4, 5], &[(2, 2, HEARD), (3, 2, HEARD)]).done(),
            "three of five are too few"
        );
        assert!(count(&[], &[]).done(), "a leader that votes alone");
    }

    #[test]
    fn a_record_of_a_witness_that_lost_its_disk_since_does_not_count() {
        assert!(
            !count(&[2, 3], &[(2, 2, HEARD), (3, 2, HEARD - 1)]).done(),
            "it told of the record before the leader heard from it again"
        );
        assert!(
            !count(&[2, 3], &[(2, 2, HEARD), (3, 2, HEARD + 1)]).done(),
            "the leader does not know that it came back"
        );
    }

    #[test]
    fn a_write_the_leader_did_not_append_is_not_done() {
        let unappended = Count {
            appended: None,
            ..count(&[2, 3], &[(2, 2, HEARD), (3, 2, HEARD)])
        };
        assert!(!unappended.done(), "every witness, but no leader");
    }
}
