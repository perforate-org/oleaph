//! Why a replica did not do what its driver asked.

use oleaph_consensus::NodeId;

/// Why a replica took no command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NotLeader {
    /// It follows this leader.
    #[error("not the leader; {0} is")]
    Follows(NodeId),
    /// It knows no leader of its term.
    #[error("not the leader, and no leader is known")]
    Unknown,
    /// It hands its lead to this replica, which leads the next term once
    /// elected.
    #[error("hands the lead to {0}")]
    Handing(NodeId),
}

/// Why a leader hands its lead to no one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum HandError {
    /// It does not lead its term, or hands its lead over already.
    #[error(transparent)]
    NotLeader(#[from] NotLeader),
    /// The replica is itself, or no voter.
    #[error("{0} is no other voter")]
    NoVoter(NodeId),
    /// Its last change, or an entry of its own term, is not committed
    /// yet.
    #[error("the last change of members, or an entry of this term, is not committed yet")]
    Unsettled,
}

/// Why a replica cannot answer a read from its own state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ReadError {
    /// It does not lead its term.
    #[error(transparent)]
    NotLeader(#[from] NotLeader),
    /// It leads, but has not committed an entry of its term yet, or has
    /// not heard lately from a quorum that waits for it: another leader
    /// may have committed what it does not know.
    #[error("the leader is not sure yet that it is the only one")]
    Unsure,
}

/// Why a leader started no change of members.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ChangeError {
    /// It does not lead its term.
    #[error(transparent)]
    NotLeader(#[from] NotLeader),
    /// Its last change, or an entry of its own term, is not committed
    /// yet.
    #[error("the last change of members, or an entry of this term, is not committed yet")]
    Unsettled,
    /// The change leaves no voter.
    #[error("a change of members must leave a voter")]
    NoVoters,
    /// The members would stay as they are.
    #[error("the members would stay as they are")]
    Unchanged,
}

/// Why a replica founded no shard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FoundError {
    /// Its log holds entries, or a snapshot, already, or did before the
    /// members left it out.
    #[error("the replica's log holds a shard already, or did")]
    Founded,
    /// The shard would have no voter.
    #[error("a shard must have a voter")]
    NoVoters,
}

/// Why a replica put no snapshot in place of its first entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CompactError {
    /// A snapshot holds the entries up to there already.
    #[error("a snapshot holds the log up to there already")]
    Held,
    /// The log is not known committed up to there.
    #[error("the log is not known committed up to there")]
    Uncommitted,
    /// Its disk does not hold the log up to there yet.
    #[error("the disk does not hold the log up to there yet")]
    Undurable,
    /// The members left the replica out by there: should it come back, its
    /// log must say so.
    #[error("the members left the replica out by there")]
    Left,
    /// There lies among the writes on the fast path that a leader took back,
    /// before its blank entry: no log ends between them.
    #[error("a leader took back more writes right after there")]
    Opening,
}
