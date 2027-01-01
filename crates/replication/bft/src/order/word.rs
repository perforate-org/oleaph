//! The orders by which a committee changes itself or its shard: what each
//! member says of that, and which of them take the place of one another.

use oleaph_consensus::NodeId;

use super::{Order, Reshaping};
use crate::committee::{Change, Endorsement, NextKey, Tenure};

/// What one member says of its committee or its shard, as an order holds it:
/// what the annals gather.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Word<'a> {
    Endorse(&'a Change, &'a Endorsement),
    Reshape(&'a Reshaping, &'a Endorsement),
    Next(&'a NextKey),
}

impl<'a> Word<'a> {
    /// That of `order`, if it is one.
    pub(crate) const fn of(order: &'a Order) -> Option<Self> {
        match order {
            Order::Endorse(change, by) => Some(Self::Endorse(change, by)),
            Order::Reshape(reshaping, by) => Some(Self::Reshape(reshaping, by)),
            Order::Next(next) => Some(Self::Next(next)),
            Order::Command(_)
            | Order::Change(_)
            | Order::Grounded(..)
            | Order::Amend(_)
            | Order::List(_)
            | Order::Succeed(_)
            | Order::Import(..)
            | Order::Batch(_)
            | Order::Answer(..)
            | Order::Report(..)
            | Order::Carry(_)
            | Order::Seen(..)
            | Order::Deliver(_)
            | Order::Ask
            | Order::Deal(..)
            | Order::Tick => None,
        }
    }
}

/// Which of the orders of a kind by which a committee changes itself or its
/// shard one is: of each member, one of a place is on its way at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Place(Option<NodeId>, Kind);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Change,
    Endorse,
    Split,
    Convey,
    Found,
    Key(Posted),
}

impl Place {
    /// That of `order`, if it is a member's [`Word`], or the change that a
    /// quorum's make.
    pub(crate) fn of(order: &Order) -> Option<Self> {
        if matches!(order, Order::Change(_)) {
            return Some(Self(None, Kind::Change));
        }
        Word::of(order).map(|word| match word {
            Word::Endorse(_, by) => Self(Some(by.signer()), Kind::Endorse),
            Word::Reshape(reshaping, by) => {
                let kind = match reshaping {
                    Reshaping::Split(_) => Kind::Split,
                    Reshaping::Convey(_) => Kind::Convey,
                    Reshaping::Found(_) => Kind::Found,
                };
                Self(Some(by.signer()), kind)
            }
            Word::Next(next) => Self::of_key(next),
        })
    }

    /// That of the key `next`.
    pub(crate) const fn of_key(next: &NextKey) -> Self {
        let posted = match next.tenure() {
            Tenure::Next => Posted::Next,
            Tenure::Heir(_) => Posted::Heir,
            Tenure::Founder(_) => Posted::Founder,
        };
        Self(Some(next.member()), Kind::Key(posted))
    }

    /// The member whose word the order is, if it is one's.
    pub(crate) const fn member(self) -> Option<NodeId> {
        self.0
    }
}

/// Which of a member's keys for another tenure one is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Posted {
    Next,
    Heir,
    Founder,
}
