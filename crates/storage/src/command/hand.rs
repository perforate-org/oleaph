//! A span of a shard's keys handed to another shard of its namespace,
//! with the partitions of the graph that go with them, while both go on
//! serving (`specs/handover/handover.qnt`).
//!
//! The change of hands is one transaction across shards: a part on the
//! shard that gives the span away and one on the shard that takes it, each
//! with a [`Handing`] that names the span and its [`Contents`]. Before it,
//! whoever carries the span has the taker open a passage for it and stages
//! there what the giver holds, a [`Piece`] at a time, and has the giver
//! hold the span still for the last of them. Those are the steps here,
//! [`Hand`].

use std::fmt;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::across::{Deadline, Primary, TxnId};
use crate::error::{Error, Result};
use crate::span::{Span, Spans};
use crate::state::{Decisions, Parcel};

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
    /// Pages of a partition that goes with the span, as
    /// [`oleaph_graph::Partitions::chunk_from`] cuts them.
    Pages(Vec<u8>),
}

/// A step of a handover on one shard, besides its two phases.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Hand {
    /// The taker expects the span: what is staged of it is kept, unseen,
    /// until the handover is decided. A shard expects one at a time, and
    /// drops one whose deadline passed for another.
    Open(Passage),
    /// The taker stages a piece of the span the handover opened.
    Stage(TxnId, Piece),
    /// The giver holds the span still until the handover is decided: it
    /// takes no write there and prepares nothing, and goes on answering
    /// reads. Whoever finds it still past its deadline has the handover
    /// aborted at its primary, as any transaction.
    Still(Passage),
    /// The shard clears a little of what is left of spans it gave away, or
    /// did not take after all.
    Sweep,
}

const OPEN: u8 = 1;
const STAGE: u8 = 2;
const STILL: u8 = 3;
const SWEEP: u8 = 4;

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
            Self::Still(passage) => Way::Give.fits(passage.span(), held),
            Self::Stage(..) | Self::Sweep => true,
        }
    }

    /// Appends `step u8 | body`: open 1 and still 3 a passage, stage 2
    /// `id u128 | piece`, sweep 4 nothing. A piece is `kind u8 | body`:
    /// keys 1 `span | parcel`, or 2 `span` when it holds none, decisions
    /// 3, and pages 4, length prefixed.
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
                piece.put(out)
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
            STAGE => Ok(Self::Stage(TxnId::decode(reader)?, Piece::take(reader)?)),
            STILL => Ok(Self::Still(Passage::decode(reader)?)),
            SWEEP => Ok(Self::Sweep),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl Piece {
    fn put(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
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

    fn take(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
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

/// Which way a span changes hands on a shard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a span leaves a shard or comes to it: there is no third way"
)]
pub enum Way {
    /// The shard gives it away.
    Give,
    /// It takes it.
    Take,
}

impl Way {
    /// Whether `span` may change hands so on a shard of `held`: a giver
    /// holds all of it, and a taker none of it yet.
    fn fits(self, span: &Span, held: &Spans) -> bool {
        match self {
            Self::Give => held.holds(Bound::Included(span.start()), span.end().bound()),
            Self::Take => held.within(&Spans::from(span)).is_empty(),
        }
    }
}

/// What a part of a transaction across shards does to the span that
/// changes hands: a shard prepares it only if it holds, or staged, just
/// the contents it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handing {
    way: Way,
    span: Span,
    contents: Contents,
}

const GIVE: u8 = 1;
const TAKE: u8 = 2;

impl Handing {
    /// `span`, which holds `contents`, changes hands `way`.
    #[must_use]
    pub const fn new(way: Way, span: Span, contents: Contents) -> Self {
        Self {
            way,
            span,
            contents,
        }
    }

    /// Whether the shard gives or takes it.
    #[must_use]
    pub const fn way(&self) -> Way {
        self.way
    }

    /// The span.
    #[must_use]
    pub const fn span(&self) -> &Span {
        &self.span
    }

    /// What it holds.
    #[must_use]
    pub const fn contents(&self) -> Contents {
        self.contents
    }

    /// Whether a shard of `held` may prepare it.
    pub(crate) fn fits(&self, held: &Spans) -> bool {
        self.way.fits(&self.span, held)
    }

    /// Appends `way u8 | span | contents [32]`: give 1, take 2.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> std::io::Result<()> {
        out.push(match self.way {
            Way::Give => GIVE,
            Way::Take => TAKE,
        });
        self.span.encode(out)?;
        out.extend_from_slice(&self.contents.0);
        Ok(())
    }

    /// Reads one written by [`Handing::encode`], after its first byte,
    /// `way`.
    pub(crate) fn decode(way: u8, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let way = match way {
            GIVE => Way::Give,
            TAKE => Way::Take,
            other => return Err(DecodeError::Tag(other)),
        };
        let span = Span::decode(reader)?;
        Ok(Self::new(way, span, Contents(reader.read()?)))
    }
}

/// The digest of all that a span holds on a shard: its values, the
/// decisions kept there, its partitions, and the apps it is served with.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Contents([u8; 32]);

impl Contents {
    /// The digest whose bytes are `bytes`.
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl fmt::Debug for Contents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [first, second, ..] = self.0;
        write!(f, "Contents({first:02x}{second:02x})")
    }
}

/// Why a shard did not take a step of a handover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unhanded {
    /// It expects no span of that handover, or not that part of it.
    #[error("the shard expects no such span")]
    Unexpected,
    /// The span does not hold what the part says.
    #[error("the span does not hold what it was said to")]
    Unlike,
    /// An app has something of its own there: a message it took, or an
    /// answer it awaits.
    #[error("an app is at work in the span")]
    Busy,
    /// The shard can neither give nor take it: it would be left with no
    /// key, or decides the handover in the span itself.
    #[error("the span cannot change hands")]
    Unfit,
}

impl Unhanded {
    /// Appends 1 to 4, in the order above.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        out.push(match self {
            Self::Unexpected => 1,
            Self::Unlike => 2,
            Self::Busy => 3,
            Self::Unfit => 4,
        });
    }

    /// Reads one written by [`Unhanded::encode`].
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            1 => Ok(Self::Unexpected),
            2 => Ok(Self::Unlike),
            3 => Ok(Self::Busy),
            4 => Ok(Self::Unfit),
            other => Err(DecodeError::Tag(other)),
        }
    }
}
