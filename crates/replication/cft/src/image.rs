//! A machine's image: its state where a snapshot ends, cut into chunks,
//! and how a leader sends it to a replica that is behind.
//!
//! ```text
//! offer = 16 | term u64 | base | chunks u32 | (hash [32] | length u64)*
//! want  = 17 | term u64 | index u64 | term u64 | lacks u32 | chunk u32*
//! chunk = 18 | term u64 | index u64 | term u64 | chunk u32 | bytes(part)
//! ```
//!
//! The leader offers its image by the hash and length of each chunk. The
//! replica takes from the image it holds a chunk for each hash it already
//! has, and asks for the chunks it lacks; the leader sends those. The
//! chunks go into the machine's stage in order, and once the last is in,
//! the machine takes the stage in place of its state, and the core the
//! snapshot in place of its log. An image whose key ranges did not change
//! keeps its chunks from one snapshot to the next, so a replica that was
//! briefly away fetches little. A chunk whose bytes are not the ones the
//! offer names drops the image being assembled; the next offer starts it
//! again.

use std::collections::HashMap;
use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::log::{Base, put_u64s, too_long};
use crate::position::{Index, Position, Term, Time};

const OFFER: u8 = 16;
const WANT: u8 = 17;
const CHUNK: u8 = 18;

/// Derives the hash of a chunk: its bytes name it, so a replica that
/// holds the bytes need not fetch them.
const CHUNK_CONTEXT: &str = "oleaph 2026-12 cft image chunk";

/// How long a replica waits for the chunks it asked for before a new
/// offer of the same image makes it ask again.
const ASK_AGAIN: u64 = 200;

/// How many chunks a replica has the leader send before the first of them
/// is in, and one more for each that is. The leader reads what it sends
/// between the writes it takes, and its other mail waits behind it, so an
/// image of any size takes a bounded share of its memory and its time.
const AHEAD: usize = 8;

/// The hash of a chunk.
type Hash = [u8; 32];

fn hash(chunk: &[u8]) -> Hash {
    *blake3::Hasher::new_derive_key(CHUNK_CONTEXT)
        .update(chunk)
        .finalize()
        .as_bytes()
}

/// A machine's state as it was when the image was taken, by chunks. A
/// machine keeps it durable for as long as a replica's journal rests on
/// it: until the machine takes its next image.
pub trait Image: Send + 'static {
    /// How many chunks it has.
    fn count(&self) -> u32;

    /// The bytes of chunk `index`, or `None` past the last.
    ///
    /// # Errors
    ///
    /// When the machine cannot read it.
    fn chunk(&self, index: u32) -> io::Result<Option<Vec<u8>>>;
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
    #[must_use]
    pub fn map<J>(self, with: impl FnOnce(I) -> J) -> Imaged<J> {
        match self {
            Self::At(at, image) => Imaged::At(at, with(image)),
            Self::Overtaken => Imaged::Overtaken,
        }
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
/// its own once every chunk is in.
pub trait Stage: Send + 'static {
    /// Puts in the next chunk, after the ones put in before it.
    ///
    /// # Errors
    ///
    /// When the machine cannot keep it.
    fn put(&mut self, chunk: &[u8]) -> io::Result<()>;
}

/// Chunks in memory, as a small machine might keep its image.
impl Image for Vec<Vec<u8>> {
    fn count(&self) -> u32 {
        u32::try_from(self.len()).unwrap_or(u32::MAX)
    }

    fn chunk(&self, index: u32) -> io::Result<Option<Vec<u8>>> {
        Ok(usize::try_from(index)
            .ok()
            .and_then(|at| self.get(at))
            .cloned())
    }
}

/// Chunks kept in memory as they come.
impl Stage for Vec<Vec<u8>> {
    fn put(&mut self, chunk: &[u8]) -> io::Result<()> {
        self.push(chunk.to_vec());
        Ok(())
    }
}

/// What an image is made of: the hash and length of each of its chunks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    chunks: Vec<(Hash, u64)>,
}

impl Manifest {
    /// How long its chunks are in all.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.chunks
            .iter()
            .fold(0, |total, (_, length)| total.saturating_add(*length))
    }

    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let count = u32::try_from(self.chunks.len()).map_err(|_| too_long(self.chunks.len()))?;
        out.extend_from_slice(&count.to_le_bytes());
        for (hash, length) in &self.chunks {
            out.extend_from_slice(hash);
            put_u64s(out, [*length]);
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count: u32 = reader.read()?;
        let chunks = (0..count)
            .map(|_| Ok((reader.read()?, reader.read()?)))
            .collect::<Result<_, DecodeError>>()?;
        Ok(Self { chunks })
    }
}

/// What replicas send each other to carry an image.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Transfer {
    /// The leader of `term` offers the image of its snapshot.
    Offer {
        /// The leader's term.
        term: Term,
        /// Where the snapshot ends.
        base: Base,
        /// The image's chunks.
        manifest: Manifest,
    },
    /// A replica asks for the chunks it lacks of the image at `at`.
    Want {
        /// The term of the offer.
        term: Term,
        /// Where the image's snapshot ends.
        at: Position,
        /// The chunks it lacks, by index.
        lacks: Vec<u32>,
    },
    /// One chunk of the image at `at`.
    Chunk {
        /// The leader's term.
        term: Term,
        /// Where the image's snapshot ends.
        at: Position,
        /// Which chunk.
        index: u32,
        /// Its bytes.
        bytes: Vec<u8>,
    },
}

impl Transfer {
    /// Whether `tag` starts a transfer rather than a core's message.
    pub(crate) const fn tags(tag: u8) -> bool {
        matches!(tag, OFFER | WANT | CHUNK)
    }

    /// How many bytes of the image it carries.
    pub(crate) const fn weight(&self) -> usize {
        match self {
            Self::Offer { .. } | Self::Want { .. } => 0,
            Self::Chunk { bytes, .. } => bytes.len(),
        }
    }

    /// Appends its binary form to `out`.
    ///
    /// # Errors
    ///
    /// When an image has more than `u32::MAX` chunks or a chunk is longer
    /// than `u32::MAX` bytes.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Offer {
                term,
                base,
                manifest,
            } => {
                out.push(OFFER);
                put_u64s(out, [term.get()]);
                base.encode(out)?;
                manifest.encode(out)
            }
            Self::Want { term, at, lacks } => {
                out.push(WANT);
                put_at(out, *term, *at);
                let count = u32::try_from(lacks.len()).map_err(|_| too_long(lacks.len()))?;
                out.extend_from_slice(&count.to_le_bytes());
                for index in lacks {
                    out.extend_from_slice(&index.to_le_bytes());
                }
                Ok(())
            }
            Self::Chunk {
                term,
                at,
                index,
                bytes,
            } => {
                out.push(CHUNK);
                put_at(out, *term, *at);
                out.extend_from_slice(&index.to_le_bytes());
                put_bytes(out, bytes)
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
        let term = Term::new(reader.read()?);
        let transfer = match tag {
            OFFER => Self::Offer {
                term,
                base: Base::decode(&mut reader)?,
                manifest: Manifest::decode(&mut reader)?,
            },
            WANT => {
                let at = position(&mut reader)?;
                let count: u32 = reader.read()?;
                let lacks = (0..count)
                    .map(|_| reader.read())
                    .collect::<Result<_, DecodeError>>()?;
                Self::Want { term, at, lacks }
            }
            CHUNK => Self::Chunk {
                term,
                at: position(&mut reader)?,
                index: reader.read()?,
                bytes: reader.bytes()?.to_vec(),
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

/// The image a replica took or was sent, with the snapshot it stands for.
pub(crate) struct Held<I> {
    base: Base,
    image: I,
    manifest: Manifest,
    /// Each chunk by its hash.
    by_hash: HashMap<Hash, u32>,
}

/// An image named chunk by chunk, before it is known where its snapshot
/// ends.
pub(crate) struct Named<I> {
    image: I,
    manifest: Manifest,
    /// Each chunk by its hash.
    by_hash: HashMap<Hash, u32>,
}

impl<I: Image> Named<I> {
    /// `image`, named chunk by chunk.
    pub(crate) fn of(image: I) -> io::Result<Self> {
        let mut chunks = Vec::new();
        let mut by_hash = HashMap::new();
        for index in 0..image.count() {
            let chunk = image
                .chunk(index)?
                .ok_or_else(|| io::Error::other(DecodeError::Truncated))?;
            let named = hash(&chunk);
            let _first = by_hash.entry(named).or_insert(index);
            chunks.push((named, u64::try_from(chunk.len()).unwrap_or(u64::MAX)));
        }
        Ok(Self {
            image,
            manifest: Manifest { chunks },
            by_hash,
        })
    }

    /// The image of the snapshot `base`.
    pub(crate) fn at(self, base: Base) -> Held<I> {
        Held {
            base,
            image: self.image,
            manifest: self.manifest,
            by_hash: self.by_hash,
        }
    }
}

impl<I: Image> Held<I> {
    /// `image`, the machine's state where `base` ends, named chunk by
    /// chunk.
    pub(crate) fn name(base: Base, image: I) -> io::Result<Self> {
        Ok(Named::of(image)?.at(base))
    }

    /// How many bytes its chunks take.
    pub(crate) fn size(&self) -> u64 {
        self.manifest.total()
    }

    /// Whether it stands for the snapshot ending at `at`.
    pub(crate) fn ends_at(&self, at: Position) -> bool {
        self.base.last() == at
    }

    /// The offer of it, from the leader of `term`.
    pub(crate) fn offer(&self, term: Term) -> Transfer {
        Transfer::Offer {
            term,
            base: self.base.clone(),
            manifest: self.manifest.clone(),
        }
    }

    /// The chunks `lacks` names, from the leader of `term`.
    pub(crate) fn chunks(&self, term: Term, lacks: &[u32]) -> io::Result<Vec<Transfer>> {
        let mut chunks = Vec::new();
        for &index in lacks {
            if let Some(bytes) = self.image.chunk(index)? {
                chunks.push(Transfer::Chunk {
                    term,
                    at: self.base.last(),
                    index,
                    bytes,
                });
            }
        }
        Ok(chunks)
    }

    /// The bytes of its chunk named `hash`, if it has one.
    fn find(&self, hash: &Hash) -> io::Result<Option<Vec<u8>>> {
        match self.by_hash.get(hash) {
            Some(&index) => self.image.chunk(index),
            None => Ok(None),
        }
    }
}

/// What an offer or a chunk did to the image being assembled.
#[must_use]
pub(crate) enum Assembled<S> {
    /// Nothing to do: a stray or repeated chunk or offer.
    Nothing,
    /// Ask the leader for these chunks.
    Ask(Transfer),
    /// The last chunk is in: the stage, for the snapshot `base` of the
    /// leader of `term`.
    Whole { term: Term, base: Base, stage: S },
}

/// The image a replica is being sent, chunk by chunk.
pub(crate) struct Assembly<S> {
    partial: Option<Partial<S>>,
}

impl<S> Default for Assembly<S> {
    fn default() -> Self {
        Self { partial: None }
    }
}

/// One chunk of an image being assembled.
enum Part {
    /// Still to ask for.
    Lacking,
    /// Asked for, and still to come.
    Asked,
    /// In, kept until the chunks before it are in the stage.
    In(Vec<u8>),
    /// In the stage.
    Put,
}

/// An image whose offer is in.
struct Partial<S> {
    term: Term,
    base: Base,
    manifest: Manifest,
    parts: Vec<Part>,
    stage: S,
    /// The first chunk not in the stage yet.
    next: usize,
    asked: Time,
}

impl<S: Stage> Assembly<S> {
    /// Takes the leader's offer: starts a new image, taking the chunks
    /// `held` has, or asks again for what the one being assembled lacks
    /// once the leader has had a while to send it. `stage` makes the
    /// stage for a new image.
    pub(crate) fn offered<I: Image>(
        &mut self,
        (term, base, manifest): (Term, Base, Manifest),
        held: Option<&Held<I>>,
        stage: impl FnOnce() -> io::Result<S>,
        now: Time,
    ) -> io::Result<Assembled<S>> {
        if let Some(partial) = &mut self.partial
            && partial.base == base
            && partial.manifest == manifest
        {
            if now < partial.asked.after(ASK_AGAIN) {
                return Ok(Assembled::Nothing);
            }
            partial.term = partial.term.max(term);
            return Ok(partial.ask_again(now));
        }
        let mut parts = Vec::new();
        for (named, _) in &manifest.chunks {
            let own = held.map(|held| held.find(named)).transpose()?.flatten();
            parts.push(own.map_or(Part::Lacking, Part::In));
        }
        self.partial = Some(Partial {
            term,
            base,
            manifest,
            parts,
            stage: stage()?,
            next: 0,
            asked: now,
        });
        self.go_on(now)
    }

    /// Takes chunk `index` of the image at `at`, and asks for the next.
    pub(crate) fn chunk(
        &mut self,
        at: Position,
        index: u32,
        bytes: Vec<u8>,
        now: Time,
    ) -> io::Result<Assembled<S>> {
        let Some(partial) = &mut self.partial else {
            return Ok(Assembled::Nothing);
        };
        let Ok(slot) = usize::try_from(index) else {
            return Ok(Assembled::Nothing);
        };
        if partial.base.last() != at {
            return Ok(Assembled::Nothing);
        }
        let (Some(part), Some((named, _))) = (
            partial.parts.get_mut(slot),
            partial.manifest.chunks.get(slot),
        ) else {
            return Ok(Assembled::Nothing);
        };
        if !matches!(part, Part::Lacking | Part::Asked) {
            return Ok(Assembled::Nothing);
        }
        if hash(&bytes) != *named {
            // Damaged: the next offer starts the image again.
            self.partial = None;
            return Ok(Assembled::Nothing);
        }
        *part = Part::In(bytes);
        self.go_on(now)
    }

    /// Hands the image over if it is whole by now, or asks for more of it.
    fn go_on(&mut self, now: Time) -> io::Result<Assembled<S>> {
        if let Some(whole) = self.advance()? {
            return Ok(whole);
        }
        let partial = self.partial.as_mut();
        Ok(partial.map_or(Assembled::Nothing, |partial| partial.ask(now)))
    }

    /// Puts the chunks that are in, in order, into the stage, and hands
    /// the stage over once the last is in.
    fn advance(&mut self) -> io::Result<Option<Assembled<S>>> {
        let Some(partial) = &mut self.partial else {
            return Ok(None);
        };
        while let Some(Part::In(bytes)) = partial.parts.get(partial.next) {
            if let Err(failed) = partial.stage.put(bytes) {
                self.partial = None;
                return Err(failed);
            }
            if let Some(part) = partial.parts.get_mut(partial.next) {
                *part = Part::Put;
            }
            partial.next = partial.next.saturating_add(1);
        }
        if partial.next < partial.parts.len() {
            return Ok(None);
        }
        Ok(self.partial.take().map(|whole| Assembled::Whole {
            term: whole.term,
            base: whole.base,
            stage: whole.stage,
        }))
    }
}

impl<S> Partial<S> {
    /// Asks at `now` also for what was asked for and did not come.
    fn ask_again(&mut self, now: Time) -> Assembled<S> {
        for part in &mut self.parts {
            if matches!(part, Part::Asked) {
                *part = Part::Lacking;
            }
        }
        self.ask(now)
    }

    /// Asks at `now` for the next chunks, so that [`AHEAD`] are to come, if
    /// any are left to ask for.
    fn ask(&mut self, now: Time) -> Assembled<S> {
        // The chunks before `next` are in.
        let rest = || (0..).zip(&self.parts).skip(self.next);
        let coming = rest().filter(|(_, part)| matches!(part, Part::Asked));
        let more = AHEAD.saturating_sub(coming.count());
        let lacking = rest().filter(|(_, part)| matches!(part, Part::Lacking));
        let lacks: Vec<u32> = lacking.map(|(index, _)| index).take(more).collect();
        self.asked = now;
        if lacks.is_empty() {
            return Assembled::Nothing;
        }
        for index in &lacks {
            let slot = usize::try_from(*index).ok();
            if let Some(part) = slot.and_then(|slot| self.parts.get_mut(slot)) {
                *part = Part::Asked;
            }
        }
        Assembled::Ask(Transfer::Want {
            term: self.term,
            at: self.base.last(),
            lacks,
        })
    }
}

#[cfg(test)]
mod tests;
