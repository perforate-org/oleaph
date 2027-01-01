//! What replicas send each other to carry an image.
//!
//! ```text
//! offer = 16 | term u64 | base | footprint u128 | size u64 | parts u32 | bytes(mark)*
//! want  = 17 | term u64 | index u64 | term u64 | footprint u128 | bytes(after)
//!            | until | holds u32 | hash [32]*
//! chunk = 18 | term u64 | index u64 | term u64 | bytes(after) | what
//! take  = 19 | term u64 | index u64
//! lacks = 20 | index u64 | term u64
//! free  = 21 | term u64 | index u64
//! until = 0 | 1 bytes(mark)
//! what  = 0 bytes(end) bytes(chunk) more u8 | 1 bytes(end) hash [32] more u8 | 2
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::footprint::Footprint;
use super::{Chunk, Mark, Span};
use crate::log::{Base, put_u64s, too_long};
use crate::position::{Index, Position, Term};

const OFFER: u8 = 16;
const WANT: u8 = 17;
const CHUNK: u8 = 18;
const TAKE: u8 = 19;
const LACKS: u8 = 20;
const FREE: u8 = 21;

/// What replicas send each other to carry an image.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Transfer {
    /// The leader of `term` takes its next image once it applied its log up to
    /// `at`, and so are the others to.
    Take {
        /// The leader's term.
        term: Term,
        /// Where the image will end.
        at: Index,
    },
    /// The sender, which applied its log up to `at`, takes no image any more:
    /// it is free to take the next where the leader of `term` says.
    Free {
        /// The leader's term.
        term: Term,
        /// How far it applied its log.
        at: Index,
    },
    /// The sender has no image that ends at `at`.
    Lacks {
        /// Where the image it was asked for ends.
        at: Position,
    },
    /// The leader of `term` offers the image of its snapshot.
    Offer {
        /// The leader's term.
        term: Term,
        /// Where the snapshot ends.
        base: Base,
        /// What its machine had made of the log there.
        footprint: Footprint,
        /// About how many bytes the image takes.
        size: u64,
        /// The marks that part it.
        parts: Vec<Mark>,
    },
    /// A replica asks for the first chunks of a span of the image at `at`.
    Want {
        /// The term of the offer.
        term: Term,
        /// Where the image's snapshot ends.
        at: Position,
        /// The footprint it was offered with: an image of a machine that made
        /// something else of the log will not do.
        footprint: Footprint,
        /// The span, less what it has.
        span: Span,
        /// The hashes of chunks it has at hand.
        holds: Vec<[u8; 32]>,
    },
    /// What comes after a mark in the image at `at`.
    Chunk {
        /// The leader's term.
        term: Term,
        /// Where the image's snapshot ends.
        at: Position,
        /// The mark.
        after: Mark,
        /// What does.
        next: Next,
    },
}

/// What comes next in a span of an image.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Next {
    /// This chunk.
    Chunk(Chunk, Rest),
    /// The chunk of this hash, which ends at the mark, and which the replica
    /// said it has.
    Known(Mark, [u8; 32], Rest),
    /// Nothing: the span ends.
    Nothing,
}

/// Whether more of an answer comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rest {
    /// It does.
    Comes,
    /// It does not: the replica asks for the rest of the span.
    Waits,
}

impl Next {
    /// Where it ends, unless nothing comes.
    pub(super) const fn end(&self) -> Option<&Mark> {
        match self {
            Self::Chunk(chunk, _) => Some(&chunk.end),
            Self::Known(end, ..) => Some(end),
            Self::Nothing => None,
        }
    }

    /// Whether more of the answer comes after it.
    pub(super) const fn rest(&self) -> Rest {
        match self {
            Self::Chunk(_, rest) | Self::Known(_, _, rest) => *rest,
            Self::Nothing => Rest::Waits,
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let rest = match self {
            Self::Chunk(chunk, rest) => {
                out.push(0);
                put_bytes(out, chunk.end.as_bytes())?;
                put_bytes(out, &chunk.bytes)?;
                rest
            }
            Self::Known(end, hash, rest) => {
                out.push(1);
                put_bytes(out, end.as_bytes())?;
                out.extend_from_slice(hash);
                rest
            }
            Self::Nothing => {
                out.push(2);
                return Ok(());
            }
        };
        out.push(match rest {
            Rest::Comes => 0,
            Rest::Waits => 1,
        });
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            0 => {
                let chunk = Chunk::new(mark(reader)?, reader.bytes()?.to_vec());
                Self::Chunk(chunk, rest(reader)?)
            }
            1 => Self::Known(mark(reader)?, reader.read()?, rest(reader)?),
            2 => Self::Nothing,
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

fn put_footprint(out: &mut Vec<u8>, footprint: Footprint) {
    out.extend_from_slice(&footprint.get().to_le_bytes());
}

fn put_span(out: &mut Vec<u8>, span: &Span) -> io::Result<()> {
    put_bytes(out, span.after.as_bytes())?;
    match &span.until {
        None => out.push(0),
        Some(until) => {
            out.push(1);
            put_bytes(out, until.as_bytes())?;
        }
    }
    Ok(())
}

fn span(reader: &mut Reader<'_>) -> Result<Span, DecodeError> {
    let after = mark(reader)?;
    let until = match reader.read::<u8>()? {
        0 => None,
        1 => Some(mark(reader)?),
        other => return Err(DecodeError::Tag(other)),
    };
    Ok(Span::new(after, until))
}

fn rest(reader: &mut Reader<'_>) -> Result<Rest, DecodeError> {
    match reader.read::<u8>()? {
        0 => Ok(Rest::Comes),
        1 => Ok(Rest::Waits),
        other => Err(DecodeError::Tag(other)),
    }
}

fn mark(reader: &mut Reader<'_>) -> Result<Mark, DecodeError> {
    Ok(Mark::new(reader.bytes()?.to_vec()))
}

fn put_count(out: &mut Vec<u8>, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(|_| too_long(count))?;
    out.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

/// As many as `reader` says it holds, each as `read` reads it.
fn several<'a, T>(
    reader: &mut Reader<'a>,
    read: impl Fn(&mut Reader<'a>) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    let count: u32 = reader.read()?;
    (0..count).map(|_| read(reader)).collect()
}

impl Transfer {
    /// Whether `tag` starts a transfer rather than a core's message.
    pub(crate) const fn tags(tag: u8) -> bool {
        matches!(tag, OFFER | WANT | CHUNK | TAKE | LACKS | FREE)
    }

    /// How many bytes of the image it carries.
    pub(crate) const fn weight(&self) -> usize {
        match self {
            Self::Chunk {
                next: Next::Chunk(chunk, _),
                ..
            } => chunk.bytes.len(),
            Self::Take { .. }
            | Self::Free { .. }
            | Self::Lacks { .. }
            | Self::Offer { .. }
            | Self::Want { .. }
            | Self::Chunk { .. } => 0,
        }
    }

    /// Appends its binary form to `out`.
    ///
    /// # Errors
    ///
    /// When it names more than `u32::MAX` marks or hashes, or a chunk is
    /// longer than `u32::MAX` bytes.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Take { term, at } => {
                out.push(TAKE);
                put_u64s(out, [term.get(), at.get()]);
                Ok(())
            }
            Self::Free { term, at } => {
                out.push(FREE);
                put_u64s(out, [term.get(), at.get()]);
                Ok(())
            }
            Self::Lacks { at } => {
                out.push(LACKS);
                put_u64s(out, [at.index().get(), at.term().get()]);
                Ok(())
            }
            Self::Offer {
                term,
                base,
                footprint,
                size,
                parts,
            } => {
                out.push(OFFER);
                put_u64s(out, [term.get()]);
                base.encode(out)?;
                put_footprint(out, *footprint);
                put_u64s(out, [*size]);
                put_count(out, parts.len())?;
                parts
                    .iter()
                    .try_for_each(|part| put_bytes(out, part.as_bytes()))
            }
            Self::Want {
                term,
                at,
                footprint,
                span,
                holds,
            } => {
                out.push(WANT);
                put_at(out, *term, *at);
                put_footprint(out, *footprint);
                put_span(out, span)?;
                put_count(out, holds.len())?;
                for hash in holds {
                    out.extend_from_slice(hash);
                }
                Ok(())
            }
            Self::Chunk {
                term,
                at,
                after,
                next,
            } => {
                out.push(CHUNK);
                put_at(out, *term, *at);
                put_bytes(out, after.as_bytes())?;
                next.encode(out)
            }
        }
    }

    /// Reads a transfer that takes up all of `bytes`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when `bytes` end inside it,
    /// [`DecodeError::Trailing`] when bytes are left after it, and
    /// [`DecodeError::Tag`] for an unknown kind.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        let tag: u8 = reader.read()?;
        if tag == LACKS {
            let at = position(&mut reader)?;
            reader.finish()?;
            return Ok(Self::Lacks { at });
        }
        let term = Term::new(reader.read()?);
        let transfer = match tag {
            TAKE => Self::Take {
                term,
                at: Index::new(reader.read()?),
            },
            FREE => Self::Free {
                term,
                at: Index::new(reader.read()?),
            },
            OFFER => Self::Offer {
                term,
                base: Base::decode(&mut reader)?,
                footprint: Footprint::new(reader.read()?),
                size: reader.read()?,
                parts: several(&mut reader, mark)?,
            },
            WANT => Self::Want {
                term,
                at: position(&mut reader)?,
                footprint: Footprint::new(reader.read()?),
                span: span(&mut reader)?,
                holds: several(&mut reader, Reader::read)?,
            },
            CHUNK => Self::Chunk {
                term,
                at: position(&mut reader)?,
                after: mark(&mut reader)?,
                next: Next::decode(&mut reader)?,
            },
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(transfer)
    }
}

fn put_at(out: &mut Vec<u8>, term: Term, at: Position) {
    put_u64s(out, [term.get(), at.index().get(), at.term().get()]);
}

fn position(reader: &mut Reader<'_>) -> Result<Position, DecodeError> {
    let index = Index::new(reader.read()?);
    let term = Term::new(reader.read()?);
    Ok(Position::new(index, term))
}
