//! Checking the signatures a message carries before the replica holds
//! its state for it.
//!
//! A member checks each block's signature as it takes the block in, and
//! each ingress's as a height applies it, both while the replica holds
//! its state, which clients and timers wait for. Checking them first,
//! without the hold, lets the checks under it find each signature good
//! already ([`oleaph_crypto`] remembers the good ones lately checked):
//! what the member decides is the same, only sooner.

use std::collections::BTreeSet;

use oleaph_crypto::Trust;
use oleaph_shard::Shard;

use crate::committee::Vouchers;
use crate::dag::{BlockId, Member, Message};
use crate::order::Order;
use crate::order::callers::Callers;
use crate::vertex::Block;
use crate::view::Time;

/// What a replica checks signatures with: who signs its epoch's blocks,
/// the shard its ingresses are for, and whose chains its callers' are.
#[derive(Debug, Clone)]
pub(super) struct Foresight {
    vouchers: Vouchers,
    shard: Shard,
    trust: Trust,
    callers: Callers,
}

impl Foresight {
    /// What `member` checks signatures with now.
    pub(super) fn of(member: &Member) -> Self {
        Self {
            vouchers: member.vouchers().clone(),
            shard: member.shard(),
            trust: member.trust().clone(),
            callers: member.callers().clone(),
        }
    }

    /// Whether `message` carries signatures to check.
    pub(super) const fn signed(message: &Message) -> bool {
        matches!(message, Message::Blocks(_) | Message::Parcel(_))
    }

    /// The names of the blocks `messages` carry.
    pub(super) fn named<'m>(messages: impl IntoIterator<Item = &'m Message>) -> BTreeSet<BlockId> {
        let blocks = messages.into_iter().filter_map(|message| match message {
            Message::Blocks(blocks) => Some(blocks),
            Message::Parcel(_)
            | Message::Want(_)
            | Message::Round(..)
            | Message::All(_)
            | Message::Holds(_)
            | Message::Need(_)
            | Message::State(_)
            | Message::Part(..)
            | Message::Manifest(..)
            | Message::Chunk(..)
            | Message::Twigs(..)
            | Message::Leaves(..)
            | Message::Sits(_)
            | Message::Succeeded(_)
            | Message::Awaits => None,
        });
        blocks.flatten().map(|block| block.header().id()).collect()
    }

    /// Checks the signatures `message` carries: of its blocks, and of
    /// the ingresses they or it carry, but for the blocks in `checked`,
    /// to which it adds those it checks. A parcel's ingresses are
    /// checked as of `now`. It counts the good ones.
    pub(super) fn message(
        &self,
        message: &Message,
        now: Time,
        checked: &mut BTreeSet<BlockId>,
    ) -> usize {
        if let Message::Blocks(blocks) = message {
            blocks
                .iter()
                .filter(|block| checked.insert(block.header().id()))
                .map(|block| self.block(block))
                .sum()
        } else if let Message::Parcel(parcel) = message {
            self.order(&parcel.bytes(), now)
        } else {
            0
        }
    }

    /// Checks `block`'s signature, and its ingresses' as of the time it
    /// says it was made, and counts the good ones.
    fn block(&self, block: &Block) -> usize {
        let committee = self.vouchers.committee();
        let sound = block.verify(committee, self.vouchers.domain()).is_ok();
        let made = block.header().proposed_at();
        let commands = block.batch().commands().iter();
        let carried: usize = commands
            .map(|command| self.order(command.as_bytes(), made))
            .sum();
        carried.saturating_add(usize::from(sound))
    }

    /// Checks the signature of the ingress or ingresses the order of
    /// `bytes` carries, as of `time`: one, if it is good.
    pub(super) fn order(&self, bytes: &[u8], time: Time) -> usize {
        // What names a caller this member is yet to learn of is checked as
        // its height applies it.
        let whole = self.callers.whole(bytes);
        let order = whole.map(|whole| Order::decode(&whole));
        usize::from(order.is_ok_and(|order| order.is_ok_and(|order| self.good(order, time))))
    }

    /// `bytes`, the order `order` as it encodes, as a block is to carry it:
    /// with a number in place of its caller's chain of keys, if every
    /// member will know it by that.
    pub(super) fn abridge(&self, order: &Order, bytes: Vec<u8>) -> Vec<u8> {
        self.callers.abridged(order, bytes)
    }

    /// The order of `bytes` as a block is to carry it, its signature
    /// checked as of `time`.
    pub(super) fn abridged(&self, bytes: Vec<u8>, time: Time) -> Vec<u8> {
        let Ok(order) = Order::decode(&bytes) else {
            return bytes;
        };
        let abridged = self.abridge(&order, bytes);
        let _good = self.good(order, time);
        abridged
    }

    /// Whether the signature of the ingress or ingresses `order` carries is
    /// good, as of `time`.
    fn good(&self, order: Order, time: Time) -> bool {
        let (shard, trust) = (&self.shard, &self.trust);
        match order {
            Order::Command(signed) | Order::Grounded(signed, _) | Order::Import(signed, _) => {
                signed.verify(shard, time, trust).is_ok()
            }
            Order::Batch(batch) => batch.verified(shard, time, trust).is_ok(),
            Order::Change(_)
            | Order::Amend(_)
            | Order::List(_)
            | Order::Endorse(..)
            | Order::Reshape(..)
            | Order::Answer(..)
            | Order::Carry(_)
            | Order::Next(_)
            | Order::Tick => false,
        }
    }
}
