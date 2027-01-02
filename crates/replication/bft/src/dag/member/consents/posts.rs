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

use super::Consent;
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
pub(in crate::dag::member) struct Posts {
    open: BTreeMap<Place, Open>,
}

impl Posts {
    /// Learns of `given`, by its own node or for want of its own order: one
    /// by which the committee of `consent` changes itself or its shard, if
    /// it is the member's own or needs no one's name, and no height holds
    /// it.
    pub(in crate::dag::member) fn give(&mut self, given: &Given, consent: Consent<'_>) {
        let node = consent.node();
        let _new = self.learn(&given.bytes(), consent, |by| by.is_none_or(|by| by == node));
    }

    /// Learns of the order `sent` by `from`, its own, as [`Posts::give`] of
    /// one the member is given. Says whether that changed what the member
    /// offers.
    pub(in crate::dag::member) fn hear(
        &mut self,
        from: NodeId,
        sent: &[u8],
        consent: Consent<'_>,
    ) -> bool {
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
    pub(in crate::dag::member) fn settle(&mut self, consent: Consent<'_>) -> bool {
        let before = self.open.len();
        self.open.retain(|_, open| !consent.holds(&open.order));
        self.open.len() < before
    }

    /// Whether there are none.
    pub(in crate::dag::member) fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    /// What its consensus is to offer.
    pub(in crate::dag::member) fn offers(&self) -> Event {
        Event::Posts(self.open.values().map(|open| open.post.clone()).collect())
    }

    /// Its own, `node`'s, that no height held for a beat, for the others to
    /// offer too.
    pub(in crate::dag::member) fn beat(&mut self, node: NodeId) -> Vec<Vec<u8>> {
        let open = self.open.iter_mut();
        let own = open.filter(|(place, _)| place.member() == Some(node));
        let waited = own.filter_map(|(_, own)| {
            let waited = std::mem::replace(&mut own.waited, Waited::ABeat);
            (waited == Waited::ABeat).then(|| own.post.bytes())
        });
        waited.collect()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_consensus::NodeId;
    use oleaph_levels::{Course, Heading, Level, Release};

    use super::Posts;
    use crate::committee::Endorsement;
    use crate::committee::Running;
    use crate::dag::member::consents::Consents;
    use crate::dag::{Config, Given};
    use crate::fixture::{DOMAIN, change_to, key, vouchers};
    use crate::order::Order;

    /// The course of the shard, and the release its member runs.
    const ON: (Heading, Running) = (
        Heading::new(Course::settled_on(Level::FIRST)),
        Running::new(Release::OURS),
    );

    /// Node 2's endorsement of a change that starts `epoch`.
    fn endorsed(epoch: u64) -> Vec<u8> {
        endorsed_by(2, epoch)
    }

    /// Node `node`'s endorsement of a change that starts `epoch`.
    fn endorsed_by(node: u64, epoch: u64) -> Vec<u8> {
        let change = change_to(epoch, &[1, 2, 3]).change().clone();
        let by = Endorsement::sign(&key(node), DOMAIN, NodeId::new(node), &change);
        Order::Endorse(change, by).encode()
    }

    #[test]
    fn only_what_a_height_would_hold_is_taken_and_from_whose_it_is() {
        let config = Config::new(NodeId::new(1), key(1), vouchers());
        let consents = Consents::default();
        let mut posts = Posts::default();
        let mut hears = |from, sent: &[u8]| {
            let took = posts.hear(NodeId::new(from), sent, consents.of(&config, ON));
            (took, posts.is_empty())
        };
        assert_eq!(hears(2, &endorsed(2)), (false, true), "of a later epoch");
        assert_eq!(hears(3, &endorsed(1)), (false, true), "another's");
        assert_eq!(hears(2, &endorsed(1)), (true, false));
    }

    #[test]
    fn an_order_stays_open_until_a_height_holds_it() {
        let config = Config::new(NodeId::new(1), key(1), vouchers());
        let mut consents = Consents::default();
        let mut posts = Posts::default();
        let sent = endorsed(1);
        let hear =
            |at: &mut Posts, of: &Consents| at.hear(NodeId::new(2), &sent, of.of(&config, ON));
        assert!(posts.is_empty());
        assert!(!posts.settle(consents.of(&config, ON)), "none to settle");
        assert!(hear(&mut posts, &consents));
        assert!(!hear(&mut posts, &consents), "known");
        assert!(
            !posts.settle(consents.of(&config, ON)),
            "no height holds it"
        );
        assert!(!posts.is_empty());
        consents.note(&config, &sent);
        assert!(posts.settle(consents.of(&config, ON)));
        assert!(posts.is_empty());
        assert!(!hear(&mut posts, &consents), "a height holds it");
    }

    #[test]
    fn a_member_s_own_go_to_the_others_once_they_waited_a_beat() {
        let own = NodeId::new(1);
        let config = Config::new(own, key(1), vouchers());
        let consents = Consents::default();
        let mut posts = Posts::default();
        let sent = endorsed_by(1, 1);
        posts.give(&Given::new(sent.clone()).unwrap(), consents.of(&config, ON));
        assert!(posts.hear(NodeId::new(2), &endorsed(1), consents.of(&config, ON)));
        assert_eq!(posts.beat(own), Vec::<Vec<u8>>::new(), "the first");
        assert_eq!(posts.beat(own), std::slice::from_ref(&sent));
        assert_eq!(posts.beat(own), [sent], "until a height holds it");
    }
}
