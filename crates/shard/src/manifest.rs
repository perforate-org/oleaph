//! What a span of a shard's keys holds, piece by piece, to hand it to
//! another shard: the giver and the taker both make it, of what they hold
//! and staged, and the span changes hands only when the two are the same.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::{Mark, Vgp};
use oleaph_storage::group::Slots;
use oleaph_storage::{Belongings, Contents, Keys, ParcelDigest, Piece, Span, Tile};

use crate::state::Reading;

/// The context of a manifest's digest.
const CONTENTS: &str = "oleaph 2026-12 contents of a span";

/// What a span holds: see the module docs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The span cut into runs of keys.
    tiles: Vec<Tile>,
    /// The partitions cut into runs of pages, with the digest of each.
    chunks: Vec<(Mark, [u8; 32])>,
    belongings: Belongings,
}

impl Manifest {
    /// What `span` holds in `state`, whether it holds the span or has it on
    /// its way in.
    ///
    /// # Errors
    ///
    /// The outer error when the medium fails, and the inner one when a key
    /// or a value is too long for its prefix.
    pub fn of<M: Keys>(state: Reading<'_, M>, span: &Span) -> Result<io::Result<Self>, M::Error> {
        let tiles = state.kv().moving().tiles(span)?;
        Ok(tiles.and_then(|tiles| {
            let chunks = Slots::of(span).map_or_else(Vec::new, |slots| {
                let (first, last) = (slots.first().get(), slots.last().get());
                state.graph().digests(Vgp::new(first), Vgp::new(last))
            });
            Ok(Self {
                tiles,
                chunks,
                belongings: state.kv().moving().belongings(span)?,
            })
        }))
    }

    /// The digest of it all.
    #[must_use]
    pub fn contents(&self) -> Contents {
        let mut hasher = blake3::Hasher::new_derive_key(CONTENTS);
        // Writing to a hasher does not fail, and its keys were each read off
        // a prefix that holds their length.
        self.encode(&mut hasher).unwrap_or_default();
        Contents::new(*hasher.finalize().as_bytes())
    }

    /// What a shard that has `staged` of the span still has to be sent for
    /// it to hold this.
    #[must_use]
    pub fn missing(&self, staged: &Self) -> Vec<Missing> {
        let there = staged.tiles.iter().map(|tile| (tile.span().start(), tile));
        let there: BTreeMap<&[u8], &Tile> = there.collect();
        let tiles = self.tiles.iter();
        let tiles = tiles.filter(|tile| there.get(tile.span().start()) != Some(tile));
        let had: BTreeSet<&(Mark, [u8; 32])> = staged.chunks.iter().collect();
        let decisions = self.belongings.decisions();
        let decided = (decisions != staged.belongings.decisions())
            .then(|| Missing::Whole(Piece::Decisions(decisions.clone())));
        let keys = tiles.map(|tile| match tile.digest() {
            Some(_) => Missing::Keys(tile.span().clone()),
            None => Missing::Whole(Piece::Keys {
                span: tile.span().clone(),
                parcel: None,
            }),
        });
        let pages = self.chunks.iter().filter(|chunk| !had.contains(chunk));
        keys.chain(pages.map(|(from, _)| Missing::Pages(*from)))
            .chain(decided)
            .collect()
    }

    /// Writes `tiles u32 | (span | digest)* | chunks u32 | (vgp u16 | page
    /// u32 | digest [32])* | belongings`, the digest of a tile tag 0 for
    /// none, or 1 and its 32 bytes, and the belongings as
    /// [`Belongings::encode`] does.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are too many or a key is too long for its
    /// prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        put_count(out, self.tiles.len())?;
        for tile in &self.tiles {
            tile.span().encode(out)?;
            match tile.digest() {
                None => out.write_all(&[0])?,
                Some(digest) => {
                    out.write_all(&[1])?;
                    out.write_all(digest.as_bytes())?;
                }
            }
        }
        put_count(out, self.chunks.len())?;
        for (from, digest) in &self.chunks {
            let mut at = Vec::new();
            from.encode(&mut at);
            out.write_all(&at)?;
            out.write_all(digest)?;
        }
        self.belongings.encode(out)
    }

    /// Reads a manifest written by [`Manifest::encode`].
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut tiles = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let span = Span::decode(reader)?;
            let digest = match reader.read::<u8>()? {
                0 => None,
                1 => Some(ParcelDigest::new(reader.read()?)),
                other => return Err(DecodeError::Tag(other)),
            };
            tiles.push(Tile::new(span, digest));
        }
        let mut chunks = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            chunks.push((Mark::decode(reader)?, reader.read()?));
        }
        Ok(Self {
            tiles,
            chunks,
            belongings: Belongings::decode(reader)?,
        })
    }
}

/// Something of a span that its taker is still to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Missing {
    /// A piece known whole from the manifest.
    Whole(Piece),
    /// The values of these keys.
    Keys(Span),
    /// The pages from this one on, as the manifest cuts them.
    Pages(Mark),
}

impl Missing {
    /// The piece, as `state`, which holds the span, has it now: `None` when
    /// it has no such pages.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn read<M: Keys>(self, state: Reading<'_, M>) -> Result<Option<Piece>, M::Error> {
        Ok(match self {
            Self::Whole(piece) => Some(piece),
            Self::Keys(span) => {
                let parcel = state.kv().moving().parcel_in(&span)?;
                Some(Piece::Keys { span, parcel })
            }
            Self::Pages(from) => state.graph().chunk_from(from).map(Piece::Pages),
        })
    }
}

/// Writes `len` as a `u32` count.
fn put_count(out: &mut (impl Write + ?Sized), len: usize) -> io::Result<()> {
    let count = u32::try_from(len).map_err(io::Error::other)?;
    out.write_all(&count.to_le_bytes())
}
