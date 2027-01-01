//! Why a procedure's operation, or the procedure, did not go on.

use oleaph_data::Malformed;

use crate::__bindings::oleaph::db::{graph, keys};

/// Why the database refused an operation: it wrote nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// The key, or a key of the range, lies under no prefix the call
    /// declares.
    #[error("the call declares no prefix of the key")]
    Undeclared,
    /// The call may not write: it runs as a query.
    #[error("the call may not write")]
    ReadOnly,
    /// The key does not hold an integer in decimal.
    #[error("the key holds no integer")]
    NotAnInteger,
    /// The sum would overflow a signed 64-bit integer.
    #[error("the sum would overflow")]
    Overflow,
    /// No app may have the name a message gives, or no daemon the one that a
    /// request is for.
    #[error("no app or daemon may have that name")]
    Misnamed,
    /// The request to a daemon takes more than 128 KiB.
    #[error("the request is too large")]
    TooLarge,
    /// A node named is not there.
    #[error("the node is not there")]
    Missing,
    /// There is no room: in a node's partition, or for another edge or label
    /// at it.
    #[error("there is no room for it")]
    Full,
    /// The property's values, or those the label's edges carry, are of
    /// another type.
    #[error("the values are of another type")]
    Mistyped,
    /// A value of the type is of a width that no property, or no edge, keeps.
    #[error("a property is 1 to 32 bytes wide, and what an edge carries 1 to 16, 20, 24, 28 or 32")]
    Unkept,
    /// The label or the property is kept for the database.
    #[error("the label or the property is reserved")]
    Reserved,
    /// The node has more edges than one operation reads, or removes.
    #[error("the node has too many edges for one operation")]
    Crowded,
    /// Another node or edge has a value that only one may have.
    #[error("another has this value, and only one may")]
    Taken,
    /// The graph refused for another reason.
    #[error("the graph refused")]
    Declined,
    /// The call may write, and only one that only reads searches.
    #[error("only a call that only reads may search")]
    Writing,
    /// There is no index to search where the call runs.
    #[error("there is no index to search")]
    Unindexed,
}

impl From<keys::Refusal> for Refusal {
    fn from(refusal: keys::Refusal) -> Self {
        match refusal {
            keys::Refusal::Undeclared => Self::Undeclared,
            keys::Refusal::ReadOnly => Self::ReadOnly,
            keys::Refusal::NotAnInteger => Self::NotAnInteger,
            keys::Refusal::Overflow => Self::Overflow,
        }
    }
}

impl From<graph::Refusal> for Refusal {
    fn from(refusal: graph::Refusal) -> Self {
        match refusal {
            graph::Refusal::ReadOnly => Self::ReadOnly,
            graph::Refusal::Missing => Self::Missing,
            graph::Refusal::Full => Self::Full,
            graph::Refusal::Mistyped => Self::Mistyped,
            graph::Refusal::Unkept => Self::Unkept,
            graph::Refusal::Reserved => Self::Reserved,
            graph::Refusal::Crowded => Self::Crowded,
            graph::Refusal::Taken => Self::Taken,
            graph::Refusal::Declined => Self::Declined,
        }
    }
}

/// Why an operation on a map or the graph did not happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The database refused it.
    #[error("refused: {0}")]
    Refused(#[from] Refusal),
    /// What a key or value held is not what its map's types say.
    #[error("malformed: {0}")]
    Malformed(#[from] Malformed),
    /// A read or a write reaches bytes that the [`Volume`](crate::Volume)
    /// does not have.
    #[error("out of the bounds of the volume")]
    OutOfBounds,
    /// A record of a [`Journal`](crate::Journal) or a [`Queue`](crate::Queue)
    /// takes more than 16 MiB.
    #[error("a record of more than 16 MiB")]
    RecordTooLong,
    /// A [`Volume`](crate::Volume) that is to be
    /// [rewritten](crate::Volume::rewrite) goes on past its first 16 MiB.
    #[error("a volume of more than 16 MiB is not rewritten at once")]
    VolumeTooLarge,
    /// A volume, a journal or a queue is in a layout that this version of the
    /// SDK does not know: a later one wrote it.
    #[error("it is kept in layout {0}, which this version of the SDK does not know")]
    UnknownLayout(u8),
    /// An edge that is to close no cycle would close one.
    #[error("the edge would close a cycle")]
    Cycle,
    /// A change that would leave something outside of the
    /// [part of the graph](crate::GraphMut::sub_graph) that was to be changed.
    #[error("it would be outside of the part of the graph")]
    Outside,
    /// More is taken at once than the [`Limit`](crate::Limit) ever lets
    /// through.
    #[error("more than the limit ever lets through")]
    BeyondLimit,
}

/// Why a procedure failed: the caller gets its bytes, and none of the
/// procedure's writes apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed(Vec<u8>);

impl Failed {
    /// A failure that says `why`.
    #[must_use]
    pub fn with(why: impl Into<Vec<u8>>) -> Self {
        Self(why.into())
    }

    /// What it says.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl From<Error> for Failed {
    fn from(error: Error) -> Self {
        Self(error.to_string().into_bytes())
    }
}

impl From<Refusal> for Failed {
    fn from(refusal: Refusal) -> Self {
        Error::from(refusal).into()
    }
}

impl From<Malformed> for Failed {
    fn from(malformed: Malformed) -> Self {
        Error::from(malformed).into()
    }
}
