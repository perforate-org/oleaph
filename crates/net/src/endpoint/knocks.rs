//! How many may shake hands with a node at once.
//!
//! A handshake is work for the node, and takes memory until it is done,
//! before the node knows who is there: a member of its shards or anyone. So
//! what it has under way is bounded, and whoever has many under way leaves as
//! much as twice that to others ([`Portion::Half`]). Once many shake hands
//! whose address may be made up, each has to show first that it is there.

use std::sync::Arc;
use std::time::Duration;

use oleaph_doors::Network;
use oleaph_shares::{Load, Portion, Store};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// How many shake hands at once: those from one place alone, a third.
const MOST: usize = 1024;

/// How many may do so before each has to show that it is where it says: that
/// takes it a round trip more.
const UNSHOWN: usize = 64;

/// The handshakes there is room for.
#[derive(Debug, Clone)]
pub(crate) struct Knocks {
    each: Store<Option<Network>>,
    unshown: Arc<Semaphore>,
}

impl Default for Knocks {
    fn default() -> Self {
        Self {
            each: Store::of(MOST),
            unshown: Arc::new(Semaphore::new(UNSHOWN)),
        }
    }
}

/// How long a handshake may take: many round trips to the far side of the
/// world, some of them lost.
const LONGEST: Duration = Duration::from_secs(10);

/// Permission to shake hands, given back when it is dropped.
#[derive(Debug)]
pub(crate) struct Knock {
    /// None for one that showed where it is.
    _unshown: Option<OwnedSemaphorePermit>,
    _each: Load<Option<Network>>,
}

impl Knock {
    /// Shakes hands with whoever sent `incoming`, unless that takes too
    /// long.
    pub(crate) async fn shake(self, incoming: quinn::Incoming) -> Option<quinn::Connection> {
        let shaken = tokio::time::timeout(LONGEST, incoming.into_future()).await;
        shaken.ok()?.ok()
    }
}

impl Knocks {
    /// Lets whoever sent `incoming` shake hands, unless too many from its
    /// place do, or it is yet to show that it is there.
    pub(crate) fn knock(&self, incoming: quinn::Incoming) -> Option<(quinn::Incoming, Knock)> {
        let Some(each) = self.place(Network::of(incoming.remote_address().ip())) else {
            // It asks again soon, unlike one that is refused.
            incoming.ignore();
            return None;
        };
        let unshown = if incoming.remote_address_validated() {
            None
        } else if let Ok(unshown) = Arc::clone(&self.unshown).try_acquire_owned() {
            Some(unshown)
        } else {
            let _asked = incoming.retry();
            return None;
        };
        Some((
            incoming,
            Knock {
                _unshown: unshown,
                _each: each,
            },
        ))
    }

    /// Room for one more handshake with someone at `network`, or on this
    /// machine.
    fn place(&self, network: Option<Network>) -> Option<Load<Option<Network>>> {
        let mut each = self.each.load(network, Portion::Half);
        each.hold(1).ok().map(|()| each)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use oleaph_crypto::NodeSecret;
    use oleaph_doors::Network;
    use oleaph_raft::{Member, NodeId, Settings};
    use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
    use tokio::time::timeout;

    use super::{Knocks, UNSHOWN};
    use crate::roster::{Roster, Strangers};
    use crate::tls::Identity;
    use crate::{Endpoint, Store};

    #[test]
    fn those_of_one_place_leave_room_to_shake_hands_to_others() {
        let knocks = Knocks::default();
        let many = |last| {
            let network = Network::of([192, 0, 2, last].into());
            let held: Vec<_> = std::iter::from_fn(|| knocks.place(network))
                .take(2000)
                .collect();
            held
        };
        let (one, other) = (many(1), many(2));
        assert_eq!([one.len(), other.len()], [341, 227]);
        drop(one);
        assert_eq!(many(3).len(), 265, "given back");
    }

    #[tokio::test]
    async fn one_shows_that_it_is_there_first_while_many_who_did_not_shake_hands() {
        let here = "127.0.0.1:0".parse().unwrap();
        let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
        let identity = Identity::new(member.secret()).unwrap();
        let bound = Endpoint::bind(here, member.secret(), BTreeMap::new()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let located = member.at(bound.local_addr().unwrap());
        let settings = Settings::default();
        let store = Store::open(located, dir.path(), settings, bound.transport()).unwrap();
        let memberships = store.inbox().memberships();
        let known = (Vec::new(), Strangers::TurnedAway);
        let roster = Roster::new(BTreeMap::new(), memberships, None, known);
        let tls = QuicServerConfig::try_from(identity.server(Arc::new(roster)).unwrap());
        let serves = quinn::ServerConfig::with_crypto(Arc::new(tls.unwrap()));
        let node = quinn::Endpoint::server(serves, here).unwrap();
        let client = quinn::Endpoint::client(here).unwrap();
        let trusting = identity.client(&identity.key().unwrap()).unwrap();
        let trusting = QuicClientConfig::try_from(trusting).unwrap();
        let config = quinn::ClientConfig::new(Arc::new(trusting));
        let comes = || {
            let to = node.local_addr().unwrap();
            client.connect_with(config.clone(), to, "oleaph").unwrap()
        };
        let knocks = Knocks::default();
        let next = async || {
            let incoming = timeout(Duration::from_secs(5), node.accept()).await;
            knocks.knock(incoming.expect("it comes").unwrap())
        };

        let _first = comes();
        let (_incoming, knock) = next().await.expect("few do");
        assert_eq!(knocks.unshown.available_permits(), UNSHOWN - 1);
        drop(knock);

        let many = u32::try_from(UNSHOWN).unwrap();
        let many_knock = knocks.unshown.try_acquire_many(many).unwrap();
        let _second = comes();
        assert!(next().await.is_none(), "it is asked to");
        drop(many_knock);
        let _there = next().await.expect("it did");
        assert_eq!(
            knocks.unshown.available_permits(),
            UNSHOWN,
            "not one of them"
        );
    }
}
