//! How much of the log in memory the disk holds, as the driver reports
//! its syncs.

use std::collections::VecDeque;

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
    next: u64,
}

impl Disk {
    /// A disk that holds the log up to `durable`.
    pub(crate) const fn new(durable: Index) -> Self {
        Self {
            durable,
            pending: VecDeque::new(),
            next: 0,
        }
    }

    /// How much of the log the disk holds.
    pub(crate) const fn durable(&self) -> Index {
        self.durable
    }

    /// Records a write that keeps the first `keep` entries and leaves the
    /// log ending at `end`.
    pub(crate) fn write(&mut self, keep: Index, end: Index) -> WriteId {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sync_makes_the_writes_up_to_it_durable() {
        let mut disk = Disk::new(Index::ZERO);
        let first = disk.write(Index::ZERO, Index::new(2));
        let second = disk.write(Index::new(2), Index::new(3));
        assert_eq!(disk.durable(), Index::ZERO, "nothing synced");
        disk.synced(first);
        assert_eq!(disk.durable(), Index::new(2), "the first write");
        disk.synced(second);
        assert_eq!(disk.durable(), Index::new(3), "both");
    }

    #[test]
    fn a_snapshot_in_place_of_the_log_is_all_the_disk_holds() {
        let mut disk = Disk::new(Index::new(2));
        let before = disk.write(Index::new(2), Index::new(6));
        disk.reset(Index::new(4));
        assert_eq!(disk.durable(), Index::new(4), "the snapshot, synced");
        disk.synced(before);
        assert_eq!(
            disk.durable(),
            Index::new(4),
            "the write before it holds nothing past it"
        );
        let after = disk.write(Index::new(4), Index::new(5));
        disk.synced(after);
        assert_eq!(disk.durable(), Index::new(5), "a write after it");
    }

    #[test]
    fn a_cut_shortens_what_is_and_what_will_be_durable() {
        let mut disk = Disk::new(Index::new(3));
        let first = disk.write(Index::new(3), Index::new(5));
        // A new leader's entries replace everything after the first one.
        let second = disk.write(Index::new(1), Index::new(2));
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
}
