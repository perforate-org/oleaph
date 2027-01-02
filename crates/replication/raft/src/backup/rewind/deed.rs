//! What an entry of a shard's log did as it played again.

use std::fmt;

use oleaph_shard::Applied;
use oleaph_storage::CommandKind;

/// What one entry did: what it was, and what came of it, if it was a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deed {
    what: What,
    applied: Option<Applied>,
}

/// What an entry of a shard's log is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum What {
    /// A command, of this kind.
    Command(CommandKind),
    /// A split of the shard.
    Split,
    /// The registry decided on a course, and the shard takes it.
    Course,
    /// The leader may answer reads up to a later moment.
    Pledge,
    /// Where a member is reached.
    Meet,
    /// Who the members are.
    Members,
    /// A write on the fast path that the shard held already, or is to hold
    /// back.
    Withheld,
    /// A command of a level that the shard is not on.
    Foreign,
    /// Nothing, by which a leader begins its term.
    Blank,
}

impl Deed {
    /// Of `what`, which answers nobody.
    pub(in crate::backup) const fn new(what: What) -> Self {
        let applied = None;
        Self { what, applied }
    }

    /// Of `what`, of which `applied` came.
    pub(super) const fn gave(what: What, applied: Applied) -> Self {
        let applied = Some(applied);
        Self { what, applied }
    }

    /// What the entry was.
    #[must_use]
    pub const fn what(&self) -> What {
        self.what
    }

    /// What came of it, which whoever proposed it was told.
    #[must_use]
    pub const fn applied(&self) -> Option<&Applied> {
        self.applied.as_ref()
    }
}

impl fmt::Display for What {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Command(kind) => return kind.fmt(f),
            Self::Split => "split",
            Self::Course => "course",
            Self::Pledge => "pledge",
            Self::Meet => "meet",
            Self::Members => "members",
            Self::Withheld => "withheld",
            Self::Foreign => "foreign",
            Self::Blank => "blank",
        })
    }
}
