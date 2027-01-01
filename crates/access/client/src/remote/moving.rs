//! What a client that carries a span from one shard to another asks of
//! both, as [`Call::Moving`](super::Call::Moving).
//!
//! ```text
//! asked = 1 span | 2 cutting
//! moved = 1 manifest | 2 (0 | 1 piece) | 3
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::Replicated;
use oleaph_shard::{Cutting, Manifest};
use oleaph_storage::{Parcel, ParcelDigest, Piece, Span};

use super::{DIGESTED, MOVED, MOVING, NONE, PARCELED, Reply, SOME, failed, put_count};

const MANIFEST: u8 = 1;
const PIECE: u8 = 2;
const UNREADY: u8 = 3;

/// A question about a span on its way from one shard to another, answered
/// from all the shard's leader applied. The shard need not hold the span:
/// the one it goes to is asked what it staged of it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Moving {
    /// What the shard has of the span, piece by piece.
    Manifest(Span),
    /// One piece of what it has.
    Piece(Cutting),
}

/// The answer to a question about a span on its way.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Moved {
    /// What the shard has of it.
    Manifest(Manifest),
    /// The shard cannot tell yet: partitions of its graph that go with the
    /// span are in a graph with others, see [`Hand::Apart`](oleaph_storage::Hand::Apart).
    Unready,
    /// The piece, unless it has none such any more.
    Piece(Option<Piece>),
}

impl Moving {
    /// Appends the question, tagged.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(MOVING);
        match self {
            Self::Manifest(span) => {
                out.push(MANIFEST);
                span.encode(out)
            }
            Self::Piece(cutting) => {
                out.push(PIECE);
                cutting.encode(out)
            }
        }
    }

    /// Reads what [`Moving::encode`] wrote past its tag.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            MANIFEST => Ok(Self::Manifest(Span::decode(reader)?)),
            PIECE => Ok(Self::Piece(Cutting::decode(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }

    /// The answer of `replica`, which leads its shard.
    pub(super) async fn answer(self, replica: &impl Replicated) -> Reply {
        let moved = match self {
            Self::Manifest(span) => replica
                .read(|state| Manifest::of((state.kv(), state.graph()), &span))
                .await
                .map(|manifest| {
                    let moved = |made: Option<_>| made.map_or(Moved::Unready, Moved::Manifest);
                    manifest.map(|made| made.map(moved))
                }),
            Self::Piece(cutting) => replica
                .read(|state| cutting.read((state.kv(), state.graph())))
                .await
                .map(|piece| piece.map(|cut| Ok(Moved::Piece(cut)))),
        };
        match moved {
            Ok(Ok(Ok(moved))) => Reply::Moved(Box::new(moved)),
            Ok(Ok(Err(error))) => Reply::Failed(error.to_string()),
            Ok(Err(error)) => Reply::Failed(error.to_string()),
            Err(error) => failed(error),
        }
    }
}

impl Moved {
    /// Appends the answer, tagged.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(MOVED);
        match self {
            Self::Manifest(manifest) => {
                out.push(MANIFEST);
                manifest.encode(out)
            }
            Self::Unready => {
                out.push(UNREADY);
                Ok(())
            }
            Self::Piece(piece) => {
                out.extend_from_slice(&[PIECE, u8::from(piece.is_some())]);
                piece.iter().try_for_each(|piece| piece.encode(out))
            }
        }
    }

    /// Reads what [`Moved::encode`] wrote past its tag.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            MANIFEST => Ok(Self::Manifest(Manifest::decode(reader)?)),
            UNREADY => Ok(Self::Unready),
            PIECE => match reader.read::<u8>()? {
                0 => Ok(Self::Piece(None)),
                1 => Ok(Self::Piece(Some(Piece::decode(reader)?))),
                other => Err(DecodeError::Tag(other)),
            },
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// The most digests a [`Reply::Digests`] lists: a shard that holds more
/// parcels of a span lists the first.
pub(super) const MAX_DIGESTS: usize = 1024;

/// Writes `parcel`: a tag, none or some, then the parcel.
pub(super) fn put_parcel(out: &mut Vec<u8>, parcel: Option<&Parcel>) -> io::Result<()> {
    out.push(PARCELED);
    match parcel {
        None => out.push(NONE),
        Some(parcel) => {
            out.push(SOME);
            parcel.encode(out)?;
        }
    }
    Ok(())
}

/// A [`Reply::Digests`].
pub(super) fn put_digests(out: &mut Vec<u8>, digests: &[ParcelDigest]) -> io::Result<()> {
    out.push(DIGESTED);
    put_count(out, digests.len())?;
    for digest in digests {
        out.extend_from_slice(digest.as_bytes());
    }
    Ok(())
}

/// Reads `count u32 digest[32]*`, at most [`MAX_DIGESTS`].
pub(super) fn read_digests(reader: &mut Reader<'_>) -> Result<Vec<ParcelDigest>, DecodeError> {
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MAX_DIGESTS) {
        return Err(DecodeError::Invalid);
    }
    let mut digests = Vec::new();
    for _ in 0..count {
        digests.push(ParcelDigest::new(reader.read()?));
    }
    Ok(digests)
}
