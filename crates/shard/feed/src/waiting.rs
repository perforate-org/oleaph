//! The newest records of a feed, which wait to be written together.

use std::io;

use crate::{Record, TOGETHER};

/// The newest records, which no file holds yet. A replica that stops before
/// they are written applies again what they tell of: its state is stored after
/// they are.
#[derive(Debug, Default)]
pub(crate) struct Waiting {
    /// All of them, one after another.
    bytes: Vec<u8>,
    /// Where each ends.
    ends: Vec<usize>,
}

impl Waiting {
    /// Adds `record`, and says how many bytes it takes.
    pub(crate) fn push(&mut self, record: &Record) -> io::Result<u64> {
        let start = self.bytes.len();
        record.encode(&mut self.bytes)?;
        let end = self.bytes.len();
        self.ends.push(end);
        Ok(to_u64(end.saturating_sub(start)))
    }

    /// How many there are.
    pub(crate) fn count(&self) -> u64 {
        to_u64(self.ends.len())
    }

    /// How many bytes they are.
    pub(crate) fn size(&self) -> u64 {
        to_u64(self.bytes.len())
    }

    /// Each of them, in order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &[u8]> {
        self.ends.iter().scan(0, |start, end| {
            let record = self.bytes.get(*start..*end);
            *start = *end;
            record
        })
    }

    /// Forgets them, as they are written.
    pub(crate) fn clear(&mut self) {
        self.bytes.clear();
        self.ends.clear();
        // A large record is no reason to hold as much from then on.
        let most = usize::try_from(TOGETHER).unwrap_or(usize::MAX);
        self.bytes.shrink_to(most.saturating_mul(2));
    }
}

fn to_u64(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}
