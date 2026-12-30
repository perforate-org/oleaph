//! A span of a shard's keys handed to another shard of its space,
//! with the partitions of the graph that go with them, while both go on
//! serving (`specs/handover/handover.qnt`).
//!
//! The change of hands is one transaction across shards: a part on the
//! shard that gives the span away and one on the shard that takes it, each
//! with a [`Handing`](crate::Handing) that names the span and its
//! [`Contents`](crate::Contents). Before it,
//! whoever carries the span has the taker open a passage for it and stages
//! there what the giver holds, a [`Piece`] at a time, and has the giver
//! hold the span still for the last of them. Those are the steps here,
//! [`Hand`].

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::across::{Deadline, Primary, TxnId};
use crate::command::two_phase::{Decisions, Way};
use crate::error::{Error, Result};
use crate::lifetime::Parcel;
use crate::span::{Span, Spans};

/// A handover of a span, as both its shards know it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    id: TxnId,
    primary: Primary,
    deadline: Deadline,
    span: Span,
}

impl Passage {
    /// The handover of `span` that the transaction `id` makes, decided at
    /// `primary`, a key its giver keeps, before `deadline`.
    #[must_use]
    pub const fn new(id: TxnId, primary: Primary, deadline: Deadline, span: Span) -> Self {
        Self {
            id,
            primary,
            deadline,
            span,
        }
    }

    /// The transaction across shards that makes it.
    #[must_use]
    pub const fn id(&self) -> TxnId {
        self.id
    }

    /// Where it is decided.
    #[must_use]
    pub const fn primary(&self) -> &Primary {
        &self.primary
    }

    /// Until when its carrier may be at work on it.
    #[must_use]
    pub const fn deadline(&self) -> Deadline {
        self.deadline
    }

    /// The span that changes hands.
    #[must_use]
    pub const fn span(&self) -> &Span {
        &self.span
    }

    /// Whether `other` is the same handover, its carrier at work until the
    /// same moment or a later one.
    pub(crate) fn is_renewed_by(&self, other: &Self) -> bool {
        self.id == other.id
            && self.primary == other.primary
            && self.span == other.span
            && self.deadline <= other.deadline
    }

    /// Appends `id u128 | primary | deadline u64 | span`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        self.id.encode(out);
        self.primary.encode(out)?;
        self.deadline.encode(out);
        self.span.encode(out)
    }

    /// Reads a passage written by [`Passage::encode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self::new(
            TxnId::decode(reader)?,
            Primary::decode(reader)?,
            Deadline::decode(reader)?,
            Span::decode(reader)?,
        ))
    }
}

/// A piece of what a span holds, as it is staged at its taker. Staged
/// again, it replaces what was staged of it before.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Piece {
    /// All that `span` holds: the values of `parcel`, or nothing.
    Keys {
        /// Part of the span that changes hands.
        span: Span,
        /// Its values.
        parcel: Option<Parcel>,
    },
    /// Every decision made on transactions whose primary key is in the span.
    Decisions(Decisions),
    /// Pages of the graph that goes with the span, as
    /// [`oleaph_graph::Partitions::chunk_from`] cuts them.
    Pages(Vec<u8>),
}

/// A step of a handover on one shard, besides its two phases.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Hand {
    /// The taker expects the span: what is staged of it is kept, unseen,
    /// until the handover is decided. A shard expects one at a time, and
    /// drops one whose deadline passed for another. Opened again with a
    /// later deadline, its carrier is at work until then; the two phases
    /// may have an earlier one, of their own.
    Open(Passage),
    /// The taker stages a piece of the span the handover opened.
    Stage(TxnId, Piece),
    /// The giver keeps the partitions of the graph that go with the span in
    /// graphs apart from those of the partitions that stay, or gets there a
    /// little further. The pieces of them can be told only then: taken again
    /// until they can.
    Apart(Passage),
    /// The giver holds the span still until the handover is decided: it
    /// takes no write there and prepares nothing, and goes on answering
    /// reads. Whoever finds it still past its deadline has the handover
    /// aborted at its primary, as any transaction.
    Still(Passage),
    /// The shard clears a little of what is left of spans it gave away, or
    /// did not take after all, and goes a little further with a graph that
    /// it writes afresh since its partitions were cut from others.
    Sweep,
}

const OPEN: u8 = 1;
const STAGE: u8 = 2;
const STILL: u8 = 3;
const SWEEP: u8 = 4;
const APART: u8 = 5;

const KEYS: u8 = 1;
const EMPTY: u8 = 2;
const DECISIONS: u8 = 3;
const PAGES: u8 = 4;

impl Hand {
    /// Whether a shard of `held` may take the step: a giver holds the span,
    /// and a taker does not hold any of it yet.
    pub(crate) fn fits(&self, held: &Spans) -> bool {
        match self {
            Self::Open(passage) => Way::Take.fits(passage.span(), held),
            Self::Apart(passage) | Self::Still(passage) => Way::Give.fits(passage.span(), held),
            Self::Stage(..) | Self::Sweep => true,
        }
    }

    /// Appends `step u8 | body`: open 1, still 3 and apart 5 a passage,
    /// stage 2 `id u128 | piece`, sweep 4 nothing.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        self.put(out).map_err(Error::too_large)
    }

    fn put(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        match self {
            Self::Open(passage) => {
                out.push(OPEN);
                passage.encode(out)
            }
            Self::Stage(id, piece) => {
                out.push(STAGE);
                id.encode(out);
                piece.encode(out)
            }
            Self::Apart(passage) => {
                out.push(APART);
                passage.encode(out)
            }
            Self::Still(passage) => {
                out.push(STILL);
                passage.encode(out)
            }
            Self::Sweep => {
                out.push(SWEEP);
                Ok(())
            }
        }
    }

    /// Reads a step written by [`Hand::encode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            OPEN => Ok(Self::Open(Passage::decode(reader)?)),
            STAGE => Ok(Self::Stage(TxnId::decode(reader)?, Piece::decode(reader)?)),
            STILL => Ok(Self::Still(Passage::decode(reader)?)),
            APART => Ok(Self::Apart(Passage::decode(reader)?)),
            SWEEP => Ok(Self::Sweep),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl Piece {
    /// Appends `kind u8 | body`: keys 1 `span | parcel`, or 2 `span` when
    /// it holds none, decisions 3, and pages 4, length prefixed.
    ///
    /// # Errors
    ///
    /// When it is too large for its prefixes.
    pub fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        match self {
            Self::Keys {
                span,
                parcel: Some(parcel),
            } => {
                out.push(KEYS);
                span.encode(out)?;
                parcel.encode(out)
            }
            Self::Keys { span, parcel: None } => {
                out.push(EMPTY);
                span.encode(out)
            }
            Self::Decisions(decisions) => {
                out.push(DECISIONS);
                decisions.encode(out)
            }
            Self::Pages(pages) => {
                out.push(PAGES);
                put_bytes(out, pages)
            }
        }
    }

    /// Reads a piece written by [`Piece::encode`].
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            KEYS => {
                let span = Span::decode(reader)?;
                let parcel = Parcel::decode(reader)?;
                if !span.contains(parcel.first()) || !span.contains(parcel.last()) {
                    return Err(DecodeError::Invalid);
                }
                Ok(Self::Keys {
                    span,
                    parcel: Some(parcel),
                })
            }
            EMPTY => Ok(Self::Keys {
                span: Span::decode(reader)?,
                parcel: None,
            }),
            DECISIONS => Ok(Self::Decisions(Decisions::decode(reader)?)),
            PAGES => Ok(Self::Pages(reader.bytes()?.to_vec())),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};

    use super::{Hand, Passage, Piece};
    use crate::across::{Deadline, Primary, TxnId};
    use crate::lifetime::{Lifetime, Parcel, Stored};
    use crate::span::{End, SpaceId, Span, Spans};

    fn span(start: &[u8], end: &[u8]) -> Span {
        Span::new(start.to_vec(), End::Before(end.to_vec())).unwrap()
    }

    #[test]
    fn a_handover_is_renewed_only_by_itself_until_later() {
        let primary = |key: &[u8]| Primary::new(SpaceId::new(1), key.to_vec());
        let passage = |id, key: &[u8], until, end: &[u8]| {
            Passage::new(
                TxnId::new(id),
                primary(key),
                Deadline::from_millis(until),
                span(b"b", end),
            )
        };
        let held = passage(1, b"a", 5, b"d");
        for (other, renews) in [
            (passage(1, b"a", 5, b"d"), true),
            (passage(1, b"a", 6, b"d"), true),
            (passage(1, b"a", 4, b"d"), false),
            (passage(2, b"a", 5, b"d"), false),
            (passage(1, b"z", 5, b"d"), false),
            (passage(1, b"a", 5, b"e"), false),
        ] {
            assert_eq!(held.is_renewed_by(&other), renews, "{other:?}");
        }
    }

    #[test]
    fn who_gives_a_span_holds_it_and_who_takes_it_does_not() {
        let passage = Passage::new(
            TxnId::new(1),
            Primary::new(SpaceId::new(1), b"a".to_vec()),
            Deadline::from_millis(5),
            span(b"b", b"d"),
        );
        let [holds, not] = [span(b"a", b"e"), span(b"d", b"e")].map(Spans::from);
        for (step, fits) in [
            (Hand::Open(passage.clone()), [false, true]),
            (Hand::Apart(passage.clone()), [true, false]),
            (Hand::Still(passage), [true, false]),
            (Hand::Sweep, [true, true]),
        ] {
            assert_eq!([&holds, &not].map(|held| step.fits(held)), fits, "{step:?}");
        }
    }

    #[test]
    fn a_piece_holds_only_keys_of_its_span() {
        let read = |keys: &[&[u8]]| {
            let stored = Stored::new(b"v", Lifetime::Lasting);
            let entries = keys.iter().map(|key| (key.to_vec(), stored.encode()));
            let piece = Piece::Keys {
                span: span(b"b", b"d"),
                parcel: Parcel::of(entries.collect()),
            };
            let mut bytes = Vec::new();
            piece.encode(&mut bytes).unwrap();
            Piece::decode(&mut Reader::new(&bytes)).map(|decoded| decoded == piece)
        };
        assert_eq!(read(&[b"b", b"c"]), Ok(true));
        assert_eq!(read(&[]), Ok(true));
        assert_eq!(read(&[b"a", b"c"]), Err(DecodeError::Invalid), "below");
        assert_eq!(read(&[b"b", b"d"]), Err(DecodeError::Invalid), "past");
    }
}
