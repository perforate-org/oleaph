//! Reads of a list: [`Members`] named by their places, so their keys
//! keep list order, each holding a value. A window of its values is
//! found as a [`Ranking`](super::Ranking) finds one of a sorted set's
//! members: a crash fault tolerant shard's leader counts the keys down
//! its tree, so a read takes a few steps however far down the list it
//! reaches.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::Members;

use super::ranking::{
    MOST_RANKED, Order, Place, Sorted, held_of, put_count, put_place, read_count, read_place,
    spanning, window,
};

/// A read of the values of a list from one place to another, as `LRANGE`
/// reads them.
///
/// Places past the values are cut off, as Redis cuts them. It answers
/// [`Indexed`], of the list as it was at one version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Indexing {
    list: Members,
    first: Place,
    last: Place,
    refused: Vec<Vec<u8>>,
}

/// What a [`Indexing`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Indexed {
    /// A key it refuses holds a value: the name holds something other
    /// than a list.
    Refused(Vec<u8>),
    /// The values of the window, in list order: none when the list is
    /// empty or the window misses it.
    Window {
        /// How many values the list holds.
        length: u64,
        /// The values of the window.
        values: Vec<Vec<u8>>,
    },
}

impl Indexing {
    /// The values of the list `members` from `first` to `last`.
    #[must_use]
    pub const fn new(members: Members, first: Place, last: Place) -> Self {
        Self {
            list: members,
            first,
            last,
            refused: Vec::new(),
        }
    }

    /// Refuses to read the list while any of `keys` holds a value: they
    /// say its name holds something else.
    #[must_use]
    pub fn refusing(mut self, keys: impl IntoIterator<Item = Vec<u8>>) -> Self {
        self.refused.extend(keys);
        self
    }

    /// The key it is routed by: the list's head.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        self.list.head()
    }

    /// The keys it reads, from first to past the last: the list's, and
    /// those it refuses.
    #[must_use]
    pub fn span(&self) -> (Vec<u8>, Vec<u8>) {
        spanning(&self.list, &self.refused)
    }

    /// What it finds in `source`: at most [`MOST_RANKED`] values.
    ///
    /// # Errors
    ///
    /// When `source` cannot be read.
    pub fn read<S: Sorted>(&self, source: &S) -> Result<Indexed, S::Error> {
        if let Some(key) = held_of(source, &self.refused)? {
            return Ok(Indexed::Refused(key));
        }
        // Members left behind by a list that is gone are in none.
        if source.value(self.list.head())?.is_none() {
            return Ok(Indexed::empty(0));
        }
        let (start, end) = (self.list.prefix(), self.list.end());
        let length = source.count(start, &end)?;
        let Some((from, to)) = window(length, self.first, self.last, Order::Rising) else {
            return Ok(Indexed::empty(length));
        };
        let Some(found) = source.nth(start, &end, from)? else {
            return Ok(Indexed::empty(length));
        };
        let take = to.saturating_sub(from).saturating_add(1).min(MOST_RANKED);
        let mut values = Vec::new();
        for key in source.keys(&found, &end, take)? {
            values.extend(source.value(&key)?);
        }
        Ok(Indexed::Window { length, values })
    }

    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_bytes(out, self.list.head())?;
        put_count(out, self.refused.len())?;
        self.refused
            .iter()
            .try_for_each(|key| put_bytes(out, key))?;
        put_place(out, self.first);
        put_place(out, self.last);
        Ok(())
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let list = Members::new(reader.bytes()?);
        let mut refused = Vec::new();
        for _ in 0..read_count(reader)? {
            refused.push(reader.bytes()?.to_vec());
        }
        Ok(Self {
            list,
            first: read_place(reader)?,
            last: read_place(reader)?,
            refused,
        })
    }
}

const INDEXED_REFUSED: u8 = 1;
const INDEXED_WINDOW: u8 = 2;

impl Indexed {
    /// No values of a list of `length`.
    const fn empty(length: u64) -> Self {
        Self::Window {
            length,
            values: Vec::new(),
        }
    }

    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Refused(key) => {
                out.push(INDEXED_REFUSED);
                put_bytes(out, key)?;
            }
            Self::Window { length, values } => {
                out.push(INDEXED_WINDOW);
                out.extend_from_slice(&length.to_le_bytes());
                put_count(out, values.len())?;
                values.iter().try_for_each(|value| put_bytes(out, value))?;
            }
        }
        Ok(())
    }

    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match reader.read::<u8>()? {
            INDEXED_REFUSED => Self::Refused(reader.bytes()?.to_vec()),
            INDEXED_WINDOW => {
                let length = reader.read()?;
                let mut values = Vec::new();
                for _ in 0..read_count(reader)? {
                    values.push(reader.bytes()?.to_vec());
                }
                Self::Window { length, values }
            }
            other => return Err(DecodeError::Tag(other)),
        })
    }
}

#[cfg(test)]
mod tests;
