//! What a client hears of a write it hands in: the replies of the member
//! that takes it and of those that watch for it, until enough agree on
//! what became of each of its ingresses.

use std::collections::BTreeSet;

use oleaph_consensus::NodeId;
use oleaph_shard::ShardId;

pub(super) use self::absent::Absent;
pub(super) use self::budget::Budget;
pub(super) use self::on::{Keepers, hand_on};
pub(super) use self::over::{Hands, settle};
pub(super) use self::usual::Usual;
use super::agree::Tally;
use crate::remote::{Call, Reply};
use crate::signed::settled;

mod absent;
mod budget;
mod on;
mod over;
mod usual;

/// How many members more than the first a write that did not settle has
/// been handed to once the client hands it on in the `round`-th round of
/// asking after it, if it does then: in rounds 2, 4, 8 and so on.
///
/// The first is some two seconds in, as a member that stands still for a
/// while leaves the blocks it made too old to commit, and the writes in
/// them settle only by way of another. Each after waits twice as long as
/// the one before: members slow for their load are not helped by more of
/// it.
pub(super) fn handed_on(round: u128) -> Option<usize> {
    round
        .is_power_of_two()
        .then(|| round.ilog2())
        .filter(|more| *more > 0)
        .and_then(|more| usize::try_from(more).ok())
}

/// A write a client hands in: the shard it goes to, the call that hands
/// it in, the call that asks what became of each of its ingresses, and
/// how many members must agree on that.
#[derive(Debug, Clone, Copy)]
pub(super) struct Write<'a> {
    shard: ShardId,
    submit: &'a Call,
    asks: &'a [Call],
    turn: usize,
    wanted: usize,
}

impl<'a> Write<'a> {
    /// The write `submit` hands in to `shard`, whose ingresses `asks`
    /// ask after, to the member of its committee whose `turn` it is first,
    /// on which `wanted` members must agree.
    pub(super) const fn new(
        shard: ShardId,
        submit: &'a Call,
        asks: &'a [Call],
        turn: usize,
        wanted: usize,
    ) -> Self {
        Self {
            shard,
            submit,
            asks,
            turn,
            wanted,
        }
    }

    /// The shard it goes to.
    pub(super) const fn shard(self) -> ShardId {
        self.shard
    }

    /// How many members must agree on what became of it.
    pub(super) const fn wanted(self) -> usize {
        self.wanted
    }

    /// The slot of each of its ingresses.
    pub(super) fn slots(self) -> Vec<usize> {
        (0..self.asks.len()).collect()
    }

    /// The turn in which its committee's members are handed it.
    pub(super) const fn turn(self) -> usize {
        self.turn
    }

    /// The call that hands it in.
    pub(super) const fn submit(self) -> &'a Call {
        self.submit
    }

    /// The calls that ask what became of each of its ingresses.
    pub(super) const fn asks(self) -> &'a [Call] {
        self.asks
    }
}

/// The replies heard of each ingress of a write, until enough members of
/// its committee agree on what became of it.
#[derive(Debug)]
pub(super) struct Hearing {
    tallies: Vec<Tally>,
    /// The members counted for each ingress: each counts once, however
    /// often it is asked.
    counted: Vec<BTreeSet<NodeId>>,
    told: Vec<Option<Reply>>,
}

impl Hearing {
    /// Nothing heard yet of `slots` ingresses, from a committee of
    /// `members`; `None` when there are none to agree.
    pub(super) fn new(members: usize, slots: usize) -> Option<Self> {
        let tallies: Vec<Tally> = (0..slots)
            .map(|_| Tally::new(members))
            .collect::<Option<_>>()?;
        Some(Self {
            tallies,
            counted: vec![BTreeSet::new(); slots],
            told: vec![None; slots],
        })
    }

    /// Counts what `member` answered of the ingresses in `slots`, in
    /// their order.
    pub(super) fn hear(&mut self, member: NodeId, slots: &[usize], answer: Reply) {
        for (slot, reply) in Self::replies(slots, answer) {
            self.count(member, slot, reply);
        }
    }

    /// What `answer` tells of each ingress in `slots` it answers for.
    fn replies(slots: &[usize], answer: Reply) -> Vec<(usize, Option<Reply>)> {
        if let Reply::Statuses(statuses) = answer {
            // A member that answers for other ingresses than those asked
            // after says nothing of them.
            if statuses.len() != slots.len() {
                return Vec::new();
            }
            let settled_as = statuses.into_iter().map(settled);
            return slots.iter().copied().zip(settled_as).collect();
        }
        let settled_as = if let Reply::Status(status) = answer {
            settled(status)
        } else {
            Some(answer)
        };
        slots
            .iter()
            .map(|slot| (*slot, settled_as.clone()))
            .collect()
    }

    /// Counts `reply` of `member` for the ingress in `slot`: nothing,
    /// while it is still pending, or once the member was counted.
    fn count(&mut self, member: NodeId, slot: usize, reply: Option<Reply>) {
        let Some(reply) = reply else {
            return;
        };
        if !self
            .counted
            .get_mut(slot)
            .is_some_and(|counted| counted.insert(member))
        {
            return;
        }
        let agreed = self
            .tallies
            .get_mut(slot)
            .and_then(|tally| tally.add(reply));
        if let (Some(agreed), Some(told)) = (agreed, self.told.get_mut(slot)) {
            let _first = told.get_or_insert(agreed);
        }
    }

    /// The slots of the ingresses that enough do not agree on yet.
    pub(super) fn unheard(&self) -> Vec<usize> {
        let told = self.told.iter().enumerate();
        told.filter(|(_, told)| told.is_none())
            .map(|(slot, _)| slot)
            .collect()
    }

    /// Whether as many as `wanted`, who would be enough if they agreed, told
    /// of an ingress and do not.
    fn differ(&self, wanted: usize) -> bool {
        let mut told = self.told.iter().zip(&self.counted);
        told.any(|(told, counted)| told.is_none() && counted.len() >= wanted)
    }

    /// Whether enough agree on each ingress.
    pub(super) fn heard(&self) -> bool {
        self.told.iter().all(Option::is_some)
    }

    /// What enough agree each ingress settled as, `None` where they do
    /// not yet.
    pub(super) fn told(self) -> Vec<Option<Reply>> {
        self.told
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;

    use super::Hearing;
    use crate::remote::{Reply, Status};

    fn expired() -> Reply {
        Reply::Status(Status::Expired)
    }

    #[test]
    fn a_member_asked_twice_counts_once() {
        let mut hearing = Hearing::new(4, 1).unwrap();
        let (one, two) = (NodeId::new(1), NodeId::new(2));
        hearing.hear(one, &[0], expired());
        hearing.hear(one, &[0], expired());
        assert!(!hearing.heard(), "one member, however often");
        hearing.hear(two, &[0], expired());
        assert!(hearing.heard(), "two alike in a committee of four");
    }

    #[test]
    fn a_pending_ingress_is_not_counted() {
        let mut hearing = Hearing::new(4, 2).unwrap();
        let pending = Reply::Statuses(vec![Status::Pending, Status::Expired]);
        for id in [1, 2] {
            hearing.hear(NodeId::new(id), &[0, 1], pending.clone());
        }
        assert_eq!(hearing.unheard(), [0], "the pending one");
        assert!(
            hearing.told().get(1).is_some_and(Option::is_some),
            "the expired one"
        );
    }
}
