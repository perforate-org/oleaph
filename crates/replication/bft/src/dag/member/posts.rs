//! The orders by which the committee changes itself or its shard that no
//! height a member applied holds yet.
//!
//! A change needs the consent of a quorum, and with faulty members in the
//! committee that may be each of the others. One whose blocks come too late
//! for every leader, as it is far away, would never have its say, were its
//! own blocks alone to carry it. So a member that waited a beat for a height
//! to hold its order sends it to the others, and each that finds it good
//! offers it in its own blocks as well, as long as that takes
//! ([`Event::Posts`]).

use std::collections::BTreeMap;

use oleaph_consensus::NodeId;

use super::consents::Consent;
use crate::dag::{Event, Given, Post};
use crate::order::{Order, Place};

/// Whether a post waited for a whole beat yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Waited {
    No,
    ABeat,
}

/// An order that no height holds, as far as the member applied them.
#[derive(Debug)]
struct Open {
    order: Order,
    post: Post,
    waited: Waited,
}

/// The orders a member offers, one of each [`Place`]: the last it was
/// given or sent.
#[derive(Debug, Default)]
pub(super) struct Posts {
    open: BTreeMap<Place, Open>,
}

impl Posts {
    /// Learns of `given`, by its own node or for want of its own order: one
    /// by which the committee of `consent` changes itself or its shard, if
    /// it is the member's own or needs no one's name, and no height holds
    /// it.
    pub(super) fn give(&mut self, given: &Given, consent: Consent<'_>) {
        let node = consent.node();
        let _new = self.learn(&given.bytes(), consent, |by| by.is_none_or(|by| by == node));
    }

    /// Learns of the order `sent` by `from`, its own, as [`Posts::give`] of
    /// one the member is given. Says whether that changed what the member
    /// offers.
    pub(super) fn hear(&mut self, from: NodeId, sent: &[u8], consent: Consent<'_>) -> bool {
        self.learn(sent, consent, |by| by == Some(from))
    }

    fn learn(
        &mut self,
        bytes: &[u8],
        consent: Consent<'_>,
        whose: impl FnOnce(Option<NodeId>) -> bool,
    ) -> bool {
        let Ok(order) = Order::decode(bytes) else {
            return false;
        };
        let Some(post) = Post::of(&order).filter(|post| whose(post.place().member())) else {
            return false;
        };
        let place = post.place();
        // It comes again each beat, and was found good the first time.
        let known = self
            .open
            .get(&place)
            .is_some_and(|open| open.order == order);
        if known || consent.holds(&order) || !consent.takes(&order) {
            return false;
        }
        let waited = Waited::No;
        let open = Open {
            order,
            post,
            waited,
        };
        let _before = self.open.insert(place, open);
        true
    }

    /// Lets go of those the heights hold by now, as `consent` has it: says
    /// whether there were any.
    pub(super) fn settle(&mut self, consent: Consent<'_>) -> bool {
        let before = self.open.len();
        self.open.retain(|_, open| !consent.holds(&open.order));
        self.open.len() < before
    }

    /// Whether there are none.
    pub(super) fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// What its consensus is to offer.
    pub(super) fn offers(&self) -> Event {
        Event::Posts(self.open.values().map(|open| open.post.clone()).collect())
    }

    /// Its own, `node`'s, that no height held for a beat, for the others to
    /// offer too.
    pub(super) fn beat(&mut self, node: NodeId) -> Vec<Vec<u8>> {
        let open = self.open.iter_mut();
        let own = open.filter(|(place, _)| place.member() == Some(node));
        let waited = own.filter_map(|(_, own)| {
            let waited = std::mem::replace(&mut own.waited, Waited::ABeat);
            (waited == Waited::ABeat).then(|| own.post.bytes())
        });
        waited.collect()
    }
}
