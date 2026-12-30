//! What a span of a shard's keys holds, piece by piece, to hand it to
//! another shard: the giver and the taker both make it, of what they hold
//! and staged, and the span changes hands only when the two are the same.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::{Mark, Partitions};
use oleaph_storage::group::partitions;
use oleaph_storage::{Belongings, Contents, Keys, KvStateOn, ParcelDigest, Piece, Span, Tile};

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
    /// What `span` holds of a shard's `kv` and `graph`, whether the shard
    /// holds the span or has it on its way in: `None` while its partitions
    /// are in a graph with others, or in one written afresh
    /// ([`Hand::Apart`](oleaph_storage::Hand::Apart)).
    ///
    /// # Errors
    ///
    /// The outer error when the medium fails, and the inner one when a key
    /// or a value is too long for its prefix.
    pub fn of<M: Keys>(
        (kv, graph): (&KvStateOn<M>, &Partitions),
        span: &Span,
    ) -> Result<io::Result<Option<Self>>, M::Error> {
        let chunks = partitions(span).map_or_else(|| Some(Vec::new()), |vgps| graph.digests(vgps));
        let Some(chunks) = chunks else {
            return Ok(Ok(None));
        };
        let tiles = kv.moving().tiles(span)?;
        Ok(tiles.and_then(|tiles| {
            Ok(Some(Self {
                tiles,
                chunks,
                belongings: kv.moving().belongings(span)?,
            }))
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
            Some(_) => Missing::Cut(Cutting::Keys(tile.span().clone())),
            None => Missing::Whole(Piece::Keys {
                span: tile.span().clone(),
                parcel: None,
            }),
        });
        let pages = self.chunks.iter().filter(|chunk| !had.contains(chunk));
        keys.chain(pages.map(|(from, _)| Missing::Cut(Cutting::Pages(*from))))
            .chain(decided)
            .collect()
    }

    /// Writes `tiles u32 | (span | digest)* | chunks u32 | (mark | digest
    /// [32])* | belongings`, the digest of a tile tag 0 for none, or 1 and
    /// its 32 bytes, a mark as [`Mark::encode`] does, and the belongings as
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
#[expect(
    clippy::exhaustive_enums,
    reason = "a carrier has to send each kind of piece, so a new one must fail to build until it does"
)]
pub enum Missing {
    /// A piece known whole from the manifest.
    Whole(Piece),
    /// A piece to be cut from the giver's state.
    Cut(Cutting),
}

/// Where a piece of a span is cut from the state that holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Cutting {
    /// The values of these keys.
    Keys(Span),
    /// The pages from this one on, as a manifest cuts them.
    Pages(Mark),
}

const KEYS: u8 = 1;
const PAGES: u8 = 2;

impl Cutting {
    /// The piece, as the shard of `kv` and `graph`, which holds the span, has
    /// it now: `None` when it has no such pages.
    ///
    /// # Errors
    ///
    /// When the medium fails.
    pub fn read<M: Keys>(
        self,
        (kv, graph): (&KvStateOn<M>, &Partitions),
    ) -> Result<Option<Piece>, M::Error> {
        Ok(match self {
            Self::Keys(span) => {
                let parcel = kv.moving().parcel_in(&span)?;
                Some(Piece::Keys { span, parcel })
            }
            Self::Pages(from) => graph.chunk_from(from).map(Piece::Pages),
        })
    }

    /// Appends `kind u8 | body`: keys 1 `span`, pages 2 and a
    /// mark as [`Mark::encode`] does.
    ///
    /// # Errors
    ///
    /// When a key is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Keys(span) => {
                out.push(KEYS);
                span.encode(out)
            }
            Self::Pages(from) => {
                out.push(PAGES);
                from.encode(out);
                Ok(())
            }
        }
    }

    /// Reads what [`Cutting::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the input is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            KEYS => Ok(Self::Keys(Span::decode(reader)?)),
            PAGES => Ok(Self::Pages(Mark::decode(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Writes `len` as a `u32` count.
fn put_count(out: &mut (impl Write + ?Sized), len: usize) -> io::Result<()> {
    let count = u32::try_from(len).map_err(io::Error::other)?;
    out.write_all(&count.to_le_bytes())
}
