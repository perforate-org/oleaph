//! A shard's state as a leader sends it, a chunk at a time, and as a replica
//! takes it.

use std::io;
use std::path::Path;

use oleaph_cft::{Chunk, Footprint, Image, Index, Span, Stage};
use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_shard::{Mark, ShardState};
use oleaph_storage::Sure as _;
use oleaph_wal::disk;

use super::Held;
use super::staging::Staging;
use crate::error::{Error, Result};
use crate::layout::Home;
use crate::snapshot::Pieces;
use crate::snapshot::codec::Meta as _;

/// About how many bytes the largest image has that is put together in memory:
/// a larger one goes into pages, whatever the replica kept its keys in.
const IN_MEMORY: u64 = 64 << 20;

/// An image of a shard's state in its chunks, the first of which has what
/// [`Held`] says before the state's head: `bytes(meta) | head`.
#[derive(Debug)]
pub(crate) struct ShardImage {
    meta: Vec<u8>,
    footprint: Footprint,
    pieces: Pieces,
    size: u64,
}

impl ShardImage {
    pub(super) fn new(held: &Held, pieces: Pieces) -> io::Result<Self> {
        let mut meta = Vec::new();
        held.put(&mut meta);
        let size = pieces.size()?;
        Ok(Self {
            meta,
            footprint: held.footprint,
            pieces,
            size,
        })
    }
}

/// The mark in a state that `mark` is, if it is not its start.
fn place(mark: &oleaph_cft::Mark) -> io::Result<Option<Mark>> {
    let bytes = Some(mark.as_bytes()).filter(|bytes| !bytes.is_empty());
    let place = bytes.map(Mark::from_bytes).transpose();
    place.map_err(io::Error::other)
}

/// Where a chunk that is not the first lies.
fn placed(mark: &oleaph_cft::Mark) -> io::Result<Mark> {
    place(mark)?.ok_or_else(|| io::Error::other(DecodeError::Invalid))
}

impl Image for ShardImage {
    fn footprint(&self) -> Footprint {
        self.footprint
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn first(&self, span: &Span) -> io::Result<Option<Chunk>> {
        let after = place(span.after())?;
        let until = span.until().map(placed).transpose()?;
        let Some((bytes, end)) = self.pieces.first(after.as_ref(), until.as_ref())? else {
            return Ok(None);
        };
        let bytes = if end == Mark::Head {
            let mut first = Vec::new();
            put_bytes(&mut first, &self.meta)?;
            first.extend_from_slice(&bytes);
            first
        } else {
            bytes
        };
        let end = oleaph_cft::Mark::new(end.to_bytes());
        Ok(Some(Chunk::new(end, bytes)))
    }

    fn parts(&self, count: usize) -> io::Result<Vec<oleaph_cft::Mark>> {
        let parts = self.pieces.parts(count)?.into_iter();
        Ok(parts
            .map(|mark| oleaph_cft::Mark::new(mark.to_bytes()))
            .collect())
    }
}

/// What was done with the pages in `dir`: if that failed, they go, for the
/// replica not to fail on them again once it started again.
pub(super) fn kept<T>(dir: &Path, done: Result<T>) -> io::Result<T> {
    done.map_err(|error| {
        // What failed first is told.
        drop(disk::clear_dir(dir));
        error.into_io()
    })
}

/// A leader's image, as it comes in.
#[derive(Debug)]
pub(crate) struct ShardStage {
    /// What the image says, from its first chunk.
    held: Option<Held>,
    taking: Taking,
    /// Whose it is: where the pages go, if it is put in some, and which
    /// release goes on from it.
    home: Home,
}

/// Where the chunks of the state go.
#[derive(Debug)]
pub(super) enum Taking {
    /// Into memory, once the head is in.
    InMemory(Option<Box<ShardState>>),
    /// Into new pages.
    Pages(Box<Staging<Held>>),
}

impl ShardStage {
    /// Nothing yet, of an image that goes into new pages beside those of `home`.
    pub(super) fn in_pages(home: Home) -> io::Result<Self> {
        Self::over(Staging::open(home.incoming(), home.release()), home)
    }

    /// What is left in the pages beside those of `home` of an image that the replica was
    /// sent before it started again, for one that holds the log up to `at`:
    /// nothing, if that one went further.
    pub(super) fn resumed(home: Home, at: Index) -> io::Result<Self> {
        let left = Staging::resume(home.incoming(), home.release(), |held: &Held| {
            held.applied <= at
        });
        Self::over(left, home)
    }

    fn over(staging: Result<Staging<Held>>, home: Home) -> io::Result<Self> {
        let staging = staging.map_err(Error::into_io)?;
        Ok(Self {
            held: None,
            taking: Taking::Pages(Box::new(staging)),
            home,
        })
    }

    /// For an image of about `size` bytes up to `at`: nothing yet, in memory,
    /// if it is small, else what is left in the pages beside those of `home`.
    pub(super) fn sized(home: Home, size: u64, at: Index) -> io::Result<Self> {
        if size > IN_MEMORY {
            return Self::resumed(home, at);
        }
        disk::clear_dir(&home.incoming())?;
        Ok(Self {
            held: None,
            taking: Taking::InMemory(None),
            home,
        })
    }

    /// What the image said, and where its chunks went.
    pub(super) fn into_parts(self) -> (Option<Held>, Taking) {
        (self.held, self.taking)
    }

    /// Puts in the first chunk of an image.
    fn head(&mut self, chunk: &[u8]) -> io::Result<()> {
        let mut parts = Reader::new(chunk);
        let mut meta = Reader::new(parts.bytes().map_err(io::Error::other)?);
        let head = parts.rest();
        let said = Held::read(self.home.release(), &mut meta).map_err(io::Error::other)?;
        meta.finish().map_err(io::Error::other)?;
        match &mut self.taking {
            Taking::InMemory(state) => {
                let under = state
                    .take()
                    .map_or_else(|| ShardState::assemble([head]), |older| older.under(head));
                *state = Some(Box::new(under.map_err(io::Error::other)?));
            }
            Taking::Pages(staging) => {
                let begun = staging.begin(said.clone(), head);
                kept(&self.home.incoming(), begun)?;
            }
        }
        self.held = Some(said);
        Ok(())
    }
}

impl Stage for ShardStage {
    fn begin(&mut self, size: u64) -> io::Result<oleaph_cft::Mark> {
        if matches!(self.taking, Taking::InMemory(_)) && size > IN_MEMORY {
            *self = Self::in_pages(self.home.clone())?;
        }
        let begun = match &self.taking {
            Taking::InMemory(state) => state.is_some(),
            Taking::Pages(staging) => staging.has_begun(),
        };
        // The next head drops the graph: its pages come in their order.
        Ok(if begun {
            oleaph_cft::Mark::new(Mark::Keys.to_bytes())
        } else {
            oleaph_cft::Mark::START
        })
    }

    fn put(&mut self, after: &oleaph_cft::Mark, chunk: &Chunk) -> io::Result<()> {
        let Some(after) = place(after)? else {
            return self.head(chunk.bytes());
        };
        let end = placed(chunk.end())?;
        let between = (&after, &end);
        match &mut self.taking {
            Taking::InMemory(state) => {
                let state = state
                    .as_mut()
                    .ok_or_else(|| io::Error::other(DecodeError::Truncated))?;
                let put = state.put_chunk(between, chunk.bytes()).sure();
                put.map_err(io::Error::other)
            }
            Taking::Pages(staging) => {
                let put = staging.put(between, chunk.bytes());
                kept(&self.home.incoming(), put)
            }
        }
    }

    fn clear(&mut self, span: &Span) -> io::Result<()> {
        // An image without a head is none: the machine does not take it.
        let Some(after) = place(span.after())? else {
            return Ok(());
        };
        let until = span.until().map(placed).transpose()?;
        match &mut self.taking {
            Taking::InMemory(state) => {
                if let Some(state) = state {
                    state.clear(&after, until.as_ref()).sure();
                }
                Ok(())
            }
            Taking::Pages(staging) => {
                let cleared = staging.clear(&after, until.as_ref());
                kept(&self.home.incoming(), cleared)
            }
        }
    }

    fn first(&self, span: &Span) -> io::Result<Option<Chunk>> {
        let Some(after) = place(span.after())? else {
            return Ok(None);
        };
        let until = span.until().map(placed).transpose()?;
        let next = match &self.taking {
            Taking::InMemory(state) => state.as_ref().map_or(Ok(None), |state| {
                state.chunk_in(Some(&after), until.as_ref())
            }),
            Taking::Pages(staging) => staging.first(&after, until.as_ref()),
        };
        let next = kept(&self.home.incoming(), next.map_err(Error::from))?;
        Ok(next.map(|(bytes, end)| Chunk::new(oleaph_cft::Mark::new(end.to_bytes()), bytes)))
    }

    fn discard(self) -> io::Result<()> {
        match self.taking {
            Taking::InMemory(_) => Ok(()),
            Taking::Pages(staging) => staging.discard(),
        }
    }
}
