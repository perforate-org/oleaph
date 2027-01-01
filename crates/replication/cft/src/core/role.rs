//! What a replica is in its term: a follower, a candidate or the leader.

use std::collections::BTreeMap;

use oleaph_consensus::NodeId;

use super::peers::Peers;
use super::poll::Poll;
use super::witness::Gathered;
use crate::message::Plea;
use crate::position::{Incarnation, Index, Time};

/// What a replica that starts from the seed of a new shard, for the
/// first time, does at once (see [`Core::sprout`](super::Core::sprout)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sprout {
    /// It votes at once.
    Votes,
    /// It votes, and stands for election, at once: the replica on the
    /// node that led the shard the new one split from.
    Stands,
}

/// Which part a replica plays in its term.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Standing {
    /// It follows the leader of its term, once it hears from one.
    Follower,
    /// It asks whether the voters would vote for it in the next term.
    PreCandidate,
    /// It asks for votes.
    Candidate,
    /// It leads its term.
    Leader,
}

/// A leader's handing of its lead to another voter, which it does once the
/// voter's log holds all of its own, unless `until` passes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Handing {
    to: NodeId,
    until: Time,
}

impl Handing {
    /// To `to`, unless `until` passes first.
    pub(crate) const fn new(to: NodeId, until: Time) -> Self {
        Self { to, until }
    }

    /// Whom to.
    pub(crate) const fn to(self) -> NodeId {
        self.to
    }

    /// Whether it is given up by `now`.
    pub(crate) fn over(self, now: Time) -> bool {
        now >= self.until
    }
}

/// Whether a follower still waits for its leader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    /// It heard from its leader or, since it started, may yet: it votes
    /// for nobody, so that a leader's lease holds.
    Waiting,
    /// It stopped waiting itself, or was no follower.
    Over,
}

/// What a replica does in its term, and what it keeps for that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Role {
    Follower {
        leader: Option<NodeId>,
        wait: Wait,
        /// How much of the log it has from the leader of its term.
        verified: Index,
        /// How much of that it last acknowledged.
        acked: Index,
        /// The latest stamp of an append it took from the leader, which it
        /// echoes.
        stamp: Option<Time>,
    },
    PreCandidate {
        /// The voters that answered.
        poll: Poll,
    },
    Candidate {
        /// The voters that granted their vote.
        poll: Poll,
        /// What it stands on: a quorum, or every voter for a revival.
        plea: Plea,
        /// The records of writes on the fast path the voters that granted
        /// their vote hold, its own among them.
        gathered: Gathered,
    },
    Leader {
        peers: Peers,
        /// When it took the lead.
        since: Time,
        /// Where its first entry sits: the first of the writes on the fast
        /// path it took back, or else its blank entry.
        first: Index,
        /// Where its blank entry, which follows the writes on the fast path
        /// it took back, sits: it reads nothing before it commits.
        taken: Index,
        /// Whom it hands its lead to, if it does: meanwhile it takes no
        /// write and answers no read.
        handing: Option<Handing>,
        /// The incarnation it named to each replica it dismissed that has
        /// not joined since.
        dismissed: BTreeMap<NodeId, Incarnation>,
    },
}

impl Role {
    pub(crate) const fn standing(&self) -> Standing {
        match self {
            Self::Follower { .. } => Standing::Follower,
            Self::PreCandidate { .. } => Standing::PreCandidate,
            Self::Candidate { .. } => Standing::Candidate,
            Self::Leader { .. } => Standing::Leader,
        }
    }

    /// What it knows of the others, as the leader.
    pub(crate) const fn peers(&self) -> Option<&Peers> {
        match self {
            Self::Leader { peers, .. } => Some(peers),
            Self::Follower { .. } | Self::PreCandidate { .. } | Self::Candidate { .. } => None,
        }
    }

    pub(crate) const fn follower(leader: Option<NodeId>, wait: Wait) -> Self {
        Self::Follower {
            leader,
            wait,
            verified: Index::ZERO,
            acked: Index::ZERO,
            stamp: None,
        }
    }
}

/// What a replica made of a message from a leader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Heard {
    /// It follows the sender in the sender's term.
    Followed,
    /// The sender's term is over, or it is the sender's rival: it takes
    /// nothing from it.
    Stale,
}
