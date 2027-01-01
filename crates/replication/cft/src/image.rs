//! A machine's image: its state where a snapshot ends, and how a leader
//! sends it to a replica that is behind, a chunk at a time.
//!
//! Replicas take their images where their leader says, so that each holds the
//! same one, and the replica that is behind has it from several of them: see
//! [`sources`]. One whose state is not the leader's any more, though it applied
//! the same log, has another image there. It tells by the [`Footprint`] that the
//! leader offers the image with, and sends none of it.
//!
//! The leader reads nothing of an image before it is asked for some: it
//! offers it by its size and the marks that part it into spans of about the
//! same size, and the replica fetches the spans side by side, each from its
//! first chunk to its last. The machine cuts the next chunk of a span after
//! the last one, so neither side ever lists them all.
//!
//! A chunk ends where its own keys say, so one that did not change is the
//! same in the next image, whoever cuts it. The replica names those it has at
//! hand by their hashes as it asks, and the leader sends the hash alone of one
//! that is among them. So a replica that was away for a while reads its own
//! image rather than fetch the leader's, and one that is sent a newer image
//! before it has the last one whole goes on in the same stage: what is there
//! stays, and it fetches what changed.

use std::io;

pub use self::footprint::Footprint;
pub(crate) use self::held::Held;
pub(crate) use self::images::{Heard, Here, Images};
pub use self::transfer::{Next, Rest, Transfer};
use crate::position::Index;

mod assembly;
mod footprint;
mod held;
mod images;
mod listed;
mod sources;
mod transfer;

/// Derives the hash of a chunk: its bytes name it, so a replica that
/// holds the bytes need not fetch them.
const CHUNK_CONTEXT: &str = "oleaph 2026-12 cft image chunk";

/// How many spans of an image a replica fetches side by side.
const SPANS: usize = 8;

/// The most chunks in an answer, and the most a replica names at once of
/// those its stage has.
const CHUNKS: usize = 16;

/// The hash of a chunk.
type Hash = [u8; 32];

fn hash(chunk: &[u8]) -> Hash {
    *blake3::Hasher::new_derive_key(CHUNK_CONTEXT)
        .update(chunk)
        .finalize()
        .as_bytes()
}

/// Where a chunk of an image ends, in bytes whose order is that of the
/// chunks. What they say is the machine's.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Mark(Vec<u8>);

impl Mark {
    /// Before the first chunk.
    pub const START: Self = Self(Vec::new());

    /// The mark `bytes`, which are not empty.
    #[must_use]
    pub const fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// Its bytes: none before the first chunk.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// A chunk of an image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    end: Mark,
    bytes: Vec<u8>,
}

impl Chunk {
    /// `bytes`, which end at `end`.
    #[must_use]
    pub const fn new(end: Mark, bytes: Vec<u8>) -> Self {
        Self { end, bytes }
    }

    /// Where it ends.
    #[must_use]
    pub const fn end(&self) -> &Mark {
        &self.end
    }

    /// What it holds.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// A part of an image: what comes after a mark, up to another if it is not
/// the last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    after: Mark,
    until: Option<Mark>,
}

impl Span {
    /// What comes after `after`, up to `until`.
    #[must_use]
    pub const fn new(after: Mark, until: Option<Mark>) -> Self {
        Self { after, until }
    }

    /// What it comes after.
    #[must_use]
    pub const fn after(&self) -> &Mark {
        &self.after
    }

    /// Where it ends, if it does not go on to the image's end.
    #[must_use]
    pub const fn until(&self) -> Option<&Mark> {
        self.until.as_ref()
    }

    /// Whether a chunk of it may end at `end`.
    fn holds(&self, end: &Mark) -> bool {
        *end > self.after && self.until.as_ref().is_none_or(|until| end <= until)
    }
}

/// A machine's state as it was when the image was taken, by chunks.
///
/// A machine keeps it durable for as long as a replica's journal rests on
/// it: until the machine takes its next image. It can be read for as long as
/// it is held.
pub trait Image: Send + 'static {
    /// About how many bytes it takes, without reading it.
    fn size(&self) -> u64;

    /// What all that its machine had applied did to the state, in short.
    fn footprint(&self) -> Footprint;

    /// The first chunk of `span`, none past its last. Where it ends follows
    /// from its own content, the span's end aside. The first of an image comes
    /// before any other makes sense.
    ///
    /// # Errors
    ///
    /// When the machine cannot read it.
    fn first(&self, span: &Span) -> io::Result<Option<Chunk>>;

    /// Up to `count` marks, in order, that part it into spans of about the
    /// same size, found without reading it whole. The first chunk ends before
    /// the first of them.
    ///
    /// # Errors
    ///
    /// When the machine cannot read it.
    fn parts(&self, count: usize) -> io::Result<Vec<Mark>>;
}

/// An image a machine started taking ([`Machine::hold`]), which it takes
/// outside the replica's lock while the replica goes on applying.
///
/// [`Machine::hold`]: crate::Machine::hold
pub trait Imaging: Send + 'static {
    /// The image it takes.
    type Image: Image;

    /// Takes the image, durably: the machine keeps it as it keeps the
    /// image [`Machine::image`](crate::Machine::image) takes.
    ///
    /// # Errors
    ///
    /// When it cannot, which stops the replica.
    fn take(self) -> io::Result<Imaged<Self::Image>>;
}

/// What came of taking an image outside the replica's lock.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Imaged<I> {
    /// The image of the state that holds the log up to this index: where
    /// it was held, or later, if the state moved on meanwhile in a way
    /// it could not take an image across, as a split.
    At(Index, I),
    /// The machine kept a newer image meanwhile, a leader's: this one is
    /// not kept.
    Overtaken,
}

impl<I> Imaged<I> {
    /// The same, with its image as `with` makes it.
    ///
    /// # Errors
    ///
    /// When `with` fails.
    pub fn try_map<J, E>(self, with: impl FnOnce(I) -> Result<J, E>) -> Result<Imaged<J>, E> {
        Ok(match self {
            Self::At(at, image) => Imaged::At(at, with(image)?),
            Self::Overtaken => Imaged::Overtaken,
        })
    }
}

/// An image taken already, under the replica's lock: the [`Imaging`] of
/// a machine whose images are cheap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready<I> {
    at: Index,
    image: I,
}

impl<I> Ready<I> {
    /// `image`, of the state that holds the log up to `at`.
    pub const fn new(at: Index, image: I) -> Self {
        Self { at, image }
    }
}

impl<I: Image> Imaging for Ready<I> {
    type Image = I;

    fn take(self) -> io::Result<Imaged<I>> {
        Ok(Imaged::At(self.at, self.image))
    }
}

/// A new state a machine is given chunk by chunk, to take in place of
/// its own once every chunk is in. The spans of an image come in side by side,
/// each in order.
///
/// A machine may keep what came in of one when it stops, and start another
/// with it when it opens again: what is there then is some of an image that
/// ended no later. The replica reads it to fetch only what the new image does
/// not have.
pub trait Stage: Send + 'static {
    /// Another image, of about `size` bytes, comes in over what was put in so
    /// far. Returns up to where
    /// that stays: chunks of it that the other image has too are not put in
    /// again. After that nothing is left.
    ///
    /// # Errors
    ///
    /// When the machine cannot change it.
    fn begin(&mut self, size: u64) -> io::Result<Mark>;

    /// Puts in `chunk`, which comes right after `after`, in place of
    /// all there is between that and its end.
    ///
    /// # Errors
    ///
    /// When the machine cannot keep it.
    fn put(&mut self, after: &Mark, chunk: &Chunk) -> io::Result<()>;

    /// The image has nothing in `span`.
    ///
    /// # Errors
    ///
    /// When the machine cannot drop what is there.
    fn clear(&mut self, span: &Span) -> io::Result<()>;

    /// The first chunk of `span` of what is there, as [`Image::first`] would
    /// cut it, once the first of the image is in.
    ///
    /// # Errors
    ///
    /// When the machine cannot read it.
    fn first(&self, span: &Span) -> io::Result<Option<Chunk>>;

    /// What came in is not needed: the machine keeps none of it.
    ///
    /// # Errors
    ///
    /// When the machine cannot drop it.
    fn discard(self) -> io::Result<()>;
}

#[cfg(test)]
mod tests;
