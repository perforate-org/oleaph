//! What a replica's disk says of its shard, apart from its log.

use oleaph_release::Course;
use std::collections::BTreeSet;

use oleaph_shard::{Shard, ShardStateOn};
use oleaph_storage::{Medium, Revision};

use crate::types::NodeId;

/// What the state says that a replica's disk holds: a replica that starts
/// again begins from there, and applies its log on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Imprint {
    shard: Shard,
    course: Course,
    revision: Revision,
}

impl Imprint {
    /// What `state` says, once it is on the disk, of a shard on `course` then.
    pub(super) fn of<M: Medium>(state: &ShardStateOn<M>, course: Course) -> Self {
        Self {
            shard: state.shard().clone(),
            course,
            revision: state.kv().revision(),
        }
    }

    /// With the members that a change at `membership` in the log settled on.
    pub(crate) fn among(self, replicas: BTreeSet<NodeId>, membership: u64) -> Footing {
        Footing {
            shard: self.shard,
            course: self.course,
            revision: self.revision,
            replicas,
            membership,
        }
    }
}

/// How far back a replica may go, and who the members are as it knows
/// them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Footing {
    shard: Shard,
    course: Course,
    revision: Revision,
    replicas: BTreeSet<NodeId>,
    membership: u64,
}

impl Footing {
    /// The shard, as it was in the state that the replica's disk holds: its
    /// keys may be fewer now.
    #[must_use]
    pub const fn shard(&self) -> &Shard {
        &self.shard
    }

    /// The course it was on in that state. Whatever the replica applies again
    /// is of that one or a later one.
    #[must_use]
    pub const fn course(&self) -> Course {
        self.course
    }

    /// The revision of the space's apps in that state. Whatever the replica
    /// applies again is of that one or a later one.
    #[must_use]
    pub const fn revision(&self) -> Revision {
        self.revision
    }

    /// The nodes with a replica, voters and learners.
    #[must_use]
    pub const fn replicas(&self) -> &BTreeSet<NodeId> {
        &self.replicas
    }

    /// The entry of the shard's log that made them the members.
    #[must_use]
    pub const fn membership(&self) -> u64 {
        self.membership
    }
}
