//! Reads of the keys of a span by their places, as a client sees them that
//! holds some of them itself: what it wrote and did not send yet. The shard
//! counts the two together, so the client is told where a key stands without
//! reading those before it. This is how a database reads at a position under
//! writes that are apart from it (positional delta trees, SIGMOD 2010), with
//! the writes sent to the data.

use std::collections::BTreeMap;
use std::io;
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{Deadline, Holding, Lifetime, Span};

use super::{Body, MOST_RANKED, Place};
use crate::remote::put_count;

/// What a client knows of a key, whatever the shard holds there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Known {
    /// It holds a value.
    Held,
    /// It holds none.
    Gone,
}

/// A read of some keys of a span, from one place on. It answers [`Slice`],
/// of the span as it was at one version.
///
/// It counts every key that holds a value, alive or not, as the operations of
/// a script do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slicing {
    known: BTreeMap<Vec<u8>, Known>,
    first: Place,
    take: u64,
}

/// What a [`Slicing`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slice {
    count: u64,
    keys: Vec<Sliced>,
}

/// A key that holds a value.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sliced {
    /// The client knows it.
    Known(Vec<u8>),
    /// The shard holds this there.
    Stored {
        /// The key.
        key: Vec<u8>,
        /// Its value.
        value: Vec<u8>,
        /// How long it lives.
        lifetime: Lifetime,
    },
}

/// Keys of a span that follow each other.
enum Run<'a> {
    /// What the shard holds between these, this many.
    Stored(Bound<&'a [u8]>, Bound<&'a [u8]>, u64),
    /// One the client knows to hold a value.
    Known(&'a [u8]),
}

impl Slicing {
    /// The `take` keys of a span from the one at `first` on: at most
    /// [`MOST_RANKED`].
    #[must_use]
    pub const fn new(first: Place, take: u64) -> Self {
        Self {
            known: BTreeMap::new(),
            first,
            take,
        }
    }

    /// Counts with what the client knows of `known`, instead of what the
    /// shard holds there.
    #[must_use]
    pub fn knowing(mut self, known: impl IntoIterator<Item = (Vec<u8>, Known)>) -> Self {
        self.known.extend(known);
        self
    }

    /// What it finds in `span` of `source`.
    ///
    /// # Errors
    ///
    /// When `source` cannot be read.
    pub fn read<H: Holding>(&self, span: &Span, source: &mut H) -> Result<Slice, H::Error> {
        let mut runs = Vec::new();
        let mut count = 0_u64;
        let mut start = Bound::Included(span.start());
        let inside = self.known.iter().filter(|(key, _)| span.contains(key));
        for (key, known) in inside {
            let stored = source.count_between(start, Bound::Excluded(key))?;
            runs.push(Run::Stored(start, Bound::Excluded(key), stored));
            count = count.saturating_add(stored);
            if *known == Known::Held {
                runs.push(Run::Known(key));
                count = count.saturating_add(1);
            }
            start = Bound::Excluded(key);
        }
        let stored = source.count_between(start, span.end().bound())?;
        runs.push(Run::Stored(start, span.end().bound(), stored));
        count = count.saturating_add(stored);

        let first = match self.first {
            Place::Ahead(ahead) => Some(ahead),
            Place::Behind(behind) => count
                .checked_sub(1)
                .and_then(|last| last.checked_sub(behind)),
        };
        let keys = match first {
            Some(first) => taken(source, &runs, first, self.take.min(MOST_RANKED))?,
            None => Vec::new(),
        };
        Ok(Slice { count, keys })
    }
}

impl Body for Slicing {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.known.len())?;
        for (key, known) in &self.known {
            put_bytes(out, key)?;
            out.push(match known {
                Known::Held => HELD,
                Known::Gone => GONE,
            });
        }
        self.first.encode(out);
        out.extend_from_slice(&self.take.to_le_bytes());
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut known = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            let key = reader.bytes()?.to_vec();
            let told = match reader.read::<u8>()? {
                HELD => Known::Held,
                GONE => Known::Gone,
                other => return Err(DecodeError::Tag(other)),
            };
            known.push((key, told));
        }
        let slicing = Self::new(Place::decode(reader)?, reader.read()?);
        Ok(slicing.knowing(known))
    }
}

/// The `take` keys of `runs` after the first `skip`.
fn taken<H: Holding>(
    source: &mut H,
    runs: &[Run<'_>],
    mut skip: u64,
    mut take: u64,
) -> Result<Vec<Sliced>, H::Error> {
    let mut keys = Vec::new();
    for run in runs {
        let holds = match run {
            Run::Stored(_, _, holds) => *holds,
            Run::Known(_) => 1,
        };
        if skip >= holds {
            skip = skip.saturating_sub(holds);
            continue;
        }
        if take == 0 {
            break;
        }
        let some = holds.saturating_sub(skip).min(take);
        match run {
            Run::Known(key) => keys.push(Sliced::Known(key.to_vec())),
            Run::Stored(start, end, _) => keys.extend(stored(source, (*start, *end), skip, some)?),
        }
        take = take.saturating_sub(some);
        skip = 0;
    }
    Ok(keys)
}

/// The `take` keys that `source` holds between two others, after the first
/// `skip`.
fn stored<H: Holding>(
    source: &mut H,
    (start, end): (Bound<&[u8]>, Bound<&[u8]>),
    skip: u64,
    take: u64,
) -> Result<Vec<Sliced>, H::Error> {
    let mut found = Vec::new();
    for key in source.some_between(start, end, skip, take)? {
        let held = source.held(&key)?;
        found.extend(held.map(|(value, lifetime)| Sliced::Stored {
            key,
            value,
            lifetime,
        }));
    }
    Ok(found)
}

impl Slice {
    /// How many keys of the span hold a value.
    #[must_use]
    pub const fn count(&self) -> u64 {
        self.count
    }

    /// Those asked for, in order.
    #[must_use]
    pub fn into_keys(self) -> Vec<Sliced> {
        self.keys
    }
}

impl Body for Slice {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.count.to_le_bytes());
        put_count(out, self.keys.len())?;
        self.keys.iter().try_for_each(|sliced| sliced.encode(out))
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = reader.read()?;
        let mut keys = Vec::new();
        for _ in 0..reader.read::<u32>()? {
            keys.push(Sliced::decode(reader)?);
        }
        Ok(Self { count, keys })
    }
}

impl Sliced {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Known(key) => {
                out.push(KNOWN);
                put_bytes(out, key)
            }
            Self::Stored {
                key,
                value,
                lifetime,
            } => {
                let deadline = lifetime.deadline();
                out.push(deadline.map_or(LASTING, |_| ENDING));
                if let Some(deadline) = deadline {
                    out.extend_from_slice(&deadline.micros().to_le_bytes());
                }
                put_bytes(out, key)?;
                put_bytes(out, value)
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let lifetime = match reader.read::<u8>()? {
            KNOWN => return Ok(Self::Known(reader.bytes()?.to_vec())),
            LASTING => Lifetime::Lasting,
            ENDING => Lifetime::Until(Deadline::from_micros(reader.read()?)),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::Stored {
            key: reader.bytes()?.to_vec(),
            value: reader.bytes()?.to_vec(),
            lifetime,
        })
    }
}

const HELD: u8 = 1;
const GONE: u8 = 2;

const KNOWN: u8 = 1;
const LASTING: u8 = 2;
const ENDING: u8 = 3;

#[cfg(test)]
mod tests;
