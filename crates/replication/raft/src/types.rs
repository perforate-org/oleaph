//! The types a replica is built from: log positions, votes and
//! memberships, besides the ids and peers every protocol shares.

use openraft::impls::leader_id_adv;

use std::time::Duration;

pub use oleaph_consensus::{NodeId, Peer};

/// When a replica's log syncs the entries it appends. Votes, truncations
/// and purges are synced at once whatever it says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Flush {
    /// Before the append returns: an entry the replica acknowledged
    /// survives a crash.
    #[default]
    EachAppend,
    /// At most this long after the append returns: a crash loses the
    /// entries since the last sync, and the replica comes back having
    /// forgotten entries it acknowledged.
    Every(Duration),
    /// As [`Flush::Every`], and the leader answers a write as soon as its
    /// own log holds it, before a quorum does: a crash of the leader may
    /// lose writes it answered. Replicas on openraft sync as
    /// [`Flush::Every`] says and answer once a write commits.
    Leader(Duration),
}

impl Flush {
    /// How often it syncs: [`Flush::Leader`] syncs as
    /// [`Flush::Every`] does.
    #[must_use]
    pub const fn syncing(self) -> Self {
        match self {
            Self::EachAppend => Self::EachAppend,
            Self::Every(period) | Self::Leader(period) => Self::Every(period),
        }
    }
}

/// Whether a replica's log still holds every entry it acknowledged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Recall {
    /// It does.
    Whole,
    /// It crashed while syncing only [`Flush::Every`] so often, and has
    /// not caught up with a leader since: entries it acknowledged may be
    /// gone.
    Forgetful,
}

/// How far a learner is from joining the quorum, as the leader sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Progress {
    /// This replica is not the leader, so it does not know.
    Unknown,
    /// The node is not in the membership.
    Stranger,
    /// The node already votes.
    Voter,
    /// The learner holds less than the leader has committed.
    Behind {
        /// The index of the last entry the learner holds, 0 for none.
        matched: u64,
        /// The index of the last entry the leader committed.
        committed: u64,
    },
    /// The learner holds everything the leader committed: it can vote
    /// without holding back commits.
    CaughtUp,
}

/// The leader id of a term: the term and the node that leads it.
pub type LeaderId = leader_id_adv::LeaderId<u64, NodeId>;
/// A position in the Raft log: the leader that wrote an entry, and its
/// index.
pub type LogId = openraft::LogId<LeaderId>;
/// A replica's vote: the leader it accepts, and whether a quorum granted
/// it.
pub type Vote = openraft::impls::Vote<LeaderId>;
/// Voters and learners, each with the [`Peer`] it is reached at.
pub type Membership = openraft::Membership<NodeId, Peer>;
/// A membership and the log position that set it.
pub type StoredMembership = openraft::StoredMembership<LeaderId, Membership>;
/// What a snapshot holds besides the state.
pub type SnapshotMeta = openraft::SnapshotMeta<LeaderId, Membership>;

/// Peers and memberships for tests.
#[cfg(test)]
pub(crate) mod testing {
    use std::collections::{BTreeMap, BTreeSet};
    use std::net::{Ipv4Addr, SocketAddr};

    use super::{Membership, NodeId, Peer};
    use oleaph_crypto::{KeyPurpose, NodeSecret};

    /// Replica `id`'s peer: a loopback address and a key from its id.
    pub(crate) fn peer(id: u64) -> Peer {
        let port = u16::try_from(id).unwrap_or(u16::MAX);
        let seed = [u8::try_from(id).unwrap_or(u8::MAX); 32];
        Peer::new(
            SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port),
            NodeSecret::from_seed(seed).public_key(KeyPurpose::Transport),
        )
    }

    /// `voters` and `learners`, each with its [`peer`].
    pub(crate) fn membership(voters: &[u64], learners: &[u64]) -> Membership {
        let voter_ids: BTreeSet<NodeId> = voters.iter().copied().map(NodeId::new).collect();
        let nodes: BTreeMap<NodeId, Peer> = voters
            .iter()
            .chain(learners)
            .map(|id| (NodeId::new(*id), peer(*id)))
            .collect();
        Membership::new(vec![voter_ids], nodes).unwrap_or_default()
    }
}
