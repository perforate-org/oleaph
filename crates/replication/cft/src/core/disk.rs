//! How much of the log in memory the disk holds, as the driver reports
//! its syncs.

use std::collections::VecDeque;

use crate::log::Entry;
use crate::position::Index;

/// Names one write the core asks for, so that the driver can report
/// which writes a sync made durable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WriteId(u64);

impl WriteId {
    /// The raw id.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// The id of a core's first write.
    #[cfg(test)]
    pub(crate) const fn first() -> Self {
        Self(0)
    }
}

/// The prefix of the log in memory that the disk holds: `durable` in
/// `specs/raft/raft.qnt`, the common prefix of `log` and `disk`.
///
/// A write keeps the log's first entries and appends after them; until a
/// sync makes it durable, the disk still holds what was there, so a write
/// that cuts the log cuts the durable prefix at once, and cuts what the
/// writes before it will make durable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Disk {
    durable: Index,
    /// Writes not yet synced, oldest first, each with the end of the log
    /// it leaves on disk, as later cuts have shortened it.
    pending: VecDeque<(WriteId, Index)>,
    /// The firm entries past `durable`, oldest first.
    firm: VecDeque<Index>,
    next: u64,
}

impl Disk {
    /// A disk that holds the log up to `durable`.
    pub(crate) const fn new(durable: Index) -> Self {
        Self {
            durable,
            pending: VecDeque::new(),
            firm: VecDeque::new(),
            next: 0,
        }
    }

    /// How much of a log that ends at `last` counts from memory: all of it
    /// before the first firm entry that the disk does not hold.
    pub(crate) fn loose(&self, last: Index) -> Index {
        self.firm.front().map_or(last, |firm| firm.prev())
    }

    /// How much of the log the disk holds.
    pub(crate) const fn durable(&self) -> Index {
        self.durable
    }

    /// Records a write that keeps the first `keep` entries and puts
    /// `entries` after them.
    pub(crate) fn write(&mut self, keep: Index, entries: &[Entry]) -> WriteId {
        self.firm.retain(|firm| *firm <= keep);
        let mut end = keep;
        for entry in entries {
            end = end.next().unwrap_or(end);
            if entry.is_firm() {
                self.firm.push_back(end);
            }
        }
        self.durable = self.durable.min(keep);
        for (_, pending) in &mut self.pending {
            *pending = (*pending).min(keep);
        }
        let id = WriteId(self.next);
        self.next = self.next.saturating_add(1);
        self.pending.push_back((id, end));
        id
    }

    /// Records that the disk holds a snapshot up to `base` in place of
    /// the whole log, synced at once: no write before it makes more of the
    /// log durable.
    pub(crate) fn reset(&mut self, base: Index) {
        self.durable = base;
        self.firm.clear();
        for (_, end) in &mut self.pending {
            *end = (*end).min(base);
        }
    }

    /// Records that the disk holds every write up to `id`.
    pub(crate) fn synced(&mut self, id: WriteId) {
        while let Some(&(pending, end)) = self.pending.front() {
            if pending > id {
                break;
            }
            self.durable = self.durable.max(end);
            let _synced: Option<(WriteId, Index)> = self.pending.pop_front();
        }
        let durable = self.durable;
        self.firm.retain(|firm| *firm > durable);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::log::Payload;
    use crate::members::Members;
    use crate::position::Term;

    /// `count` entries that hold nothing.
    fn blanks(count: usize) -> Vec<Entry> {
        vec![Entry::new(Term::ZERO, Payload::Blank); count]
    }

    #[test]
    fn a_sync_makes_the_writes_up_to_it_durable() {
        let mut disk = Disk::new(Index::ZERO);
        let first = disk.write(Index::ZERO, &blanks(2));
        let second = disk.write(Index::new(2), &blanks(1));
        assert_eq!(disk.durable(), Index::ZERO, "nothing synced");
        disk.synced(first);
        assert_eq!(disk.durable(), Index::new(2), "the first write");
        disk.synced(second);
        assert_eq!(disk.durable(), Index::new(3), "both");
    }

    #[test]
    fn a_snapshot_in_place_of_the_log_is_all_the_disk_holds() {
        let mut disk = Disk::new(Index::new(2));
        let before = disk.write(Index::new(2), &blanks(4));
        disk.reset(Index::new(4));
        assert_eq!(disk.durable(), Index::new(4), "the snapshot, synced");
        disk.synced(before);
        assert_eq!(
            disk.durable(),
            Index::new(4),
            "the write before it holds nothing past it"
        );
        let after = disk.write(Index::new(4), &blanks(1));
        disk.synced(after);
        assert_eq!(disk.durable(), Index::new(5), "a write after it");
    }

    #[test]
    fn a_cut_shortens_what_is_and_what_will_be_durable() {
        let mut disk = Disk::new(Index::new(3));
        let first = disk.write(Index::new(3), &blanks(2));
        // A new leader's entries replace everything after the first one.
        let second = disk.write(Index::new(1), &blanks(1));
        assert_eq!(
            disk.durable(),
            Index::new(1),
            "the disk still holds the old second entry"
        );
        disk.synced(first);
        assert_eq!(
            disk.durable(),
            Index::new(1),
            "the first write's entries were cut"
        );
        disk.synced(second);
        assert_eq!(disk.durable(), Index::new(2), "the new second entry");
    }
    #[test]
    fn a_log_in_memory_counts_up_to_the_first_firm_entry_not_durable() {
        let of = |payload| Entry::new(Term::ZERO, payload);
        let command = || of(Payload::Command([1].into()));
        let firm = || of(Payload::Firm([2].into()));
        let change = of(Payload::Change(Members::new(
            BTreeSet::new(),
            BTreeSet::new(),
        )));
        let mut disk = Disk::new(Index::ZERO);
        let first = disk.write(Index::ZERO, &[command(), command()]);
        assert_eq!(disk.loose(Index::new(2)), Index::new(2), "all of it");
        let second = disk.write(Index::new(2), &[command(), firm(), command()]);
        let third = disk.write(Index::new(5), &[change, command()]);
        let last = Index::new(7);
        assert_eq!(disk.loose(last), Index::new(3), "up to the command");
        disk.synced(first);
        assert_eq!(disk.loose(last), Index::new(3), "it is still not durable");
        disk.synced(second);
        assert_eq!(disk.loose(last), Index::new(5), "up to the change");
        disk.synced(third);
        assert_eq!(disk.loose(last), last, "all of it again");
    }

    #[test]
    fn a_firm_entry_that_was_cut_holds_nothing_back() {
        let firm = || Entry::new(Term::ZERO, Payload::Firm([2].into()));
        let mut disk = Disk::new(Index::ZERO);
        let _first = disk.write(Index::ZERO, &[firm(), firm()]);
        let _second = disk.write(Index::new(1), &blanks(2));
        assert_eq!(disk.loose(Index::new(3)), Index::ZERO, "the first stays");
        let _third = disk.write(Index::ZERO, &blanks(1));
        assert_eq!(disk.loose(Index::new(1)), Index::new(1), "both went");
        let _fourth = disk.write(Index::new(1), &[firm()]);
        disk.reset(Index::new(4));
        assert_eq!(disk.loose(Index::new(5)), Index::new(5), "a snapshot");
    }

    #[test]
    fn a_firm_entry_on_disk_holds_nothing_back() {
        let firm = Entry::new(Term::ZERO, Payload::Firm([2].into()));
        let mut disk = Disk::new(Index::ZERO);
        let write = disk.write(Index::ZERO, &[firm]);
        assert_eq!(disk.loose(Index::new(1)), Index::ZERO, "not yet");
        disk.synced(write);
        assert_eq!(disk.loose(Index::new(1)), Index::new(1), "the last entry");
    }
}
