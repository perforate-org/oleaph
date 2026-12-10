//! The Raft log, kept in memory and made durable in a signed WAL.
//!
//! Every change is one record appended to the WAL: entries, truncations,
//! purges, votes and the committed position. Each is synced with one
//! `fdatasync` before it returns, except appended entries under
//! [`Flush::Every`], which a timer syncs. The WAL stays append-only;
//! truncations and purges are records too, and opening the store replays
//! them in order. A whole WAL segment is deleted once no record in it is
//! needed any more.
//!
//! A replica that crashed under [`Flush::Every`] may have lost entries it
//! acknowledged, so it opens [`Recall::Forgetful`] and stays so, across
//! restarts, until it is told it caught up.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::io;
use std::ops::RangeBounds;
use std::path::Path;
use std::sync::{Arc, Weak};

use oleaph_crypto::SigningKey;
use oleaph_metrics::Histogram;
use oleaph_wal::{Integrity, Lsn, Start, Wal};
use openraft::storage::{IOFlushed, RaftLogStorage};
use openraft::{LogState, OptionalSend, RaftLogReader};
use parking_lot::Mutex;

use crate::codec::Record;
use crate::config::{Config, Entry};
use crate::error::{Error, Result};
use crate::types::{Flush, LogId, Recall, Vote};

/// The log store of one replica. Clones share the same log.
#[derive(Debug, Clone)]
pub struct LogStore {
    log: Arc<Mutex<Log>>,
}

/// An entry and the WAL record that holds it.
#[derive(Debug, Clone)]
struct Stored {
    entry: Entry,
    lsn: Lsn,
}

#[derive(Debug)]
struct Log {
    wal: Wal,
    entries: BTreeMap<u64, Stored>,
    purged: Option<LogId>,
    vote: Option<Vote>,
    committed: Committed,
    flush: Flush,
    recall: Recall,
    /// The position after the last record a sync covered.
    synced: Lsn,
}

/// Whether a write returns before its sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sync {
    /// It is synced before the write returns.
    Now,
    /// It waits for the next sync, if the log syncs only so often.
    AsFlushed,
}

/// The newest entry known to be committed, and the newest one written down.
///
/// Losing the committed position is safe, so it is not synced on its own:
/// it goes into the WAL with the next record that is.
#[derive(Debug, Clone, Copy, Default)]
struct Committed {
    known: Option<LogId>,
    logged: Option<LogId>,
}

impl LogStore {
    /// Opens the log in `dir`, signing it with `key`, and replays it.
    ///
    /// # Errors
    ///
    /// When the WAL is damaged or was signed with another key, and when a
    /// record does not decode.
    pub fn open(dir: &Path, key: SigningKey) -> Result<Self> {
        let mut options = oleaph_wal::Options::default();
        options.integrity = Integrity::Signed(key);
        let mut replayed = Replayed::default();
        let (wal, _) = Wal::open(dir, options, Start::Oldest, |lsn, payload| {
            let record = Record::decode(payload).map_err(|source| Error::Record { lsn, source })?;
            replayed.apply(lsn, record);
            Ok::<(), Error>(())
        })?;
        let recall = replayed.recall();
        let Replayed {
            entries,
            purged,
            vote,
            committed,
            flush,
            ..
        } = replayed;
        let synced = wal.next_lsn();
        let mut log = Log {
            wal,
            entries,
            purged,
            vote,
            committed: Committed {
                known: committed,
                logged: committed,
            },
            flush,
            recall,
            synced,
        };
        log.open()?;
        Ok(Self {
            log: Arc::new(Mutex::new(log)),
        })
    }

    /// When the log syncs appended entries.
    #[must_use]
    pub fn flush(&self) -> Flush {
        self.log.lock().flush
    }

    /// Syncs appended entries as `flush` says from now on. What was
    /// appended before is synced first.
    ///
    /// # Errors
    ///
    /// When the WAL fails.
    pub fn set_flush(&self, flush: Flush) -> Result<()> {
        self.log.lock().set_flush(flush)
    }

    /// Whether the log holds every entry this replica acknowledged.
    #[must_use]
    pub fn recall(&self) -> Recall {
        self.log.lock().recall
    }

    /// Records that this replica caught up with a leader: it holds every
    /// entry it acknowledges again.
    ///
    /// # Errors
    ///
    /// When the WAL fails.
    pub fn recalled(&self) -> Result<()> {
        self.log.lock().recalled()
    }

    /// Syncs the entries appended since the last sync, if any.
    ///
    /// # Errors
    ///
    /// When the WAL fails.
    pub fn sync(&self) -> Result<()> {
        self.log.lock().sync()
    }

    /// Syncs everything and records that the replica stopped cleanly, so
    /// that it opens again [`Recall::Whole`] unless it was forgetful.
    ///
    /// # Errors
    ///
    /// When the WAL fails.
    pub fn stop(&self) -> Result<()> {
        self.log
            .lock()
            .write(&[Record::Stopped], Sync::Now)
            .map(drop)
    }

    /// How long each `fdatasync` of the log took, since it opened.
    #[must_use]
    pub fn syncs(&self) -> Arc<Histogram> {
        self.log.lock().wal.syncs()
    }

    /// The vote the log holds.
    pub(crate) fn vote(&self) -> Option<Vote> {
        self.log.lock().vote
    }

    /// The last entry the log holds, or the last it purged.
    pub(crate) fn last(&self) -> Option<LogId> {
        self.log.lock().state().1
    }

    /// The id of the entry at `index`, if the log holds it or purged
    /// through it.
    pub(crate) fn log_id(&self, index: u64) -> Option<LogId> {
        let log = self.log.lock();
        log.entries
            .get(&index)
            .map(|stored| stored.entry.log_id)
            .or_else(|| log.purged.filter(|purged| purged.index == index))
    }

    /// Starts a log in `dir`, signed with `key`, that holds this one's
    /// vote and flush and nothing else, and has forgotten: the replica it
    /// belongs to dropped entries it acknowledged.
    ///
    /// # Errors
    ///
    /// When the WAL fails.
    pub(crate) fn forgotten(&self, dir: &Path, key: SigningKey) -> Result<()> {
        let (vote, flush) = {
            let log = self.log.lock();
            (log.vote, log.flush)
        };
        let mut records: Vec<Record> = vote.map(Record::Vote).into_iter().collect();
        records.extend([Record::Flush(flush), Record::Forgot]);
        let fresh = Self::open(dir, key)?;
        let mut log = fresh.log.lock();
        log.write(&records, Sync::Now).map(drop)
    }

    /// A handle that syncs this log while the log is open, for a timer.
    #[must_use]
    pub fn flusher(&self) -> Flusher {
        Flusher(Arc::downgrade(&self.log))
    }
}

/// Syncs a log every so often, as its [`Flush`] says, while it is open.
#[derive(Debug, Clone)]
pub struct Flusher(Weak<Mutex<Log>>);

impl Flusher {
    /// Syncs the log's appended entries, and returns how long to wait
    /// before the next call. `None` once the log is closed or syncs every
    /// append itself.
    ///
    /// # Errors
    ///
    /// When the WAL fails.
    pub fn flush(&self) -> Result<Option<std::time::Duration>> {
        let Some(log) = self.0.upgrade() else {
            return Ok(None);
        };
        let mut log = log.lock();
        log.sync()?;
        Ok(match log.flush {
            Flush::EachAppend => None,
            Flush::Every(period) | Flush::Leader(period) => Some(period),
        })
    }
}

/// The log as replaying its records rebuilds it.
#[derive(Debug)]
struct Replayed {
    entries: BTreeMap<u64, Stored>,
    purged: Option<LogId>,
    vote: Option<Vote>,
    committed: Option<LogId>,
    flush: Flush,
    /// Whether a forgetful replica has not caught up since.
    forgot: Recall,
    /// Whether the last record says the replica stopped cleanly.
    ending: Ending,
}

/// How the log's last session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    Stopped,
    Crashed,
}

impl Default for Replayed {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            purged: None,
            vote: None,
            committed: None,
            flush: Flush::EachAppend,
            forgot: Recall::Whole,
            ending: Ending::Stopped,
        }
    }
}

impl Replayed {
    fn apply(&mut self, lsn: Lsn, record: Record) {
        self.ending = Ending::Crashed;
        match record {
            Record::Entry(entry) => {
                drop(
                    self.entries
                        .insert(entry.log_id.index, Stored { entry: *entry, lsn }),
                );
            }
            Record::TruncateAfter(last) => truncate_after(&mut self.entries, last.as_ref()),
            Record::PurgeThrough(log_id) => {
                purge_through(&mut self.entries, &log_id);
                self.purged = Some(log_id);
            }
            Record::Vote(vote) => self.vote = Some(vote),
            Record::Committed(committed) => self.committed = committed,
            Record::Flush(flush) => self.flush = flush,
            Record::Stopped => self.ending = Ending::Stopped,
            Record::Forgot => self.forgot = Recall::Forgetful,
            Record::Recalled => self.forgot = Recall::Whole,
        }
    }

    /// Whether the replayed log holds every entry the replica
    /// acknowledged: not when it was forgetful and has not caught up, nor
    /// when it crashed while syncing only every so often.
    const fn recall(&self) -> Recall {
        match (self.forgot, self.flush, self.ending) {
            (Recall::Forgetful, _, _) | (_, Flush::Every(_), Ending::Crashed) => Recall::Forgetful,
            _ => Recall::Whole,
        }
    }
}

fn truncate_after(entries: &mut BTreeMap<u64, Stored>, last: Option<&LogId>) {
    match last {
        Some(last) => drop(entries.split_off(&last.index.saturating_add(1))),
        None => entries.clear(),
    }
}

fn purge_through(entries: &mut BTreeMap<u64, Stored>, log_id: &LogId) {
    *entries = entries.split_off(&log_id.index.saturating_add(1));
}

impl Log {
    /// Makes a forgetful replica's forgetting durable, and an open under
    /// [`Flush::Every`] the end of the log, so that a crash before the
    /// next stop is not taken for a clean one.
    fn open(&mut self) -> Result<()> {
        let mut records = Vec::new();
        if self.recall == Recall::Forgetful {
            records.push(Record::Forgot);
        }
        if matches!(self.flush, Flush::Every(_)) {
            records.push(Record::Flush(self.flush));
        }
        if !records.is_empty() {
            let _: Lsn = self.write(&records, Sync::Now)?;
        }
        Ok(())
    }

    /// Appends `records`, synced as `sync` and the flush say, and returns
    /// the position of the first. The committed position goes after them
    /// when it moved.
    fn write(&mut self, records: &[Record], sync: Sync) -> Result<Lsn> {
        let first = self.wal.next_lsn();
        let mut payloads: Vec<Vec<u8>> = records.iter().map(Record::encode).collect();
        let committed = self.committed;
        if committed.known != committed.logged {
            payloads.push(Record::Committed(committed.known).encode());
        }
        let _: Option<_> = self.wal.write_batch(&payloads)?;
        self.committed.logged = committed.known;
        if sync == Sync::Now || self.flush == Flush::EachAppend {
            self.sync()?;
        }
        Ok(first)
    }

    fn sync(&mut self) -> Result<()> {
        let next = self.wal.next_lsn();
        if self.synced != next {
            self.wal.sync()?;
            self.synced = next;
        }
        Ok(())
    }

    fn set_flush(&mut self, flush: Flush) -> Result<()> {
        if flush != self.flush {
            self.sync()?;
            self.flush = flush;
            let _: Lsn = self.write(&[Record::Flush(flush)], Sync::Now)?;
        }
        Ok(())
    }

    fn recalled(&mut self) -> Result<()> {
        if self.recall == Recall::Forgetful {
            let _: Lsn = self.write(&[Record::Recalled], Sync::Now)?;
            self.recall = Recall::Whole;
        }
        Ok(())
    }

    fn append(&mut self, entries: Vec<Entry>) -> Result<()> {
        let records: Vec<Record> = entries
            .into_iter()
            .map(|entry| Record::Entry(Box::new(entry)))
            .collect();
        let first = self.write(&records, Sync::AsFlushed)?;
        let mut lsn = first;
        for record in records {
            if let Record::Entry(entry) = record {
                drop(
                    self.entries
                        .insert(entry.log_id.index, Stored { entry: *entry, lsn }),
                );
            }
            lsn = lsn.next();
        }
        Ok(())
    }

    fn truncate_after(&mut self, last: Option<LogId>) -> Result<()> {
        let _: Lsn = self.write(&[Record::TruncateAfter(last)], Sync::Now)?;
        truncate_after(&mut self.entries, last.as_ref());
        Ok(())
    }

    fn save_vote(&mut self, vote: Vote) -> Result<()> {
        let _: Lsn = self.write(&[Record::Vote(vote)], Sync::Now)?;
        self.vote = Some(vote);
        Ok(())
    }

    const fn save_committed(&mut self, committed: Option<LogId>) {
        self.committed.known = committed;
    }

    /// Drops the entries up to `log_id`, then deletes the WAL segments that
    /// hold only records older than the oldest entry left.
    ///
    /// Everything from that entry on is replayed, so the records before it
    /// matter only for the vote and the committed position: both are
    /// written again here, after the purge record.
    fn purge(&mut self, log_id: LogId) -> Result<()> {
        purge_through(&mut self.entries, &log_id);
        let mut records = vec![Record::PurgeThrough(log_id)];
        records.extend(self.vote.map(Record::Vote));
        self.committed.logged = None;
        let first = self.write(&records, Sync::Now)?;
        self.purged = Some(log_id);
        let keep_from = self
            .entries
            .values()
            .next()
            .map_or(first, |stored| stored.lsn);
        let _purged: usize = self
            .wal
            .purge_through(Lsn::new(keep_from.get().saturating_sub(1)))?;
        Ok(())
    }

    fn state(&self) -> (Option<LogId>, Option<LogId>) {
        let purged = self.purged;
        let last = self
            .entries
            .values()
            .next_back()
            .map(|stored| stored.entry.log_id)
            .or(purged);
        (purged, last)
    }

    fn entries<R: RangeBounds<u64>>(&self, range: R) -> Vec<Entry> {
        self.entries
            .range(range)
            .map(|(_, stored)| stored.entry.clone())
            .collect()
    }
}

impl<C: Config> RaftLogReader<C> for LogStore {
    async fn try_get_log_entries<RB: RangeBounds<u64> + Clone + Debug + OptionalSend>(
        &mut self,
        range: RB,
    ) -> io::Result<Vec<Entry>> {
        Ok(self.log.lock().entries(range))
    }

    async fn read_vote(&mut self) -> io::Result<Option<Vote>> {
        Ok(self.log.lock().vote)
    }
}

impl<C: Config> RaftLogStorage<C> for LogStore {
    type LogReader = Self;

    async fn get_log_state(&mut self) -> io::Result<LogState<C>> {
        let (last_purged_log_id, last_log_id) = self.log.lock().state();
        Ok(LogState {
            last_purged_log_id,
            last_log_id,
        })
    }

    async fn get_log_reader(&mut self) -> Self::LogReader {
        self.clone()
    }

    async fn save_vote(&mut self, vote: &Vote) -> io::Result<()> {
        self.log.lock().save_vote(*vote).map_err(Error::into_io)
    }

    async fn save_committed(&mut self, committed: Option<LogId>) -> io::Result<()> {
        self.log.lock().save_committed(committed);
        Ok(())
    }

    async fn read_committed(&mut self) -> io::Result<Option<LogId>> {
        Ok(self.log.lock().committed.known)
    }

    async fn append<I>(&mut self, entries: I, callback: IOFlushed<C>) -> io::Result<()>
    where
        I: IntoIterator<Item = Entry> + OptionalSend,
        I::IntoIter: OptionalSend,
    {
        // Under `Flush::EachAppend` the append is synced before it returns,
        // so the entries are durable when the leader counts this replica
        // towards a quorum. Under `Flush::Every` they may not be: that is
        // what `Recall::Forgetful` answers for after a crash.
        let appended = self.log.lock().append(entries.into_iter().collect());
        match appended {
            Ok(()) => {
                callback.io_completed(Ok(()));
                Ok(())
            }
            Err(error) => {
                let error = error.into_io();
                callback.io_completed(Err(io::Error::new(error.kind(), error.to_string())));
                Err(error)
            }
        }
    }

    async fn truncate_after(&mut self, last_log_id: Option<LogId>) -> io::Result<()> {
        self.log
            .lock()
            .truncate_after(last_log_id)
            .map_err(Error::into_io)
    }

    async fn purge(&mut self, log_id: LogId) -> io::Result<()> {
        self.log.lock().purge(log_id).map_err(Error::into_io)
    }
}

#[cfg(test)]
mod tests {
    use oleaph_crypto::{Algorithm, SigningKey};
    use openraft::storage::{IOFlushed, RaftLogStorage};
    use openraft::{AsyncRuntime as _, EntryPayload};
    use openraft_rt_sim::SimRuntime;

    use super::LogStore;
    use crate::config::Entry;
    use crate::types::{Flush, LeaderId, LogId, NodeId, Recall, Vote};

    crate::declare_config!(Test, SimRuntime);

    fn key() -> SigningKey {
        SigningKey::from_seed(Algorithm::Ed25519, [7; 32])
    }

    fn log_id(term: u64, index: u64) -> LogId {
        LogId::new(
            LeaderId {
                term,
                node_id: NodeId::new(1),
            },
            index,
        )
    }

    #[test]
    fn an_entry_is_named_while_held_or_last_purged_and_a_log_forgotten_keeps_the_vote() {
        SimRuntime::with_seed(0).block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let mut store = LogStore::open(&dir.path().join("log"), key()).unwrap();
            let entries: Vec<Entry> = (0..5)
                .map(|index| Entry {
                    log_id: log_id(1, index),
                    payload: EntryPayload::Blank,
                })
                .collect();
            RaftLogStorage::<Test>::append(&mut store, entries, IOFlushed::noop())
                .await
                .unwrap();
            RaftLogStorage::<Test>::purge(&mut store, log_id(1, 2))
                .await
                .unwrap();
            assert_eq!(store.log_id(1), None, "purged before");
            assert_eq!(store.log_id(2), Some(log_id(1, 2)), "last purged");
            assert_eq!(store.log_id(3), Some(log_id(1, 3)), "held");
            assert_eq!(store.log_id(5), None, "not yet");

            let vote = Vote::new(3, NodeId::new(2));
            RaftLogStorage::<Test>::save_vote(&mut store, &vote)
                .await
                .unwrap();
            let period = std::time::Duration::from_millis(20);
            store.set_flush(Flush::Every(period)).unwrap();
            let fresh = dir.path().join("fresh");
            store.forgotten(&fresh, key()).unwrap();
            let forgotten = LogStore::open(&fresh, key()).unwrap();
            assert_eq!(forgotten.vote(), Some(vote), "the vote");
            assert_eq!(forgotten.flush(), Flush::Every(period), "the flush");
            assert_eq!(forgotten.recall(), Recall::Forgetful, "forgot");
            assert_eq!(forgotten.last(), None, "no entry");
        });
    }
}
