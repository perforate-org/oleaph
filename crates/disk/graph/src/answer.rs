//! What applying a change answers its sender, and how it travels.
//!
//! ```text
//! answer  = 1 added u64(vertex) | 2 linked | 3 unlinked (1 gone | 2 absent)
//!         | 4 refused refusal | 5 valued (1 value | 2 absent)
//!         | 6 labeled (1 new | 2 already) | 7 unlabeled (1 gone | 2 absent)
//! refusal = 1 unheld u16(vgp) | 2 held u16(vgp) | 3 reserved-label
//!         | 4 ghost u64(vertex) | 5 failed u16(vgp) failure | 6 absent
//!         | 7 reserved-property
//! failure = 1 full | 2 missing | 3 damaged | 4 refused | 5 mistyped
//! ```
//!
//! `value` is as [`PropertyValue`]'s module writes it.

use oleaph_codec::{DecodeError, Reader};

use crate::id::{GlobalVertexId, Vgp};
use crate::intent::{Act, EdgeIntent};
use crate::partitions::{Applied, Error, Labeled, Removed};
use crate::value::PropertyValue;

const ADDED: u8 = 1;
const LINKED: u8 = 2;
const UNLINKED: u8 = 3;
const REFUSED: u8 = 4;
const VALUED: u8 = 5;
const LABELED: u8 = 6;
const UNLABELED: u8 = 7;

const GONE: u8 = 1;
const ABSENT: u8 = 2;

const NEW: u8 = 1;
const ALREADY: u8 = 2;

const VALUE: u8 = 1;
const NO_VALUE: u8 = 2;

const UNHELD: u8 = 1;
const HELD: u8 = 2;
const RESERVED_LABEL: u8 = 3;
const GHOST: u8 = 4;
const FAILED: u8 = 5;
const NO_EDGE: u8 = 6;
const RESERVED_PROPERTY: u8 = 7;

const FULL: u8 = 1;
const MISSING: u8 = 2;
const DAMAGED: u8 = 3;
const DECLINED: u8 = 4;
const MISTYPED: u8 = 5;

/// What applying a change did, as its sender is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Answer {
    /// It applied.
    Applied(Applied),
    /// It did not, and changed nothing.
    Refused(Refusal),
}

/// Why a change did not apply: an [`Error`] as it travels, its graph's
/// reason told by kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// See [`Error::Unheld`].
    #[error("{0} is not held here")]
    Unheld(Vgp),
    /// See [`Error::Held`].
    #[error("{0} is already held here")]
    Held(Vgp),
    /// See [`Error::ReservedLabel`].
    #[error("the ghost label is reserved")]
    ReservedLabel,
    /// See [`Error::ReservedProperty`].
    #[error("the ghosts' property is reserved")]
    ReservedProperty,
    /// See [`Error::Ghost`].
    #[error("{0} is a ghost, not a vertex")]
    Ghost(GlobalVertexId),
    /// See [`Error::Graph`].
    #[error("{vgp}: {failure}")]
    Failed {
        /// The partition.
        vgp: Vgp,
        /// What kind of refusal its graph gave.
        failure: Failure,
    },
    /// See [`Error::Absent`].
    #[error("there is no such edge")]
    Absent,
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

impl From<Result<Applied, Error>> for Answer {
    fn from(result: Result<Applied, Error>) -> Self {
        match result {
            Ok(applied) => Self::Applied(applied),
            Err(error) => Self::Refused(error.into()),
        }
    }
}

/// What a transaction across shards that changed an edge comes to: a change
/// that finds no edge to remove applied, as on one shard.
impl From<Result<EdgeIntent, Refusal>> for Answer {
    fn from(result: Result<EdgeIntent, Refusal>) -> Self {
        match result.map(|intent| intent.act()) {
            Ok(Act::Link(_)) => Self::Applied(Applied::Linked),
            Ok(Act::Unlink) => Self::Applied(Applied::Unlinked(Removed::Gone)),
            Err(Refusal::Absent) => Self::Applied(Applied::Unlinked(Removed::Absent)),
            Err(refusal) => Self::Refused(refusal),
        }
    }
}

impl From<Error> for Refusal {
    fn from(error: Error) -> Self {
        match error {
            Error::Unheld(vgp) => Self::Unheld(vgp),
            Error::Held(vgp) => Self::Held(vgp),
            Error::ReservedLabel => Self::ReservedLabel,
            Error::ReservedProperty => Self::ReservedProperty,
            Error::Ghost(vertex) => Self::Ghost(vertex),
            Error::Absent => Self::Absent,
            Error::Graph { vgp, source } => Self::Failed {
                vgp,
                failure: source.into(),
            },
        }
    }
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

impl Answer {
    /// Appends the answer as the module docs write it.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Applied(Applied::Added(vertex)) => {
                out.push(ADDED);
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
            }
            Self::Applied(Applied::Linked) => out.push(LINKED),
            Self::Applied(Applied::Unlinked(removed)) => {
                out.extend_from_slice(&[UNLINKED, removed.tag()]);
            }
            Self::Applied(Applied::Valued(was)) => {
                out.push(VALUED);
                if let Some(was) = was {
                    out.push(VALUE);
                    was.encode(out);
                } else {
                    out.push(NO_VALUE);
                }
            }
            Self::Applied(Applied::Labeled(labeled)) => {
                out.push(LABELED);
                out.push(match labeled {
                    Labeled::New => NEW,
                    Labeled::Already => ALREADY,
                });
            }
            Self::Applied(Applied::Unlabeled(removed)) => {
                out.extend_from_slice(&[UNLABELED, removed.tag()]);
            }
            Self::Refused(refusal) => {
                out.push(REFUSED);
                refusal.encode(out);
            }
        }
    }

    /// Takes one answer off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Tag`] for an answer this build does not know,
    /// [`DecodeError::Invalid`] for a vertex with a reserved bit set, and
    /// [`DecodeError::Truncated`] when the input ends inside the answer.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            ADDED => Self::Applied(Applied::Added(GlobalVertexId::decode(reader)?)),
            LINKED => Self::Applied(Applied::Linked),
            UNLINKED => Self::Applied(Applied::Unlinked(Removed::decode(reader)?)),
            VALUED => Self::Applied(Applied::Valued(match reader.read::<u8>()? {
                VALUE => Some(PropertyValue::decode(reader)?),
                NO_VALUE => None,
                other => return Err(DecodeError::Tag(other)),
            })),
            LABELED => Self::Applied(Applied::Labeled(match reader.read::<u8>()? {
                NEW => Labeled::New,
                ALREADY => Labeled::Already,
                other => return Err(DecodeError::Tag(other)),
            })),
            UNLABELED => Self::Applied(Applied::Unlabeled(Removed::decode(reader)?)),
            REFUSED => Self::Refused(Refusal::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

impl Removed {
    /// The byte it travels as.
    const fn tag(self) -> u8 {
        match self {
            Self::Gone => GONE,
            Self::Absent => ABSENT,
        }
    }

    /// Takes one off the front of `reader`.
    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            GONE => Ok(Self::Gone),
            ABSENT => Ok(Self::Absent),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl Refusal {
    /// Appends the refusal as the module docs write it.
    pub fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Unheld(vgp) => put_vgp(out, UNHELD, vgp),
            Self::Held(vgp) => put_vgp(out, HELD, vgp),
            Self::ReservedLabel => out.push(RESERVED_LABEL),
            Self::ReservedProperty => out.push(RESERVED_PROPERTY),
            Self::Absent => out.push(NO_EDGE),
            Self::Ghost(vertex) => {
                out.push(GHOST);
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
            }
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
    /// As [`Answer::decode`].
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            UNHELD => Self::Unheld(Vgp::new(reader.read::<u16>()?)),
            HELD => Self::Held(Vgp::new(reader.read::<u16>()?)),
            RESERVED_LABEL => Self::ReservedLabel,
            RESERVED_PROPERTY => Self::ReservedProperty,
            NO_EDGE => Self::Absent,
            GHOST => Self::Ghost(GlobalVertexId::decode(reader)?),
            FAILED => Self::Failed {
                vgp: Vgp::new(reader.read::<u16>()?),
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

fn put_vgp(out: &mut Vec<u8>, tag: u8, vgp: Vgp) {
    out.push(tag);
    out.extend_from_slice(&vgp.get().to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::tests::values;
    use lara_graph::NodeId;
    use proptest::prelude::*;

    fn vertices() -> impl Strategy<Value = GlobalVertexId> {
        (any::<u16>(), any::<u32>())
            .prop_map(|(vgp, node)| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node)))
    }

    fn vgps() -> impl Strategy<Value = Vgp> {
        any::<u16>().prop_map(Vgp::new)
    }

    fn answers() -> impl Strategy<Value = Answer> {
        let failure = prop_oneof![
            Just(Failure::Full),
            Just(Failure::Missing),
            Just(Failure::Damaged),
            Just(Failure::Declined),
            Just(Failure::Mistyped),
        ];
        let refusal = prop_oneof![
            vgps().prop_map(Refusal::Unheld),
            vgps().prop_map(Refusal::Held),
            Just(Refusal::ReservedLabel),
            Just(Refusal::ReservedProperty),
            Just(Refusal::Absent),
            vertices().prop_map(Refusal::Ghost),
            (vgps(), failure).prop_map(|(vgp, failure)| Refusal::Failed { vgp, failure }),
        ];
        prop_oneof![
            vertices().prop_map(|vertex| Answer::Applied(Applied::Added(vertex))),
            Just(Answer::Applied(Applied::Linked)),
            Just(Answer::Applied(Applied::Unlinked(Removed::Gone))),
            Just(Answer::Applied(Applied::Unlinked(Removed::Absent))),
            proptest::option::of(values()).prop_map(|was| Answer::Applied(Applied::Valued(was))),
            Just(Answer::Applied(Applied::Labeled(Labeled::New))),
            Just(Answer::Applied(Applied::Labeled(Labeled::Already))),
            Just(Answer::Applied(Applied::Unlabeled(Removed::Gone))),
            Just(Answer::Applied(Applied::Unlabeled(Removed::Absent))),
            refusal.prop_map(Answer::Refused),
        ]
    }

    proptest! {
        #[test]
        fn round_trips(answer in answers()) {
            let mut out = Vec::new();
            answer.encode(&mut out);
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Answer::decode(&mut reader)?, answer);
            reader.finish()?;
        }

        #[test]
        fn any_bytes_decode_or_fail(bytes in proptest::collection::vec(any::<u8>(), 0..24)) {
            let mut reader = Reader::new(&bytes);
            if let Ok(answer) = Answer::decode(&mut reader) {
                let mut out = Vec::new();
                answer.encode(&mut out);
                prop_assert!(bytes.starts_with(&out));
            }
        }
    }

    #[test]
    fn a_graph_refusal_travels_by_kind() {
        let vgp = Vgp::new(3);
        let answer = Answer::from(Err::<Applied, _>(Error::Graph {
            vgp,
            source: lara_graph::Error::UnknownNode,
        }));
        assert_eq!(
            answer,
            Answer::Refused(Refusal::Failed {
                vgp,
                failure: Failure::Missing
            })
        );
        assert_eq!(Failure::from(lara_graph::Error::BucketFull), Failure::Full);
        assert_eq!(Failure::from(lara_graph::Error::Corrupt), Failure::Damaged);
        assert_eq!(
            Failure::from(lara_graph::Error::LabelInUse),
            Failure::Mistyped
        );
        assert_eq!(
            Failure::from(lara_graph::Error::NotDeleting),
            Failure::Declined
        );
    }
}
