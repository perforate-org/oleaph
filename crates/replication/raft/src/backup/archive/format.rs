//! What the files of an archive hold. See [`super`].

use std::io;
use std::time::Duration;

use oleaph_cft::{Entry, Index, Payload};
use oleaph_codec::{DecodeError, Format, Reader, put_bytes};
use oleaph_shard::ShardId;
use oleaph_storage::Deadline;

use crate::replica::cft::order::Order;

const PAGE: Format = Format::new(*b"OLAP", 1);
const BASE: Format = Format::new(*b"OLAB", 1);
const MARK: Format = Format::new(*b"OLAM", 1);

/// What a chunk of a base is named by: the hash of its bytes.
pub(super) type Digest = [u8; 32];

/// Entries of one shard's log, none left out between them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Section {
    shard: ShardId,
    /// The entry before the first.
    before: Index,
    entries: Vec<Entry>,
}

impl Section {
    /// The `entries` of the log of `shard` that follow `before`.
    pub(super) const fn new(shard: ShardId, before: Index, entries: Vec<Entry>) -> Self {
        Self {
            shard,
            before,
            entries,
        }
    }

    pub(super) const fn shard(&self) -> ShardId {
        self.shard
    }

    /// The index of the last entry, or of the one before the first when
    /// there is none.
    pub(super) fn last(&self) -> Index {
        self.before.plus(self.entries.len()).unwrap_or(self.before)
    }

    /// Each entry, with its index.
    pub(super) fn entries(&self) -> impl Iterator<Item = (Index, &Entry)> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(at, entry)| Some((self.before.plus(at)?.next()?, entry)))
    }

    /// The latest moment a command is stamped with: the shard's clock is
    /// there after the entries, or past it, unless the command had reached
    /// the wrong shard. A write on the fast path may be withheld, and does
    /// not count.
    pub(super) fn closes(&self) -> Option<Deadline> {
        self.entries
            .iter()
            .filter_map(|entry| match entry.payload() {
                Payload::Command(command) => Order::moment(command),
                Payload::Blank | Payload::Change(_) | Payload::Fast(_) | Payload::Drop(_) | _ => {
                    None
                }
            })
            .max()
    }

    /// Appends its encoding to `out`.
    ///
    /// # Errors
    ///
    /// When an entry is too long for its prefix.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.shard.get().to_le_bytes());
        out.extend_from_slice(&self.before.get().to_le_bytes());
        let count = u32::try_from(self.entries.len()).map_err(io::Error::other)?;
        out.extend_from_slice(&count.to_le_bytes());
        self.entries.iter().try_for_each(|entry| entry.encode(out))
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let shard = ShardId::new(reader.read()?);
        let before = Index::new(reader.read()?);
        let entries = (0..reader.read::<u32>()?)
            .map(|_| Entry::decode(reader))
            .collect::<Result<_, _>>()?;
        Ok(Self::new(shard, before, entries))
    }
}

/// The page of the `count` sections encoded one after the other in
/// `sections`.
pub(super) fn page(count: u32, sections: &[u8]) -> io::Result<Vec<u8>> {
    PAGE.write(Vec::new(), |out| {
        out.write_all(&count.to_le_bytes())?;
        out.write_all(sections)
    })
}

/// The sections of a page.
pub(super) fn sections(framed: &[u8]) -> Result<Vec<Section>, DecodeError> {
    let mut reader = PAGE.read(framed)?;
    let sections = (0..reader.read::<u32>()?)
        .map(|_| Section::decode(&mut reader))
        .collect::<Result<_, _>>()?;
    reader.finish()?;
    Ok(sections)
}

/// An image of a shard: what a replica keeps with its state, and its
/// state's chunks by their digests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Manifest {
    meta: Vec<u8>,
    chunks: Vec<Digest>,
}

impl Manifest {
    /// Of the state in `chunks`, with `meta`.
    pub(super) const fn new(meta: Vec<u8>, chunks: Vec<Digest>) -> Self {
        Self { meta, chunks }
    }

    pub(super) fn meta(&self) -> &[u8] {
        &self.meta
    }

    pub(super) fn chunks(&self) -> &[Digest] {
        &self.chunks
    }

    pub(super) fn encode(&self) -> io::Result<Vec<u8>> {
        BASE.write(Vec::new(), |out| {
            put_bytes(out, &self.meta)?;
            let count = u32::try_from(self.chunks.len()).map_err(io::Error::other)?;
            out.write_all(&count.to_le_bytes())?;
            self.chunks
                .iter()
                .try_for_each(|chunk| out.write_all(chunk))
        })
    }

    pub(super) fn decode(framed: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = BASE.read(framed)?;
        let meta = reader.bytes()?.to_vec();
        let chunks = (0..reader.read::<u32>()?)
            .map(|_| reader.read())
            .collect::<Result<_, _>>()?;
        reader.finish()?;
        Ok(Self::new(meta, chunks))
    }
}

/// How far the archive holds a shard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Mark {
    /// The last entry it holds.
    last: Index,
    /// The latest moment an entry it holds moved the shard's clock to.
    closed: Deadline,
    /// The base the entries since follow, unless some are missing between.
    base: Option<Footing>,
}

/// The last base of a shard, as whoever is to take the next one needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Footing {
    /// When it was taken.
    taken: Deadline,
    /// How many bytes its chunks take.
    bytes: u64,
    /// How many bytes the entries archived since do.
    since: u64,
}

/// How long a base serves at most.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// How many bytes of entries a base serves at least, however few it takes
/// itself: they play in no time.
const LEAST: u64 = 1 << 20;

const AFLOAT: u8 = 0;
const GROUNDED: u8 = 1;

impl Mark {
    /// Of a shard the archive holds nothing of.
    pub(super) const fn none() -> Self {
        Self {
            last: Index::ZERO,
            closed: Deadline::new(0),
            base: None,
        }
    }

    /// The last entry the archive holds.
    pub(super) const fn last(&self) -> Index {
        self.last
    }

    /// The latest moment an entry it holds moved the shard's clock to.
    pub(super) const fn closed(&self) -> Deadline {
        self.closed
    }

    /// The archive goes on after `before`, the entries up to it lost.
    pub(super) const fn skip(&mut self, before: Index) {
        self.last = before;
        self.base = None;
    }

    /// The archive holds `section` too, which takes `bytes` bytes.
    pub(super) fn reach(&mut self, section: &Section, bytes: u64) {
        self.last = section.last();
        self.closed = section
            .closes()
            .map_or(self.closed, |at| at.max(self.closed));
        if let Some(base) = &mut self.base {
            base.since = base.since.saturating_add(bytes);
        }
    }

    /// The archive holds a new base, taken at `taken`, of `bytes` bytes.
    pub(super) const fn ground(&mut self, taken: Deadline, bytes: u64) {
        self.base = Some(Footing {
            taken,
            bytes,
            since: 0,
        });
    }

    /// Whether the shard needs a new base at `now`: it has none, or
    /// playing the entries since takes longer than reading one, or it is a
    /// day old.
    pub(super) fn is_afloat(&self, now: Deadline) -> bool {
        self.base.is_none_or(|base| {
            let old = now.millis().saturating_sub(base.taken.millis());
            base.since > base.bytes.max(LEAST) || u128::from(old) >= DAY.as_millis()
        })
    }

    pub(super) fn encode(&self) -> io::Result<Vec<u8>> {
        MARK.write(Vec::new(), |out| {
            out.write_all(&self.last.get().to_le_bytes())?;
            out.write_all(&self.closed.millis().to_le_bytes())?;
            let Some(base) = self.base else {
                return out.write_all(&[AFLOAT]);
            };
            out.write_all(&[GROUNDED])?;
            [base.taken.millis(), base.bytes, base.since]
                .iter()
                .try_for_each(|value| out.write_all(&value.to_le_bytes()))
        })
    }

    pub(super) fn decode(framed: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = MARK.read(framed)?;
        let last = Index::new(reader.read()?);
        let closed = Deadline::new(reader.read()?);
        let base = match reader.read::<u8>()? {
            AFLOAT => None,
            GROUNDED => Some(Footing {
                taken: Deadline::new(reader.read()?),
                bytes: reader.read()?,
                since: reader.read()?,
            }),
            other => return Err(DecodeError::Tag(other)),
        };
        reader.finish()?;
        Ok(Self { last, closed, base })
    }
}
