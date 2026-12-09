//! The entries a replica holds in memory, whatever its disk holds yet.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::members::Members;
use crate::position::{Index, Position, Term};

const BLANK: u8 = 0;
const COMMAND: u8 = 1;
const CHANGE: u8 = 2;

/// A command longer than the `u32` length prefix holds.
pub(crate) fn too_long(len: usize) -> io::Error {
    io::Error::other(format!("{len} bytes or items are too many to encode"))
}

/// What an entry carries.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Payload {
    /// Nothing: the entry a new leader appends first, so that it commits
    /// an entry of its own term and, with it, every earlier one.
    Blank,
    /// A client's command, which the state machine reads.
    Command(Vec<u8>),
    /// A change of members, which a replica takes as soon as its log
    /// holds it, committed or not.
    Change(Members),
}

/// One entry of the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    term: Term,
    payload: Payload,
}

impl Entry {
    /// `payload`, appended by the leader of `term`.
    #[must_use]
    pub const fn new(term: Term, payload: Payload) -> Self {
        Self { term, payload }
    }

    /// The term of the leader that appended it.
    #[must_use]
    pub const fn term(&self) -> Term {
        self.term
    }

    /// What it carries.
    #[must_use]
    pub const fn payload(&self) -> &Payload {
        &self.payload
    }

    /// Appends the entry's binary form to `out`.
    ///
    /// # Errors
    ///
    /// When its command is longer than `u32::MAX` bytes.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.term().get().to_le_bytes());
        match self.payload() {
            Payload::Blank => out.push(BLANK),
            Payload::Command(command) => {
                out.push(COMMAND);
                put_bytes(out, command).map_err(|_| too_long(command.len()))?;
            }
            Payload::Change(members) => {
                out.push(CHANGE);
                members.encode(out)?;
            }
        }
        Ok(())
    }

    /// Reads an entry off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when the input ends inside it and
    /// [`DecodeError::Tag`] for an unknown kind of payload.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let term = Term::new(reader.read()?);
        let payload = match reader.read::<u8>()? {
            BLANK => Payload::Blank,
            COMMAND => Payload::Command(reader.bytes()?.to_vec()),
            CHANGE => Payload::Change(Members::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(term, payload))
    }
}

/// The log in memory: every entry from index 1 on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Log {
    entries: Vec<Entry>,
}

/// What [`Log::merge`] changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Merged {
    /// The log already held every entry.
    Held,
    /// The log kept its first `keep` entries and took new ones after them.
    Took {
        /// How many entries it kept.
        keep: Index,
    },
}

impl Log {
    pub(crate) const fn new(entries: Vec<Entry>) -> Self {
        Self { entries }
    }

    /// The index of the last entry.
    pub(crate) fn last_index(&self) -> Index {
        Index::ZERO.plus(self.entries.len()).unwrap_or(Index::ZERO)
    }

    /// The position of the last entry.
    pub(crate) fn last(&self) -> Position {
        let term = self.entries.last().map_or(Term::ZERO, Entry::term);
        Position::new(self.last_index(), term)
    }

    /// The entry at `index`.
    pub(crate) fn get(&self, index: Index) -> Option<&Entry> {
        let at = usize::try_from(index.get().checked_sub(1)?).ok()?;
        self.entries.get(at)
    }

    /// The term of the entry at `index`: term 0 at index 0, `None` past
    /// the end.
    pub(crate) fn term_at(&self, index: Index) -> Option<Term> {
        if index == Index::ZERO {
            Some(Term::ZERO)
        } else {
            self.get(index).map(Entry::term)
        }
    }

    /// The position of the entry at `index`.
    pub(crate) fn position(&self, index: Index) -> Option<Position> {
        self.term_at(index).map(|term| Position::new(index, term))
    }

    /// Whether the log holds an entry at `position`.
    pub(crate) fn holds(&self, position: Position) -> bool {
        self.term_at(position.index()) == Some(position.term())
    }

    /// The entries after the first `after`.
    pub(crate) fn after(&self, after: Index) -> &[Entry] {
        usize::try_from(after.get())
            .ok()
            .and_then(|from| self.entries.get(from..))
            .unwrap_or_default()
    }

    /// The last change of members among the first `upto` entries, and its
    /// index.
    pub(crate) fn last_change(&self, upto: Index) -> Option<(Index, &Members)> {
        let upto = usize::try_from(upto.get()).ok()?;
        let held = self.entries.get(..upto).unwrap_or(&self.entries);
        held.iter()
            .enumerate()
            .rev()
            .find_map(|(at, entry)| match entry.payload() {
                Payload::Change(members) => Some((Index::ZERO.plus(at.checked_add(1)?)?, members)),
                Payload::Blank | Payload::Command(_) => None,
            })
    }

    /// Appends `entry` and returns its index.
    pub(crate) fn push(&mut self, entry: Entry) -> Index {
        self.entries.push(entry);
        self.last_index()
    }

    /// Takes `entries`, which follow the first `prev` entries in the
    /// leader's log, as `specs/raft/raft.qnt`'s `merged` does: an entry
    /// that differs from the one at its index cuts the log there, and an
    /// entry already held changes nothing, so a stale message never cuts
    /// what a later one appended.
    pub(crate) fn merge(&mut self, prev: Index, entries: &[Entry]) -> Merged {
        let Ok(start) = usize::try_from(prev.get()) else {
            return Merged::Held;
        };
        let conflict = entries.iter().enumerate().find_map(|(offset, entry)| {
            let at = start.checked_add(offset)?;
            let held = self.entries.get(at)?;
            (held.term != entry.term).then_some(offset)
        });
        let fresh = match conflict {
            Some(offset) => offset,
            None => self.entries.len().saturating_sub(start).min(entries.len()),
        };
        let Some(new) = entries.get(fresh..).filter(|new| !new.is_empty()) else {
            return Merged::Held;
        };
        let keep = start.saturating_add(fresh);
        self.entries.truncate(keep);
        self.entries.extend_from_slice(new);
        Merged::Took {
            keep: Index::ZERO.plus(keep).unwrap_or(Index::ZERO),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(term: u64, value: u8) -> Entry {
        Entry::new(Term::new(term), Payload::Command(vec![value]))
    }

    fn log(entries: &[Entry]) -> Log {
        Log::new(entries.to_vec())
    }

    #[test]
    fn a_stale_message_cuts_nothing() {
        let mut held = log(&[entry(1, 1), entry(1, 2)]);
        assert_eq!(
            held.merge(Index::ZERO, &[entry(1, 1)]),
            Merged::Held,
            "already held"
        );
        assert_eq!(held.last_index(), Index::new(2), "both entries stay");
    }

    #[test]
    fn a_conflict_cuts_the_log_there() {
        let mut held = log(&[entry(1, 1), entry(1, 2), entry(1, 3)]);
        let merged = held.merge(Index::new(1), &[entry(1, 2), entry(2, 9)]);
        assert_eq!(
            merged,
            Merged::Took {
                keep: Index::new(2)
            },
            "the third entry differs"
        );
        assert_eq!(
            held,
            log(&[entry(1, 1), entry(1, 2), entry(2, 9)]),
            "cut at the third"
        );
    }

    #[test]
    fn new_entries_extend_the_log() {
        let mut held = log(&[entry(1, 1)]);
        let merged = held.merge(Index::ZERO, &[entry(1, 1), entry(1, 2)]);
        assert_eq!(
            merged,
            Merged::Took {
                keep: Index::new(1)
            },
            "the second is new"
        );
        assert_eq!(
            held.last(),
            Position::new(Index::new(2), Term::new(1)),
            "two entries"
        );
        assert_eq!(
            held.after(Index::new(1)),
            &[entry(1, 2)],
            "the one after the first"
        );
        assert!(held.after(Index::new(5)).is_empty(), "nothing past the end");
        assert_eq!(
            held.term_at(Index::ZERO),
            Some(Term::ZERO),
            "term 0 before the start"
        );
        assert_eq!(held.term_at(Index::new(3)), None, "no term past the end");
    }
}
