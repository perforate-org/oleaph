//! Who may talk to a node.
//!
//! The memberships decide: a node accepts requests from the nodes that
//! the membership of any of its replicas lists, by their transport keys,
//! and from no one else. A node that knows no membership yet, because it
//! is new or the cluster is not founded, accepts the peers it was started
//! with instead: the operator vouches for them, as the registry does for a
//! new ICP node.
//!
//! The members of the committees of its BFT shards are trusted too, as
//! members only: they may take part in those shards' consensus, not in
//! Raft's, unless a membership lists them as well. They are looked up as
//! each caller arrives, since a committee change brings new members.
//!
//! Clients are not in any membership. A node accepts the client keys it
//! was started with, and serves them only as clients. Whoever holds another
//! key is a guest, if the node takes any.

use std::collections::BTreeMap;
use std::fmt::Debug;

use oleaph_crypto::VerifyingKey;
use oleaph_raft::{Memberships, NodeId};

use crate::Tokio;

/// The nodes and clients a node trusts, and how to tell them apart.
#[derive(Debug)]
pub(crate) struct Roster {
    /// Trusted until the node knows a membership.
    bootstrap: BTreeMap<NodeId, VerifyingKey>,
    /// The memberships that decide.
    memberships: Memberships<Tokio>,
    /// The members of the committees of the node's BFT shards, if it may
    /// hold any.
    committees: Option<Box<dyn Members>>,
    /// The clients the node serves.
    clients: Vec<VerifyingKey>,
    /// What it makes of everyone else.
    strangers: Strangers,
}

/// What a node makes of those whose keys it does not know.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Strangers {
    /// It talks to none of them.
    #[default]
    TurnedAway,
    /// They are its guests.
    #[cfg_attr(
        not(feature = "bft"),
        expect(dead_code, reason = "only BFT shards show guests anything")
    )]
    Guests,
}

/// Who a key belongs to that a node talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Caller {
    /// A node: it may send Raft messages and calls on the meta shard as
    /// well as client requests.
    Node(NodeId),
    /// A member of a BFT shard's committee that is not a node: it may send
    /// that consensus's messages as well as client requests.
    Member(NodeId),
    /// A client: it may send client requests only.
    Client,
    /// Someone the node does not know: it may send the client requests that
    /// the rules of a shard answer anyone.
    Guest,
}

impl Roster {
    /// Trusts `memberships`, `bootstrap` while there are none, the
    /// `committees` of BFT shards, and `clients` as clients, and makes of
    /// everyone else what `strangers` says.
    pub(crate) fn new(
        bootstrap: BTreeMap<NodeId, VerifyingKey>,
        memberships: Memberships<Tokio>,
        committees: Option<Box<dyn Members>>,
        (clients, strangers): (Vec<VerifyingKey>, Strangers),
    ) -> Self {
        Self {
            bootstrap,
            memberships,
            committees,
            clients,
            strangers,
        }
    }

    /// Who holds `key`, if it is trusted. A key that is a node's as well
    /// as a member's or a client's is the node's, and a member's before a
    /// client's.
    pub(crate) fn identify(&self, key: &VerifyingKey) -> Option<Caller> {
        self.node(key)
            .map(Caller::Node)
            .or_else(|| {
                let committees = self.committees.as_ref()?;
                holder(&committees.keys(), key).map(Caller::Member)
            })
            .or_else(|| self.clients.contains(key).then_some(Caller::Client))
            .or(match self.strangers {
                Strangers::TurnedAway => None,
                Strangers::Guests => Some(Caller::Guest),
            })
    }

    /// Who holds `key`, as [`Roster::identify`] tells, which said `last`
    /// when it was asked before. A node that one replica's membership still
    /// lists, as nearly every caller is, it finds without going through
    /// every member of every replica.
    pub(crate) fn identify_again(&self, last: Caller, key: &VerifyingKey) -> Option<Caller> {
        match last {
            Caller::Node(id) if self.memberships.lists(id, key) => Some(last),
            // Unless it became a node.
            Caller::Member(id) if self.node(key).is_none() && self.seats(id, key) => Some(last),
            Caller::Node(_) | Caller::Member(_) | Caller::Client | Caller::Guest => {
                self.identify(key)
            }
        }
    }

    /// Whether a committee lists the member `id` with `key`.
    fn seats(&self, id: NodeId, key: &VerifyingKey) -> bool {
        let committees = self.committees.as_ref();
        committees.is_some_and(|committees| committees.lists(id, key))
    }

    /// The node that holds `key`, if it is trusted.
    fn node(&self, key: &VerifyingKey) -> Option<NodeId> {
        let members = self.memberships.nodes();
        if members.is_empty() {
            holder(&self.bootstrap, key)
        } else {
            members
                .iter()
                .find(|(_, peer)| peer.key() == key)
                .map(|(id, _)| *id)
        }
    }
}

/// Those a node trusts as members of its BFT shards' committees.
pub(crate) trait Members: Debug + Send + Sync {
    /// The transport key of each, as it stands now.
    fn keys(&self) -> BTreeMap<NodeId, VerifyingKey>;

    /// Whether `node` is among them, with `key`.
    fn lists(&self, node: NodeId, key: &VerifyingKey) -> bool;
}

/// The node `keys` lists with `key`.
fn holder(keys: &BTreeMap<NodeId, VerifyingKey>, key: &VerifyingKey) -> Option<NodeId> {
    keys.iter()
        .find(|(_, trusted)| *trusted == key)
        .map(|(id, _)| *id)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_crypto::{KeyPurpose, NodeSecret};
    use oleaph_raft::{Member, NodeId, Settings};

    use super::{Caller, Roster, Strangers};
    use crate::{Endpoint, Store};

    #[tokio::test]
    async fn a_caller_is_whom_the_membership_lists_now_whoever_it_was() {
        let secret = |seed| NodeSecret::from_seed([seed; 32]);
        let key = |seed| secret(seed).public_key(KeyPurpose::Transport);
        let node = NodeId::new(1);
        let member = Member::new(node, secret(1));
        let loopback = "127.0.0.1:0".parse().unwrap();
        let endpoint = Endpoint::bind(loopback, member.secret(), BTreeMap::new()).unwrap();
        let peer = member.peer(endpoint.local_addr().unwrap());
        let dir = tempfile::tempdir().unwrap();
        let located = member.at(peer.addr());
        let settings = Settings::default();
        let store = Store::open(located, dir.path(), settings, endpoint.transport()).unwrap();
        store.found([(node, peer)]).unwrap();
        let memberships = store.inbox().memberships();
        let roster = Roster::new(
            BTreeMap::new(),
            memberships.clone(),
            None,
            (vec![key(3)], Strangers::TurnedAway),
        );

        let listed = Caller::Node(node);
        let gone = Caller::Node(NodeId::new(2));
        assert_eq!(roster.identify_again(listed, &key(1)), Some(listed));
        assert_eq!(roster.identify_again(gone, &key(2)), None, "left");
        assert_eq!(roster.identify_again(gone, &key(1)), Some(listed), "moved");
        let client = Some(Caller::Client);
        assert_eq!(roster.identify_again(gone, &key(3)), client, "now a client");
        assert_eq!(roster.identify_again(Caller::Client, &key(3)), client);

        let known = (vec![key(3)], Strangers::Guests);
        let open = Roster::new(BTreeMap::new(), memberships, None, known);
        assert_eq!(open.identify(&key(1)), Some(listed), "no guest");
        assert_eq!(open.identify(&key(3)), client, "nor this one");
        let guest = Some(Caller::Guest);
        assert_eq!(open.identify(&key(2)), guest);
        assert_eq!(open.identify_again(Caller::Guest, &key(2)), guest);
        assert_eq!(open.identify_again(Caller::Guest, &key(3)), client);
    }
}
