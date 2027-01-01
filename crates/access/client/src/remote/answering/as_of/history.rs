//! What a shard changed after a moment, as
//! [`Call::History`](crate::remote::Call::History) asks for it.
//!
//! ```text
//! asked   = u64(after) u64(until)
//! history = 1 | 2 u64(since) | 3 shard u64(until) count u32 entry*
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::{Error, Replicated};
use oleaph_feed::{Changes, Entry, History};
use oleaph_shard::Shard;
use oleaph_storage::Deadline;

use crate::remote::{HISTORY, Reply, TRACED, failed, put_count};

const UNKEPT: u8 = 1;
const FORGOTTEN: u8 = 2;
const CHANGED: u8 = 3;

/// A question for what a shard changed after one moment, up to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Since {
    after: Deadline,
    until: Deadline,
}

impl Since {
    /// All that committed past `after`, up to `until`.
    #[must_use]
    pub const fn new(after: Deadline, until: Deadline) -> Self {
        Self { after, until }
    }

    /// The two moments.
    #[must_use]
    pub const fn time(self) -> (Deadline, Deadline) {
        (self.after, self.until)
    }

    pub(in crate::remote) fn encode(self, out: &mut Vec<u8>) {
        out.push(HISTORY);
        put_moment(out, self.after);
        put_moment(out, self.until);
    }

    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let after = Deadline::from_nanos(reader.read()?);
        let until = Deadline::from_nanos(reader.read()?);
        Ok(Self { after, until })
    }

    /// The answer of `replica`: any one tells what it knows, and the one that
    /// leads the shard sees to it that an idle shard ends nothing early.
    pub(in crate::remote::answering) async fn answer(self, replica: &impl Replicated) -> Reply {
        let known = match self.find(replica, Deadline::ZERO) {
            Ok(known) => known,
            Err(error) => return failed(error),
        };
        let History::Changed { changes, .. } = &known else {
            return told(known);
        };
        if !changes.entries.is_empty() || changes.until >= self.until {
            return told(known);
        }
        let ends = changes.until;
        match replica.pledge(self.until).await {
            Ok(pledged) => self.find(replica, pledged).map_or_else(failed, told),
            // That there was nothing for some time is worth telling too.
            Err(Error::NotLeader { .. }) if ends > self.after => told(known),
            Err(error) => failed(error),
        }
    }

    fn find(self, replica: &impl Replicated, pledged: Deadline) -> Result<History, Error> {
        let found = replica.changed(self.time(), pledged);
        found.map_err(|error| Error::Failed(error.into()))
    }
}

fn told(history: History) -> Reply {
    Reply::History(Box::new(history))
}

fn put_moment(out: &mut Vec<u8>, moment: Deadline) {
    out.extend_from_slice(&moment.nanos().to_le_bytes());
}

/// Appends `history`, tagged.
pub(in crate::remote) fn put_history(out: &mut Vec<u8>, history: &History) -> io::Result<()> {
    out.push(TRACED);
    match history {
        History::Unkept => out.push(UNKEPT),
        History::Forgotten(since) => {
            out.push(FORGOTTEN);
            put_moment(out, *since);
        }
        History::Changed { shard, changes } => {
            out.push(CHANGED);
            shard.encode(out)?;
            put_moment(out, changes.until);
            put_count(out, changes.entries.len())?;
            for entry in &changes.entries {
                entry.encode(out)?;
            }
        }
        other => return Err(io::Error::other(format!("{other:?} is not sent"))),
    }
    Ok(())
}

/// Reads what [`put_history`] wrote past its tag.
pub(in crate::remote) fn read_history(reader: &mut Reader<'_>) -> Result<History, DecodeError> {
    match reader.read::<u8>()? {
        UNKEPT => Ok(History::Unkept),
        FORGOTTEN => Ok(History::Forgotten(Deadline::from_nanos(reader.read()?))),
        CHANGED => {
            let shard = Shard::decode(reader)?;
            let until = Deadline::from_nanos(reader.read()?);
            let count = reader.read::<u32>()?;
            let entries = (0..count).map(|_| Entry::decode(reader));
            let entries = entries.collect::<Result<_, _>>()?;
            let changes = Changes::new(entries, until);
            Ok(History::Changed { shard, changes })
        }
        other => Err(DecodeError::Tag(other)),
    }
}
