//! The commands a node issues in its own name that wait to be signed.
//!
//! A node signs what comes in by its own entrances. A signature costs it
//! more than all else it does for a write, costs each member as much to
//! check, and is several times as long as a small write. So the commands
//! that come while others already signed wait for the member's next block
//! gather here, and once it made that block they go together under one
//! signature, as a [`SignedBatch`], for the next. A command that comes
//! while none waits goes at once, alone. The slower the blocks, the more
//! go in a batch: under a load the committee does not keep up with, the
//! signatures stay one a block, or one for as many as a batch holds.

use std::collections::VecDeque;
use std::mem::take;

use futures_channel::oneshot;
use oleaph_crypto::SigningKey;
use oleaph_shard::Shard;
use parking_lot::Mutex;

use super::intake::{Charge, Handed, Waiter};
use crate::dag::Given;
use crate::order::{Ingress, Order, SignedBatch, SignedIngress};
use crate::replica::Settled;

/// An ingress to sign, with whoever waits for it to run.
#[derive(Debug)]
struct Draft {
    ingress: Ingress,
    sender: oneshot::Sender<Settled>,
}

/// The ingresses that wait to be signed.
#[derive(Debug, Default)]
pub(super) struct Desk {
    drafts: Mutex<VecDeque<Draft>>,
}

impl Desk {
    /// Puts `ingress` after the others, for `sender` to hear what became
    /// of it. The first has to see that they are
    /// [signed](Self::sign).
    pub(super) fn put(&self, ingress: Ingress, sender: oneshot::Sender<Settled>) -> Charge {
        let mut drafts = self.drafts.lock();
        drafts.push_back(Draft { ingress, sender });
        match drafts.len() {
            1 => Charge::First,
            _ => Charge::After,
        }
    }

    /// Takes all that wait and signs them for `shard` by `key`, whose
    /// principal is their sender, as few times as it can: what to give the
    /// member.
    pub(super) fn sign(&self, key: &SigningKey, shard: &Shard) -> Vec<Handed> {
        let mut drafts = take(&mut *self.drafts.lock());
        let mut handed = Vec::new();
        while let Some(first) = drafts.pop_front() {
            let lengths = std::iter::once(&first).chain(&drafts);
            let count = SignedBatch::share(lengths.map(|draft| draft.ingress.command().len()));
            let others = drafts.drain(..count.saturating_sub(1));
            handed.extend(signed(key, shard, first, others));
        }
        handed
    }
}

/// `first` and `others`, signed together, or `first` alone when there are
/// no others: a batch of one is longer than the ingress.
fn signed(
    key: &SigningKey,
    shard: &Shard,
    first: Draft,
    others: impl ExactSizeIterator<Item = Draft>,
) -> Option<Handed> {
    if others.len() == 0 {
        let order = Order::Command(SignedIngress::sign(key, shard, first.ingress));
        return hand(&order, Waiter::One(first.sender));
    }
    let (ingresses, senders) = std::iter::once(first)
        .chain(others)
        .map(|draft| (draft.ingress, draft.sender))
        .unzip();
    let batch = SignedBatch::sign(key, shard, ingresses)?;
    hand(&Order::Batch(batch), Waiter::Each(senders))
}

/// `order`, for the member, with whoever waits for it. None the desk signs
/// is too long to travel: `None` were one so.
fn hand(order: &Order, waiter: Waiter) -> Option<Handed> {
    let command = order.encode();
    let given = Given::new(command.clone()).ok()?;
    Some(Handed::new(command, given, waiter))
}
