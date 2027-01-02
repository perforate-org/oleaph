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
//! signatures stay few a block. How many commands a batch holds goes by
//! what they take in a block, where numbers stand for the keys that every
//! member knows.

use std::collections::VecDeque;
use std::mem::take;

use oleaph_crypto::SigningKey;
use oleaph_levels::Level;
use parking_lot::Mutex;

use super::foresight::Foresight;
use super::intake::{Charge, Handed, Listener, Waiter};
use crate::dag::{Given, Lane, Laned};
use crate::order::{Addressee, Asked, Gist, Ingress, Order, SignedBatch, SignedIngress};
use crate::view::Time;

/// An ingress to sign, with whoever waits for it to run.
#[derive(Debug)]
struct Draft {
    ingress: Ingress,
    /// What it asks, read as it came, before the member is held.
    asked: Asked,
    listener: Listener,
}

/// The ingresses that wait to be signed.
#[derive(Debug, Default)]
pub(super) struct Desk {
    drafts: Mutex<VecDeque<Draft>>,
}

impl Desk {
    /// Puts `ingress`, which asks `asked`, after the others, for `listener` to
    /// hear what became of it. The first has to see that they are
    /// [signed](Self::sign).
    pub(super) fn put(&self, (ingress, asked): (Ingress, Asked), listener: Listener) -> Charge {
        let draft = Draft {
            ingress,
            asked,
            listener,
        };
        let mut drafts = self.drafts.lock();
        drafts.push_back(draft);
        match drafts.len() {
            1 => Charge::First,
            _ => Charge::After,
        }
    }

    /// Takes all that wait at `now` and signs them by `key`, whose principal is
    /// their sender, as few times as it can: what to give the member that
    /// `foresight` is of.
    pub(super) fn sign(
        &self,
        (key, now): (&SigningKey, Time),
        foresight: &Foresight,
    ) -> Vec<Handed> {
        let mut drafts = take(&mut *self.drafts.lock());
        let whom = foresight.addressee();
        let mut handed = Vec::new();
        while let Some(first) = drafts.pop_front() {
            let each = std::iter::once(&first).chain(&drafts);
            let lengths = each.map(|draft| foresight.length(&draft.ingress, &draft.asked));
            let count = SignedBatch::share(lengths);
            let others = drafts.drain(..count.saturating_sub(1));
            let signed = signed((key, &whom), foresight.level(), first, others);
            handed.extend(signed.and_then(|(gist, waiter)| hand((gist, waiter), foresight, now)));
        }
        handed
    }
}

/// `first` and `others`, signed together for `whom`, or `first` alone when there are
/// no others: a batch of one is longer than the ingress. The shard does commands
/// by `level`.
fn signed(
    (key, whom): (&SigningKey, &Addressee),
    level: Level,
    first: Draft,
    others: impl ExactSizeIterator<Item = Draft>,
) -> Option<(Gist, Waiter)> {
    if others.len() == 0 {
        let order = Order::Command(SignedIngress::sign(key, whom, first.ingress));
        let gist = Gist::known((order, level), vec![first.asked]);
        return Some((gist, Waiter::One(first.listener)));
    }
    let drafts = std::iter::once(first).chain(others);
    let (ingresses, (asked, listeners)): (_, (_, Vec<_>)) = drafts
        .map(|draft| (draft.ingress, (draft.asked, draft.listener)))
        .unzip();
    let batch = SignedBatch::sign(key, whom, ingresses)?;
    let gist = Gist::known((Order::Batch(batch), level), asked);
    Some((gist, Waiter::Each(listeners)))
}

/// The order of `gist`, for the member that `foresight` is of, with whoever
/// waits for it. None the desk signs is too long to travel: `None` were one
/// so.
fn hand((gist, waiter): (Gist, Waiter), foresight: &Foresight, now: Time) -> Option<Handed> {
    let (bytes, until) = (gist.encode(), gist.expiry());
    let docket = foresight.abridge(gist, bytes, now);
    let given = Laned::new(Lane::Node, Given::of(docket.clone()).ok()?).until(until);
    Some(Handed::new(docket.as_bytes().to_vec(), given, waiter))
}
