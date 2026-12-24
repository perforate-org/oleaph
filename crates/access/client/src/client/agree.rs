//! What a client believes of a Byzantine fault tolerant shard: only what
//! enough of its committee say alike.
//!
//! A committee of `n` members tolerates `f = (n - 1) / 3` that lie. A
//! reply that `f + 1` members give alike comes from at least one honest
//! member, so it is what the decided state holds. A start of a
//! transaction asks more: `2f + 1` members name the shard alike, and the
//! version taken is the `f + 1`-th highest they name. At least one honest
//! member applied that version, so it is decided; and at least one honest
//! member names that version or a lower one, so it is no older than the
//! honest members' own.

use oleaph_consensus::Tolerance;
use oleaph_shard::Shard;
use oleaph_storage::{Abort, Unreadable, Version};

use crate::remote::{Call, Reply};

/// The replies of a committee's members to one call, until enough agree.
#[derive(Debug)]
pub(crate) struct Tally {
    /// How many members may lie, and so how many must agree.
    tolerance: Tolerance,
    /// Each reply given, with how many members gave it.
    alike: Vec<(Reply, usize)>,
    /// Each shard that members began on, with the versions they named.
    begun: Vec<(Shard, Vec<Version>)>,
}

impl Tally {
    /// A tally of the replies of a committee of `members`, or `None` when
    /// there are none to agree.
    pub(crate) fn new(members: usize) -> Option<Self> {
        Some(Self {
            tolerance: Tolerance::of(members)?,
            alike: Vec::new(),
            begun: Vec::new(),
        })
    }

    /// How many members to ask at first: as many as must agree.
    pub(crate) const fn wanted(&self, call: &Call) -> usize {
        if matches!(call, Call::Begin) {
            self.strong()
        } else {
            self.weak()
        }
    }

    /// Counts `reply` from one more member: the reply the committee
    /// agrees on, once it does.
    ///
    /// A member that is behind the version read, does not lead, or holds
    /// no replica says nothing of the decided state, and is not counted.
    pub(crate) fn add(&mut self, reply: Reply) -> Option<Reply> {
        match reply {
            Reply::Begun { shard, at } => self.begin(shard, at),
            Reply::Refused(Abort::Unreadable(Unreadable::Ahead { .. }))
            | Reply::NotLeader(_)
            | Reply::Discarded(_)
            | Reply::NoReplica
            | Reply::Certified(_)
            | Reply::Listed(_)
            | Reply::Successions(_)
            | Reply::Reshaped(_)
            | Reply::Uncertified
            | Reply::Appended { .. }
            | Reply::Witnessed(_)
            // Each member searches its own index, outside the shard's
            // history: there is nothing to agree on.
            | Reply::Found(..)
            | Reply::Judged(_)
            | Reply::Routed(_)
            | Reply::Procedures(_)
            | Reply::Held(_)
            | Reply::Ran(_)
            | Reply::Chunk(_) => None,
            other @ (Reply::Map { .. }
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
            | Reply::Parcel(_)
            | Reply::Digests(_)
            | Reply::Applied(_)
            | Reply::Misrouted(_)
            | Reply::Refused(_)
            | Reply::Failed(_)
            | Reply::Status(_)
            | Reply::Face(_)
            | Reply::Readiness(_)
            | Reply::Rehearsed(_)
            | Reply::Statuses(_)) => self.vote(other),
        }
    }

    /// `f + 1`: enough that one of them is honest.
    const fn weak(&self) -> usize {
        self.tolerance.one_honest()
    }

    /// `2f + 1`: enough that `f + 1` of them are honest.
    const fn strong(&self) -> usize {
        self.tolerance.honest_majority()
    }

    fn vote(&mut self, reply: Reply) -> Option<Reply> {
        let count = if let Some((_, count)) = self.alike.iter_mut().find(|(seen, _)| *seen == reply)
        {
            *count = count.saturating_add(1);
            *count
        } else {
            self.alike.push((reply.clone(), 1));
            1
        };
        (count >= self.weak()).then_some(reply)
    }

    fn begin(&mut self, shard: Shard, at: Version) -> Option<Reply> {
        let index = if let Some(index) = self.begun.iter().position(|(seen, _)| *seen == shard) {
            index
        } else {
            self.begun.push((shard.clone(), Vec::new()));
            self.begun.len().saturating_sub(1)
        };
        let (strong, faults) = (self.strong(), self.tolerance.faults());
        let versions = &mut self.begun.get_mut(index)?.1;
        versions.push(at);
        if versions.len() < strong {
            return None;
        }
        versions.sort_unstable_by(|one, other| other.cmp(one));
        let reached = *versions.get(faults)?;
        Some(Reply::Begun { shard, at: reached })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::{NamespaceId, Shard, ShardId};
    use oleaph_storage::{Abort, Unreadable, Version};

    use super::Tally;
    use crate::remote::{Call, Reply};

    #[track_caller]
    fn committee_of(members: usize) -> Tally {
        Tally::new(members).unwrap()
    }

    fn value(byte: u8) -> Reply {
        Reply::Value(Some(vec![byte]))
    }

    fn begun(shard: &Shard, at: u64) -> Reply {
        Reply::Begun {
            shard: shard.clone(),
            at: Version::new(at),
        }
    }

    #[test]
    fn a_committee_of_four_tolerates_one_liar() {
        let tally = committee_of(4);
        assert_eq!(tally.wanted(&Call::Begin), 3, "begin: 2f + 1");
        let get = Call::Get {
            at: Version::new(1),
            key: b"k".to_vec(),
        };
        assert_eq!(tally.wanted(&get), 2, "read: f + 1");
        assert_eq!(committee_of(1).wanted(&Call::Begin), 1, "one member");
        assert_eq!(committee_of(7).wanted(&Call::Begin), 5, "seven: f = 2");
        assert_eq!(committee_of(6).wanted(&get), 2, "six: f = 1");
        assert!(Tally::new(0).is_none(), "none to agree");
    }

    #[test]
    fn a_reply_holds_once_f_plus_one_give_it() {
        let mut tally = committee_of(4);
        assert_eq!(tally.add(value(6)), None, "the liar");
        assert_eq!(tally.add(value(1)), None, "one honest");
        assert_eq!(tally.add(value(1)), Some(value(1)), "two alike");
    }

    #[test]
    fn a_member_behind_the_version_is_not_counted() {
        let mut tally = committee_of(4);
        let ahead = Reply::Refused(Abort::Unreadable(Unreadable::Ahead {
            at: Version::new(9),
            newest: Version::new(3),
        }));
        for silent in [
            ahead,
            Reply::NotLeader(None),
            Reply::Discarded(None),
            Reply::NoReplica,
        ] {
            assert_eq!(tally.add(silent.clone()), None, "{silent:?}");
            assert_eq!(tally.add(silent.clone()), None, "{silent:?} again");
        }
        assert_eq!(tally.add(value(1)), None, "one");
        assert_eq!(tally.add(value(1)), Some(value(1)), "two");
    }

    #[test]
    fn a_begin_takes_the_version_f_plus_one_reached() {
        let shard = Shard::first();
        let mut tally = committee_of(4);
        assert_eq!(tally.add(begun(&shard, 100)), None, "the liar, far ahead");
        assert_eq!(tally.add(begun(&shard, 7)), None, "behind");
        assert_eq!(
            tally.add(begun(&shard, 9)),
            Some(begun(&shard, 9)),
            "the second highest of three"
        );
        let mut low = committee_of(4);
        assert_eq!(low.add(begun(&shard, 0)), None, "the liar, far behind");
        assert_eq!(low.add(begun(&shard, 9)), None, "one");
        assert_eq!(low.add(begun(&shard, 8)), Some(begun(&shard, 8)), "not 0");
        let mut one = committee_of(1);
        assert_eq!(one.add(begun(&shard, 5)), Some(begun(&shard, 5)), "alone");
    }

    #[test]
    fn a_begin_counts_each_shard_apart() {
        let shard = Shard::first();
        let forged = Shard::whole(NamespaceId::new(3), ShardId::new(4));
        let mut tally = committee_of(4);
        assert_eq!(tally.add(begun(&forged, 9)), None, "forged");
        assert_eq!(tally.add(begun(&shard, 5)), None, "one");
        assert_eq!(tally.add(begun(&forged, 9)), None, "forged again");
        assert_eq!(tally.add(begun(&shard, 6)), None, "two");
        assert_eq!(tally.add(begun(&shard, 4)), Some(begun(&shard, 5)), "three");
    }
}
