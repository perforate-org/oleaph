//! What applying a change answers its sender, and how it travels.
//!
//! ```text
//! answer  = 1 added u64(vertex) | 2 linked | 3 unlinked (1 gone | 2 absent)
//!         | 4 refused refusal | 5 valued (1 value | 2 absent)
//!         | 6 labeled (1 new | 2 already) | 7 unlabeled (1 gone | 2 absent)
//!         | 8 removed
//! ```
//!
//! `value` is as [`PropertyValue`]'s module writes it, and `refusal` as
//! [`Refusal`]'s.

use oleaph_codec::{DecodeError, Reader};

use crate::id::GlobalVertexId;
use crate::intent::{Act, EdgeIntent};
use crate::partitions::{Applied, Error, Labeled, Removed};
use crate::refusal::Refusal;
use crate::value::PropertyValue;

const ADDED: u8 = 1;
const LINKED: u8 = 2;
const UNLINKED: u8 = 3;
const REFUSED: u8 = 4;
const VALUED: u8 = 5;
const LABELED: u8 = 6;
const UNLABELED: u8 = 7;
const REMOVED: u8 = 8;

const GONE: u8 = 1;
const ABSENT: u8 = 2;

const NEW: u8 = 1;
const ALREADY: u8 = 2;

const VALUE: u8 = 1;
const NO_VALUE: u8 = 2;

/// What applying a change did, as its sender is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Answer {
    /// It applied.
    Applied(Applied),
    /// It did not, and changed nothing.
    Refused(Refusal),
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
            Ok(Act::Link(..)) => Self::Applied(Applied::Linked),
            Ok(Act::Unlink(_)) => Self::Applied(Applied::Unlinked(Removed::Gone)),
            Err(Refusal::Absent) => Self::Applied(Applied::Unlinked(Removed::Absent)),
            Err(refusal) => Self::Refused(refusal),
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
            Self::Applied(Applied::Removed) => out.push(REMOVED),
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
            REMOVED => Self::Applied(Applied::Removed),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::Vgp;
    use crate::refusal::Failure;
    use crate::value::tests::values;
    use lara_graph::NodeId;
    use proptest::prelude::*;

    fn vertices() -> impl Strategy<Value = GlobalVertexId> {
        (0..Vgp::COUNT, any::<u32>())
            .prop_map(|(vgp, node)| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(node)))
    }

    fn vgps() -> impl Strategy<Value = Vgp> {
        (0..Vgp::COUNT).prop_map(Vgp::new)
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
            Just(Refusal::Present),
            Just(Refusal::TooMuch),
            vertices().prop_map(Refusal::Ghost),
            vertices().prop_map(Refusal::Scattered),
            vertices().prop_map(Refusal::Crowded),
            (vgps(), failure).prop_map(|(vgp, failure)| Refusal::Failed { vgp, failure }),
        ];
        prop_oneof![
            vertices().prop_map(|vertex| Answer::Applied(Applied::Added(vertex))),
            Just(Answer::Applied(Applied::Linked)),
            Just(Answer::Applied(Applied::Removed)),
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
