//! The way from the core to its journal: a thread of its own that syncs
//! whatever queued up meanwhile, or, for a replica that something else
//! paces, a queue its pace syncs.

use std::sync::mpsc::{self, Receiver, Sender, SyncSender};

use crate::core::{Hard, Write, WriteId};
use crate::journal::{Journal, JournalError, Record};
use crate::log::{Base, Entry};

use super::Stopped;

/// The way to the journal.
pub(super) enum Disk {
    /// To the disk's thread, until the replica closes it.
    Thread(Option<Sender<Job>>),
    /// To a journal that its pace syncs.
    Paced(Box<Paced>),
}

/// A journal with the writes queued since its last sync.
pub(super) struct Paced {
    /// `None` once closed.
    journal: Option<Journal>,
    queue: Vec<Job>,
    /// The last write synced that the core was not told of yet.
    synced: Option<WriteId>,
}

/// What a journal's restart record holds, and how long writing it waits.
pub(super) struct Restart {
    hard: Hard,
    base: Base,
    entries: Vec<Entry>,
    until: Until,
}

impl Restart {
    /// A restart record of `hard`, `base` and the `entries` after it,
    /// which a write waits for `until` it is queued or durable.
    pub(super) const fn new(hard: Hard, base: Base, entries: Vec<Entry>, until: Until) -> Self {
        Self {
            hard,
            base,
            entries,
            until,
        }
    }
}

/// How long a write waits for the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Until {
    /// Until it is queued. A snapshot of its own machine rests on the
    /// machine's image, which is durable: the journal may hold the entries
    /// a while longer. The disk's thread itself takes one, so it must not
    /// wait for itself.
    Queued,
    /// Until it is durable: a leader's snapshot, which the replica tells
    /// the leader it holds.
    Durable,
}

pub(super) struct Job {
    hard: Option<Hard>,
    restart: Option<Restart>,
    writes: Vec<Write>,
    /// Told once a new term or vote, or a restart, is durable.
    durable: Option<SyncSender<()>>,
}

/// What the disk's thread tells the replica.
pub(super) trait Told: Sync {
    /// The disk holds every write up to `id`.
    fn synced(&self, id: WriteId);
    /// The journal failed.
    fn stop(&self);
}

impl Disk {
    /// A disk that `pace` syncs, writing to `journal`.
    pub(super) fn paced(journal: Journal) -> Self {
        Self::Paced(Box::new(Paced {
            journal: Some(journal),
            queue: Vec::new(),
            synced: None,
        }))
    }

    /// Queues `writes`, and `hard` if it changed, after `restart` if a
    /// snapshot takes the place of the log's first entries. Waits only
    /// for `hard` and `restart`.
    pub(super) fn write(
        &mut self,
        hard: Option<Hard>,
        restart: Option<Restart>,
        writes: Vec<Write>,
    ) -> Result<(), Stopped> {
        if hard.is_none() && restart.is_none() && writes.is_empty() {
            return Ok(());
        }
        let waits = hard.is_some()
            || restart
                .as_ref()
                .is_some_and(|restart| restart.until == Until::Durable);
        match self {
            Self::Thread(jobs) => {
                let jobs = jobs.as_ref().ok_or(Stopped::DiskLost)?;
                let (durable, done) = if waits {
                    let (durable, done) = mpsc::sync_channel(1);
                    (Some(durable), Some(done))
                } else {
                    (None, None)
                };
                jobs.send(Job {
                    hard,
                    restart,
                    writes,
                    durable,
                })
                .map_err(|_| Stopped::DiskLost)?;
                if let Some(done) = done {
                    // The disk's thread drops the sender without telling
                    // only when the journal failed, which joining it
                    // reports.
                    done.recv().map_err(|_| Stopped::DiskLost)?;
                }
                Ok(())
            }
            Self::Paced(paced) => {
                paced.queue.push(Job {
                    hard,
                    restart,
                    writes,
                    durable: None,
                });
                if waits {
                    paced.sync()?;
                }
                Ok(())
            }
        }
    }

    /// Syncs what a paced disk queued. The disk's thread syncs by
    /// itself.
    pub(super) fn sync(&mut self) -> Result<(), Stopped> {
        match self {
            Self::Thread(_) => Ok(()),
            Self::Paced(paced) => paced.sync(),
        }
    }

    /// The last write a paced disk synced that the core was not told of
    /// yet.
    pub(super) fn take_synced(&mut self) -> Option<WriteId> {
        match self {
            Self::Thread(_) => None,
            Self::Paced(paced) => paced.synced.take(),
        }
    }

    /// Lets the disk's thread end once it synced what it has; syncs what
    /// a paced disk has, then lets its journal go.
    pub(super) fn close(&mut self) -> Result<(), Stopped> {
        match self {
            Self::Thread(jobs) => {
                drop(jobs.take());
                Ok(())
            }
            Self::Paced(paced) => {
                let synced = paced.sync();
                paced.journal = None;
                synced
            }
        }
    }

    /// Drops what a paced disk queued and lets its journal go, as a crash
    /// would.
    pub(super) fn lose(&mut self) {
        if let Self::Paced(paced) = self {
            paced.queue.clear();
            paced.journal = None;
        }
    }
}

impl Paced {
    fn sync(&mut self) -> Result<(), Stopped> {
        if self.queue.is_empty() {
            return Ok(());
        }
        let journal = self.journal.as_mut().ok_or(Stopped::DiskLost)?;
        let batch = std::mem::take(&mut self.queue);
        journal.write(batch.iter().flat_map(Job::records))?;
        journal.sync()?;
        if let Some(last) = batch.iter().flat_map(|job| &job.writes).next_back() {
            self.synced = Some(last.id());
        }
        Ok(())
    }
}

/// The disk's thread: stops the replica if the journal fails.
pub(super) fn sync(
    mut journal: Journal,
    queue: Receiver<Job>,
    told: &dyn Told,
) -> Result<(), JournalError> {
    let served = serve(&mut journal, &queue, told);
    // A core that waits for a new term or vote to be durable learns that
    // it never will once the queue and its jobs are gone.
    drop(queue);
    if served.is_err() {
        told.stop();
    }
    served
}

/// Syncs every write that queued up while it synced the last ones, at
/// once.
fn serve(
    journal: &mut Journal,
    queue: &Receiver<Job>,
    told: &dyn Told,
) -> Result<(), JournalError> {
    while let Ok(first) = queue.recv() {
        let batch: Vec<Job> = std::iter::once(first).chain(queue.try_iter()).collect();
        journal.write(batch.iter().flat_map(Job::records))?;
        journal.sync()?;
        for durable in batch.iter().filter_map(|job| job.durable.as_ref()) {
            let _told = durable.send(());
        }
        if let Some(last) = batch.iter().flat_map(|job| &job.writes).next_back() {
            told.synced(last.id());
        }
    }
    Ok(())
}

impl Job {
    /// Whether it writes a restart record.
    #[cfg(test)]
    pub(super) const fn restarts(&self) -> bool {
        self.restart.is_some()
    }

    /// Who waits for it to be durable.
    #[cfg(test)]
    pub(super) const fn durable(&self) -> Option<&SyncSender<()>> {
        self.durable.as_ref()
    }

    fn records(&self) -> impl Iterator<Item = Record<'_>> {
        let restart = self.restart.as_ref().map(|restart| Record::Restart {
            hard: restart.hard,
            base: &restart.base,
            entries: &restart.entries,
        });
        self.hard
            .map(Record::Hard)
            .into_iter()
            .chain(restart)
            .chain(self.writes.iter().map(Record::Write))
    }
}
