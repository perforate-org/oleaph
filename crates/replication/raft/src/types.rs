//! The types a replica is built from, besides the ids and peers every
//! protocol shares.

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
    /// lose writes it answered.
    Leader(Duration),
}

impl Flush {
    /// How long it holds appended entries before it syncs them: `None`
    /// when it syncs each append.
    #[must_use]
    pub const fn period(self) -> Option<Duration> {
        match self {
            Self::EachAppend => None,
            Self::Every(period) | Self::Leader(period) => Some(period),
        }
    }

    /// When the leader answers a write.
    pub(crate) const fn answers(self) -> Answers {
        match self {
            Self::EachAppend | Self::Every(_) => Answers::Applied,
            Self::Leader(_) => Answers::Appended,
        }
    }
}

/// When a replica answers a write of keys it leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answers {
    /// Once it applied it.
    Applied,
    /// Once it appended it, if its state tells already that it applies.
    Appended,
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
    /// Its disk lost some of its journal or its state, or held none when it
    /// started, and it does not hold all that a leader does yet: it votes
    /// for nobody, and only the others' copies count.
    Lost,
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

/// Peers for tests.
#[cfg(test)]
pub(crate) mod testing {
    use std::net::{Ipv4Addr, SocketAddr};

    use super::Peer;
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
}
