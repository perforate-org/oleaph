//! Why the partitions refuse a change or a read, and how it travels.
//!
//! ```text
//! refusal = 1 unheld u32(vgp) | 2 held u32(vgp) | 3 reserved-label
//!         | 4 ghost u64(vertex) | 5 failed u32(vgp) failure | 6 absent
//!         | 7 reserved-property | 8 scattered u64(vertex)
//!         | 9 crowded u64(vertex) | 10 present | 11 too-much
//! failure = 1 full | 2 missing | 3 damaged | 4 refused | 5 mistyped
//! ```

use oleaph_codec::{DecodeError, Reader};

use crate::id::{GlobalVertexId, Vgp};

const UNHELD: u8 = 1;
const HELD: u8 = 2;
const RESERVED_LABEL: u8 = 3;
const GHOST: u8 = 4;
const FAILED: u8 = 5;
const NO_EDGE: u8 = 6;
const RESERVED_PROPERTY: u8 = 7;
const SCATTERED: u8 = 8;
const CROWDED: u8 = 9;
const ONE_EDGE: u8 = 10;
const TOO_MUCH: u8 = 11;

const FULL: u8 = 1;
const MISSING: u8 = 2;
const DAMAGED: u8 = 3;
const DECLINED: u8 = 4;
const MISTYPED: u8 = 5;

/// Why a change did not apply: an [`Error`](crate::Error) as it travels, its graph's
/// reason told by kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// See [`Error::Unheld`](crate::Error::Unheld).
    #[error("{0} is not held here")]
    Unheld(Vgp),
    /// See [`Error::Held`](crate::Error::Held).
    #[error("{0} is already held here")]
    Held(Vgp),
    /// See [`Error::ReservedLabel`](crate::Error::ReservedLabel).
    #[error("the label is kept for the database")]
    ReservedLabel,
    /// See [`Error::ReservedProperty`](crate::Error::ReservedProperty).
    #[error("the property is kept for the database")]
    ReservedProperty,
    /// See [`Error::Ghost`](crate::Error::Ghost).
    #[error("{0} is a ghost, not a vertex")]
    Ghost(GlobalVertexId),
    /// See [`Error::Graph`](crate::Error::Graph).
    #[error("{vgp}: {failure}")]
    Failed {
        /// The partition.
        vgp: Vgp,
        /// What kind of refusal its graph gave.
        failure: Failure,
    },
    /// See [`Error::Absent`](crate::Error::Absent).
    #[error("there is no such edge")]
    Absent,
    /// See [`Error::Present`](crate::Error::Present).
    #[error("there is such an edge already")]
    Present,
    /// See [`Error::Scattered`](crate::Error::Scattered).
    #[error("{0} has edges beyond the partitions it would be removed from")]
    Scattered(GlobalVertexId),
    /// See [`Error::Crowded`](crate::Error::Crowded).
    #[error("{0} has too many edges to be removed at once")]
    Crowded(GlobalVertexId),
    /// The edges that are asked for take more memory than is read at once.
    #[error("the edges are too many to be read at once")]
    TooMuch,
}

/// What kind of refusal a partition's graph gave.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Failure {
    /// It is full: of memory, node ids, or edges or labels at a node.
    #[error("it is full")]
    Full,
    /// A vertex named is not there.
    #[error("a vertex named is not there")]
    Missing,
    /// Its bytes are not what it wrote.
    #[error("it is damaged")]
    Damaged,
    /// The property's values, or those the label's edges carry, are of
    /// another type there, or the edges carry none.
    #[error("its values there are of another type")]
    Mistyped,
    /// It refused for another reason.
    #[error("it refused")]
    Declined,
}

impl From<lara_graph::Error> for Failure {
    fn from(error: lara_graph::Error) -> Self {
        use lara_graph::Error as E;
        match error {
            E::OutOfMemory(_)
            | E::AddressSpaceExhausted
            | E::NodeIdsExhausted
            | E::TooManyKeys
            | E::BucketFull
            | E::TooManyLabels
            | E::TooManyEdges => Self::Full,
            E::UnknownNode | E::Deleting | E::Deleted => Self::Missing,
            E::Corrupt => Self::Damaged,
            E::WrongWidth | E::WrongKind | E::LabelInUse => Self::Mistyped,
            E::NotDeleting | E::NotEmpty | E::UndeclaredColumn | E::ColumnWidthConflict | _ => {
                Self::Declined
            }
        }
    }
}

impl Refusal {
    /// Whether it says that there is no such vertex as a read named, whose
    /// partition would be held here.
    #[must_use]
    pub const fn is_no_vertex(self) -> bool {
        matches!(
            self,
            Self::Unheld(_)
                | Self::Ghost(_)
                | Self::Failed {
                    failure: Failure::Missing,
                    ..
                }
        )
    }

    /// Appends the refusal as the module docs write it.
    pub fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Unheld(vgp) => put_vgp(out, UNHELD, vgp),
            Self::Held(vgp) => put_vgp(out, HELD, vgp),
            Self::ReservedLabel => out.push(RESERVED_LABEL),
            Self::ReservedProperty => out.push(RESERVED_PROPERTY),
            Self::Absent => out.push(NO_EDGE),
            Self::Present => out.push(ONE_EDGE),
            Self::TooMuch => out.push(TOO_MUCH),
            Self::Ghost(vertex) => put_vertex(out, GHOST, vertex),
            Self::Scattered(vertex) => put_vertex(out, SCATTERED, vertex),
            Self::Crowded(vertex) => put_vertex(out, CROWDED, vertex),
            Self::Failed { vgp, failure } => {
                put_vgp(out, FAILED, vgp);
                out.push(match failure {
                    Failure::Full => FULL,
                    Failure::Missing => MISSING,
                    Failure::Damaged => DAMAGED,
                    Failure::Declined => DECLINED,
                    Failure::Mistyped => MISTYPED,
                });
            }
        }
    }

    /// Takes one refusal off the front of `reader`.
    ///
    /// # Errors
    ///
    /// As [`Answer::decode`](crate::Answer::decode).
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            UNHELD => Self::Unheld(Vgp::decode(reader)?),
            HELD => Self::Held(Vgp::decode(reader)?),
            RESERVED_LABEL => Self::ReservedLabel,
            RESERVED_PROPERTY => Self::ReservedProperty,
            NO_EDGE => Self::Absent,
            ONE_EDGE => Self::Present,
            TOO_MUCH => Self::TooMuch,
            GHOST => Self::Ghost(GlobalVertexId::decode(reader)?),
            SCATTERED => Self::Scattered(GlobalVertexId::decode(reader)?),
            CROWDED => Self::Crowded(GlobalVertexId::decode(reader)?),
            FAILED => Self::Failed {
                vgp: Vgp::decode(reader)?,
                failure: match reader.read::<u8>()? {
                    FULL => Failure::Full,
                    MISSING => Failure::Missing,
                    DAMAGED => Failure::Damaged,
                    DECLINED => Failure::Declined,
                    MISTYPED => Failure::Mistyped,
                    other => return Err(DecodeError::Tag(other)),
                },
            },
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

fn put_vertex(out: &mut Vec<u8>, tag: u8, vertex: GlobalVertexId) {
    out.push(tag);
    out.extend_from_slice(&vertex.to_bits().to_le_bytes());
}

fn put_vgp(out: &mut Vec<u8>, tag: u8, vgp: Vgp) {
    out.push(tag);
    vgp.encode(out);
}
