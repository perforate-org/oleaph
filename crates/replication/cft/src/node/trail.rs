//! What a replica applied lately, for whoever copies its log elsewhere.
//!
//! A replica puts a snapshot in place of the entries it applied when that
//! suits it, so an archive that copies them could come too late. A
//! [`Trail`] keeps them apart, until the archive says that it has them, or
//! until they take more bytes than it may: an archive that finds some gone
//! begins again from an image. Nothing waits for it.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use crate::log::{Entry, Payload};
use crate::position::{Index, Term};

/// The last entries a replica applied, in log order with none left out.
/// Clones share them.
#[derive(Debug, Clone)]
pub struct Trail(Arc<Mutex<Kept>>);

#[derive(Debug)]
struct Kept {
    /// The entry before the first it keeps.
    before: Index,
    entries: VecDeque<Entry>,
    /// How many bytes the entries take, and may.
    bytes: u64,
    most: u64,
}

/// What a trail keeps after an index.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Trailed {
    /// These entries, one at least, each following the one before, the first
    /// right after the index.
    Entries(Vec<Entry>),
    /// Not all of them: the trail begins after this index.
    Gone(Index),
}

impl Trail {
    /// One that keeps entries of up to `most` bytes.
    #[must_use]
    pub fn new(most: u64) -> Self {
        Self(Arc::new(Mutex::new(Kept {
            before: Index::ZERO,
            entries: VecDeque::new(),
            bytes: 0,
            most,
        })))
    }

    /// The entries after `index`, as many as take up to `bytes` bytes, but
    /// one at least. `None` when the replica applied nothing since.
    #[must_use]
    pub fn after(&self, index: Index, bytes: u64) -> Option<Trailed> {
        let kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if index < kept.before {
            return Some(Trailed::Gone(kept.before));
        }
        let mut taken = 0_u64;
        let entries: Vec<Entry> = kept
            .entries
            .iter()
            .skip(index.since(kept.before))
            .take_while(|entry| {
                let first = taken == 0;
                taken = taken.saturating_add(weight(entry));
                first || taken <= bytes
            })
            .cloned()
            .collect();
        drop(kept);
        (!entries.is_empty()).then_some(Trailed::Entries(entries))
    }

    /// The term of the entry at `index`, if it keeps it.
    #[must_use]
    pub fn term(&self, index: Index) -> Option<Term> {
        let kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let after = index.since(kept.before).checked_sub(1)?;
        kept.entries.get(after).map(Entry::term)
    }

    /// How many bytes the entries it keeps take: those not copied yet, as far
    /// as it was told.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).bytes
    }

    /// Forgets the entries up to `index`, which were copied.
    pub fn forget(&self, index: Index) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for _copied in 0..index.since(kept.before) {
            if !kept.shift() {
                break;
            }
        }
    }

    /// Begins after `at`, where the log of a replica that starts does, with
    /// the entries `applied` gives, those its machine applied before.
    pub(super) fn begin<'e>(&self, at: Index, applied: impl Fn(Index) -> Option<&'e Entry>) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.entries.clear();
        kept.bytes = 0;
        kept.before = at;
        drop(kept);
        let mut index = at;
        while let Some(next) = index.next()
            && let Some(entry) = applied(next)
        {
            self.note(next, entry);
            index = next;
        }
    }

    /// Keeps `entry`, which the replica applied at `index`. After a gap, as
    /// when it took a leader's image in place of the entries before, it
    /// keeps only what comes from here on.
    pub(super) fn note(&self, index: Index, entry: &Entry) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let last = kept.before.plus(kept.entries.len());
        if last.and_then(Index::next) != Some(index) {
            kept.entries.clear();
            kept.bytes = 0;
            kept.before = Index::new(index.get().saturating_sub(1));
        }
        kept.bytes = kept.bytes.saturating_add(weight(entry));
        kept.entries.push_back(entry.clone());
        while kept.bytes > kept.most && kept.shift() {}
    }
}

impl Kept {
    /// Lets go of the first entry: whether there was one.
    fn shift(&mut self) -> bool {
        let Some(entry) = self.entries.pop_front() else {
            return false;
        };
        self.bytes = self.bytes.saturating_sub(weight(&entry));
        self.before = self.before.next().unwrap_or(self.before);
        true
    }
}

/// About how many bytes `entry` takes: its command, and what goes with it.
fn weight(entry: &Entry) -> u64 {
    /// A term, a tag, a length.
    const BESIDES: u64 = 16;
    let command = match entry.payload() {
        Payload::Command(command) => command.len(),
        Payload::Fast(fast) => fast.command().len(),
        Payload::Blank | Payload::Change(_) | Payload::Drop(_) => 0,
    };
    u64::try_from(command)
        .unwrap_or(u64::MAX)
        .saturating_add(BESIDES)
}

#[cfg(test)]
mod tests {
    use super::{Trail, Trailed};
    use crate::log::{Entry, Payload};
    use crate::position::{Index, Term};

    /// An entry that weighs 20.
    fn entry(tag: u8) -> Entry {
        Entry::new(Term::new(1), Payload::Command(vec![tag; 4]))
    }

    fn entries(tags: impl IntoIterator<Item = u8>) -> Option<Trailed> {
        let entries: Vec<Entry> = tags.into_iter().map(entry).collect();
        (!entries.is_empty()).then_some(Trailed::Entries(entries))
    }

    fn noted(trail: &Trail, tags: impl IntoIterator<Item = u8>) {
        for tag in tags {
            trail.note(Index::new(tag.into()), &entry(tag));
        }
    }

    #[test]
    fn a_trail_gives_the_entries_after_an_index() {
        let trail = Trail::new(1000);
        assert_eq!(trail.after(Index::ZERO, 1000), None, "none yet");
        noted(&trail, 1..=4);
        assert_eq!(trail.after(Index::ZERO, 1000), entries(1..=4));
        assert_eq!(trail.after(Index::new(2), 1000), entries(3..=4));
        assert_eq!(trail.after(Index::new(4), 1000), None, "no more");
        assert_eq!(trail.after(Index::new(9), 1000), None, "ahead");
        assert_eq!(trail.after(Index::ZERO, 40), entries(1..=2), "two fit");
        assert_eq!(trail.term(Index::new(4)), Some(Term::new(1)));
        assert_eq!(trail.term(Index::ZERO), None, "none");
        assert_eq!(trail.term(Index::new(5)), None, "not yet");
        assert_eq!(trail.after(Index::ZERO, 39), entries([1]), "one does");
        assert_eq!(trail.after(Index::ZERO, 1), entries([1]), "at least one");
    }

    #[test]
    fn a_trail_lets_go_of_what_was_copied() {
        let trail = Trail::new(1000);
        noted(&trail, 1..=4);
        assert_eq!(trail.bytes(), 80);
        trail.forget(Index::new(3));
        assert_eq!(trail.bytes(), 20);
        assert_eq!(
            trail.after(Index::new(2), 1000),
            Some(Trailed::Gone(Index::new(3)))
        );
        assert_eq!(trail.after(Index::new(3), 1000), entries([4]));
        trail.forget(Index::new(9));
        noted(&trail, [5]);
        assert_eq!(trail.after(Index::new(4), 1000), entries([5]), "goes on");
    }

    #[test]
    fn a_trail_lets_go_of_the_first_when_full() {
        let trail = Trail::new(40);
        noted(&trail, 1..=2);
        assert_eq!(trail.after(Index::ZERO, 1000), entries(1..=2), "just fits");
        noted(&trail, [3]);
        assert_eq!(
            trail.after(Index::ZERO, 1000),
            Some(Trailed::Gone(Index::new(1)))
        );
        assert_eq!(trail.after(Index::new(1), 1000), entries(2..=3));
    }

    #[test]
    fn a_trail_begins_where_the_log_of_a_replica_does() {
        let trail = Trail::new(1000);
        noted(&trail, 1..=2);
        let log = [5, 6].map(entry);
        trail.begin(Index::new(4), |index| log.get(index.since(Index::new(5))));
        assert_eq!(
            trail.after(Index::new(3), 1000),
            Some(Trailed::Gone(Index::new(4)))
        );
        noted(&trail, [7]);
        assert_eq!(trail.after(Index::new(4), 1000), entries(5..=7));
    }

    #[test]
    fn a_trail_begins_again_after_a_gap() {
        let trail = Trail::new(40);
        noted(&trail, 1..=2);
        noted(&trail, 8..=9);
        assert_eq!(
            trail.after(Index::new(2), 1000),
            Some(Trailed::Gone(Index::new(7)))
        );
        assert_eq!(trail.after(Index::new(7), 1000), entries(8..=9), "both fit");
    }
}
