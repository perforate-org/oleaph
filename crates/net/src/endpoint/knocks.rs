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
use oleaph_doors::senders::{Act, Senders};
use oleaph_shares::{Load, Portion, Store};
use quinn::{ConnectionError, TransportErrorCode};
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
    /// long. That the node does not trust its key goes on record.
    pub(crate) async fn shake(self, incoming: quinn::Incoming) -> Option<quinn::Connection> {
        let network = Network::of(incoming.remote_address().ip());
        let shaken = tokio::time::timeout(LONGEST, incoming.into_future()).await;
        let shaken = shaken.ok()?;
        if shaken.as_ref().is_err_and(is_distrusted) {
            Senders::here().count(network, Act::Failure);
        }
        shaken.ok()
    }
}

/// Whether a handshake came to `error` since the key that the other side
/// showed is not one to trust, or not its own.
fn is_distrusted(error: &ConnectionError) -> bool {
    // How TLS says each (RFC 8446, 6.2): `access_denied` and `decrypt_error`.
    let said = [49, 51].map(TransportErrorCode::crypto);
    matches!(error, ConnectionError::TransportError(error) if said.contains(&error.code))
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
    use std::net::SocketAddr;
    use std::sync::Arc;
    use std::time::Duration;

    use oleaph_crypto::NodeSecret;
    use oleaph_doors::Network;
    use oleaph_raft::{Member, NodeId, Settings};
    use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
    use tokio::net::UdpSocket;
    use tokio::time::{Instant, timeout};

    use super::{Act, ConnectionError, Knocks, Senders, UNSHOWN, is_distrusted};
    use crate::roster::{Roster, Strangers};
    use crate::tls::Identity;
    use crate::{Endpoint, Store};

    //= docs/protection.md#handshakes-between-nodes
    //# **Who has many under way leaves twice as much to others**: those
    //# from one address or network have a third of them at most.
    //= docs/protection.md#handshakes-between-nodes
    //# A node shakes hands with 1,024 of them at once, before it knows
    //# whether it trusts their keys.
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

    /// A node that takes connections, and what a client connects to it with.
    struct Node {
        door: quinn::Endpoint,
        trusting: quinn::ClientConfig,
        _bound: Endpoint,
        _store: Store,
        _dir: tempfile::TempDir,
    }

    impl Node {
        fn open() -> Self {
            let member = Member::new(NodeId::new(1), NodeSecret::from_seed([1; 32]));
            let identity = Identity::new(member.secret()).unwrap();
            let bound = Endpoint::bind(here(), member.secret(), BTreeMap::new()).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let located = member.at(bound.local_addr().unwrap());
            let settings = Settings::default();
            let store = Store::open(located, dir.path(), settings, bound.transport()).unwrap();
            let memberships = store.inbox().memberships();
            let known = (Vec::new(), Strangers::TurnedAway);
            let roster = Roster::new(BTreeMap::new(), memberships, None, known);
            let tls = QuicServerConfig::try_from(identity.server(Arc::new(roster)).unwrap());
            let serves = quinn::ServerConfig::with_crypto(Arc::new(tls.unwrap()));
            let trusting = identity
                .client(&identity.key().unwrap(), oleaph_release::Speech::Nodes)
                .unwrap();
            let trusting = QuicClientConfig::try_from(trusting).unwrap();
            Self {
                door: quinn::Endpoint::server(serves, here()).unwrap(),
                trusting: quinn::ClientConfig::new(Arc::new(trusting)),
                _bound: bound,
                _store: store,
                _dir: dir,
            }
        }

        fn addr(&self) -> SocketAddr {
            self.door.local_addr().unwrap()
        }

        /// The next who comes.
        async fn incoming(&self) -> quinn::Incoming {
            let incoming = timeout(Duration::from_secs(5), self.door.accept()).await;
            incoming.expect("it comes").unwrap()
        }
    }

    /// Any port of this machine.
    fn here() -> SocketAddr {
        ([127, 0, 0, 1], 0).into()
    }

    //= docs/protection.md#handshakes-between-nodes
    //# **While 64 or more shake hands, each has to show first that it is at
    //# the address it says**
    #[tokio::test]
    async fn one_shows_that_it_is_there_first_while_many_who_did_not_shake_hands() {
        let node = Node::open();
        let client = quinn::Endpoint::client(here()).unwrap();
        let comes = || {
            let trusting = node.trusting.clone();
            client
                .connect_with(trusting, node.addr(), "oleaph")
                .unwrap()
        };
        let knocks = Knocks::default();
        let next = async || knocks.knock(node.incoming().await);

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

    //= docs/protection.md#who-asks-too-often
    //# as a node or client connects over QUIC
    #[tokio::test]
    async fn that_a_key_is_not_trusted_goes_on_record() {
        let node = Node::open();
        let client = quinn::Endpoint::client(here()).unwrap();
        // It says it holds the node's own key, or shows none.
        let failures = || Senders::here().tally(Act::Failure).all();
        let _comes = client
            .connect_with(node.trusting.clone(), node.addr(), "oleaph")
            .unwrap();
        let knocks = Knocks::default();
        let (incoming, knock) = knocks.knock(node.incoming().await).expect("few do");
        assert!(knock.shake(incoming).await.is_none());
        assert_eq!(failures(), 1);
        for lost in [ConnectionError::TimedOut, ConnectionError::Reset] {
            assert!(!is_distrusted(&lost), "it showed no key: {lost}");
        }
    }

    //= docs/protection.md#handshakes-between-nodes
    //# **A handshake has 10 seconds.**
    #[tokio::test]
    async fn one_that_goes_on_with_nothing_is_not_waited_for() {
        let node = Node::open();
        // What a client says first comes from one who says no more.
        let silent = UdpSocket::bind(here()).await.unwrap();
        let client = quinn::Endpoint::client(here()).unwrap();
        let to = silent.local_addr().unwrap();
        let _asks = client
            .connect_with(node.trusting.clone(), to, "oleaph")
            .unwrap();
        let knocks = Knocks::default();
        let mut said = vec![0; 1 << 16];
        let mut knocked = None;
        while knocked.is_none() {
            let (length, _client) = silent.recv_from(&mut said).await.unwrap();
            let first = &said[..length];
            let _sent = silent.send_to(first, node.addr()).await.unwrap();
            let coming = timeout(Duration::from_millis(50), node.door.accept()).await;
            knocked = coming.ok().map(|incoming| knocks.knock(incoming.unwrap()));
        }
        let (incoming, knock) = knocked.flatten().expect("few do");

        tokio::time::pause();
        let began = Instant::now();
        assert!(knock.shake(incoming).await.is_none());
        let waited = began.elapsed();
        assert!((10..20).contains(&waited.as_secs()), "{waited:?}");
    }
}
