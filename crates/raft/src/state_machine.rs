//! The replicated state machine: one shard's state in memory, made
//! durable by the Raft log and by snapshots.

use std::io;
use std::sync::Arc;

use futures_util::{Stream, TryStreamExt as _};
use oleaph_shard::{Applied, NamespaceId, Shard, ShardId, ShardState, ShardStateOn, Split, Uncut};
use oleaph_storage::{AnyMedium, KvState, Outcome, Version};
use openraft::storage::{EntryResponder, RaftStateMachine};
use openraft::{EntryPayload, OptionalSend, RaftSnapshotBuilder};
use parking_lot::Mutex;

use crate::config::{Config, Entry};
use crate::error::{Error, Result, SnapshotDamage};
use crate::layout::Home;
use crate::proposal::Body;
use crate::snapshot::{Snapshot, SnapshotBytes, SnapshotDir};
use crate::types::{LeaderId, LogId, NodeId, SnapshotMeta, StoredMembership};

/// The state machine of one replica. Clones share the same state.
///
/// The state and its stored snapshot have a lock each. Taking a snapshot
/// holds the state's version and cuts it a chunk at a time, taking the
/// state's lock for each chunk alone, then writes and syncs the file under
/// the snapshot's lock, so entries go on applying meanwhile. Where both
/// are held, the snapshot's is taken first.
#[derive(Debug, Clone)]
pub struct StateMachine {
    machine: Arc<Mutex<Machine>>,
    stored: Arc<Mutex<Stored>>,
}

#[derive(Debug)]
struct Machine {
    state: ShardStateOn<AnyMedium>,
    applied: Option<LogId>,
    membership: StoredMembership,
    /// Where the replica lives, and where its splits sow.
    home: Home,
}

/// The replica's snapshot on disk.
#[derive(Debug)]
struct Stored {
    dir: SnapshotDir,
    /// The stored snapshot, if there is one.
    current: Option<(SnapshotMeta, SnapshotBytes)>,
}

impl Stored {
    /// Stores `bytes`, unless the stored snapshot is as new: a snapshot
    /// installed while this one was encoded is newer, and stays.
    fn keep(&mut self, meta: &SnapshotMeta, bytes: &SnapshotBytes) -> Result<()> {
        let newer = self
            .current
            .as_ref()
            .is_some_and(|(held, _)| held.last_log_id >= meta.last_log_id);
        if !newer {
            self.dir.store(bytes)?;
            self.current = Some((meta.clone(), bytes.clone()));
        }
        Ok(())
    }
}

impl StateMachine {
    /// Opens the state machine of the replica of `shard` at `home`,
    /// starting from its snapshot, or from the whole, empty shard when it
    /// has none. The entries after the snapshot come back from the Raft
    /// log.
    ///
    /// # Errors
    ///
    /// When the snapshot is damaged or cannot be read.
    pub(crate) fn open(home: Home, shard: ShardId) -> Result<Self> {
        let snapshots = SnapshotDir::open(&home.snapshot())?;
        let current = snapshots
            .load()?
            .map(|bytes| {
                bytes
                    .decode()
                    .map(|(meta, state)| (meta, state, bytes))
                    .map_err(|damage| snapshots.damaged(damage))
            })
            .transpose()?;
        let (machine, current) = match current {
            Some((meta, state, bytes)) => (
                Machine {
                    state: state.into_medium(),
                    applied: meta.last_log_id,
                    membership: meta.last_membership.clone(),
                    home,
                },
                Some((meta, bytes)),
            ),
            None => (
                Machine {
                    state: ShardState::new(
                        Shard::whole(NamespaceId::DEFAULT, shard),
                        KvState::default(),
                    )
                    .into_medium(),
                    applied: None,
                    membership: StoredMembership::default(),
                    home,
                },
                None,
            ),
        };
        Ok(Self {
            machine: Arc::new(Mutex::new(machine)),
            stored: Arc::new(Mutex::new(Stored {
                dir: snapshots,
                current,
            })),
        })
    }

    /// Runs `read` against the state as this replica has applied it.
    pub fn read<R>(&self, read: impl FnOnce(&ShardStateOn<AnyMedium>) -> R) -> R {
        read(&self.machine.lock().state)
    }

    /// The snapshot this replica holds, if it holds one.
    pub(crate) fn snapshot(&self) -> Option<SnapshotBytes> {
        let stored = self.stored.lock();
        stored.current.as_ref().map(|(_, bytes)| bytes.clone())
    }

    /// The last entry applied to the state.
    #[must_use]
    pub fn applied(&self) -> Option<LogId> {
        self.machine.lock().applied
    }

    /// Whether the replica holds a state at all: one it was seeded with, a
    /// snapshot it received, or entries it applied. A replica that a
    /// message created holds none until the leader sends it a snapshot.
    pub(crate) fn is_initialized(&self) -> bool {
        self.stored.lock().current.is_some() || self.machine.lock().applied.is_some()
    }

    /// The state as of the last applied entry, encoded. It is held and cut
    /// a chunk at a time, each under the state's lock alone, so entries
    /// apply between chunks; when the shard splits or a snapshot is
    /// installed meanwhile, it is held and cut again.
    fn cut(&self) -> io::Result<(SnapshotMeta, SnapshotBytes)> {
        'held: loop {
            let (meta, mut cursor) = {
                let mut machine = self.machine.lock();
                (machine.meta(), machine.state.hold()?)
            };
            let mut chunks = Vec::new();
            loop {
                let next = cursor.next_chunk(&mut self.machine.lock().state);
                match next {
                    Ok(Some(chunk)) => chunks.push(chunk),
                    Ok(None) => break,
                    Err(Uncut::Moved) => continue 'held,
                    Err(error) => return Err(error.into()),
                }
            }
            let bytes = SnapshotBytes::of_chunks(&meta, &chunks)?;
            return Ok((meta, bytes));
        }
    }
}

impl Machine {
    /// Applies `entry`. A command applies at the version of its index; an
    /// entry without one leaves the state as it is.
    ///
    /// A split writes the seed of its new shard before it returns, so the
    /// seed is on disk before this entry counts as applied.
    fn apply(&mut self, entry: Entry) -> Result<Applied> {
        let log_id = entry.log_id;
        let unchanged = Applied::Data(Outcome::Committed(self.state.kv().version()));
        let applied = match entry.payload {
            EntryPayload::Normal(proposal) => match proposal.into_body() {
                Body::Command(encoded) => self
                    .state
                    .apply(Version::new(log_id.index), encoded.into_command())
                    .map_err(Error::Medium)?,
                Body::Split(split, _) => self.split(log_id, &split)?,
            },
            EntryPayload::Blank => unchanged,
            EntryPayload::Membership(membership) => {
                self.membership = StoredMembership::new(Some(log_id), membership);
                unchanged
            }
        };
        self.applied = Some(log_id);
        Ok(applied)
    }

    /// Splits the shard at the entry `log_id` and sows the right half: a
    /// snapshot of it as of that entry, with this shard's membership. The
    /// new shard's log starts after the entry, so its versions go on from
    /// this shard's.
    fn split(&mut self, log_id: LogId, split: &Split) -> Result<Applied> {
        let (halves, right) = match self
            .state
            .split(split, AnyMedium::default())
            .map_err(Error::Medium)?
        {
            Ok(split) => split,
            Err(unsplit) => return Ok(unsplit.into()),
        };
        let seeded = LogId::new(SEED_LEADER, log_id.index);
        let meta = SnapshotMeta {
            last_log_id: Some(seeded),
            last_membership: StoredMembership::new(
                Some(seeded),
                self.membership.membership().clone(),
            ),
        };
        let seed = SnapshotBytes::encode(&meta, &right)?;
        self.home.sow(halves.right().id(), &seed)?;
        Ok(Applied::Split(halves))
    }

    /// What a snapshot of the state as of the last applied entry says of
    /// it.
    fn meta(&self) -> SnapshotMeta {
        SnapshotMeta {
            last_log_id: self.applied,
            last_membership: self.membership.clone(),
        }
    }

    /// Takes `state` as of `meta` in place of the applied one.
    fn install(&mut self, meta: &SnapshotMeta, state: ShardState) {
        self.state = state.into_medium();
        self.applied = meta.last_log_id;
        self.membership = meta.last_membership.clone();
    }
}

/// The leader a seed's entry is written by: nobody, before the first term.
/// Any leader of the new shard is in a later term, so its entries come
/// after the seed's.
pub(crate) const SEED_LEADER: LeaderId = LeaderId {
    term: 0,
    node_id: NodeId::new(0),
};

impl<C: Config> RaftSnapshotBuilder<C> for StateMachine {
    type SnapshotData = SnapshotBytes;

    async fn build_snapshot(&mut self) -> io::Result<Snapshot> {
        let (meta, snapshot) = self.cut()?;
        self.stored
            .lock()
            .keep(&meta, &snapshot)
            .map_err(Error::into_io)?;
        Ok(Snapshot { meta, snapshot })
    }
}

impl<C: Config> RaftStateMachine<C> for StateMachine {
    type SnapshotData = SnapshotBytes;
    type SnapshotBuilder = Self;

    async fn applied_state(&mut self) -> io::Result<(Option<LogId>, StoredMembership)> {
        let machine = self.machine.lock();
        Ok((machine.applied, machine.membership.clone()))
    }

    async fn apply<Strm>(&mut self, mut entries: Strm) -> io::Result<()>
    where
        Strm: Stream<Item = io::Result<EntryResponder<C>>> + Unpin + OptionalSend,
    {
        while let Some((entry, responder)) = entries.try_next().await? {
            let applied = self.machine.lock().apply(entry).map_err(Error::into_io)?;
            if let Some(responder) = responder {
                responder.send(applied);
            }
        }
        Ok(())
    }

    async fn get_snapshot_builder(&mut self) -> Self {
        self.clone()
    }

    async fn install_snapshot(
        &mut self,
        meta: &SnapshotMeta,
        snapshot: SnapshotBytes,
    ) -> io::Result<()> {
        let mut stored = self.stored.lock();
        let (held, state) = snapshot
            .decode()
            .map_err(|damage| stored.dir.damaged(damage).into_io())?;
        if &held != meta {
            return Err(stored.dir.damaged(SnapshotDamage::MetaMismatch).into_io());
        }
        stored.dir.store(&snapshot).map_err(Error::into_io)?;
        self.machine.lock().install(&held, state);
        stored.current = Some((held, snapshot));
        drop(stored);
        Ok(())
    }

    async fn get_current_snapshot(&mut self) -> io::Result<Option<Snapshot>> {
        Ok(self
            .stored
            .lock()
            .current
            .clone()
            .map(|(meta, snapshot)| Snapshot { meta, snapshot }))
    }
}

#[cfg(test)]
mod tests {
    use oleaph_shard::ShardState;

    use super::Stored;
    use crate::snapshot::{SnapshotBytes, SnapshotDir};
    use crate::types::{LeaderId, LogId, NodeId, SnapshotMeta};

    fn meta(index: u64) -> SnapshotMeta {
        let leader = LeaderId {
            term: 1,
            node_id: NodeId::new(1),
        };
        SnapshotMeta {
            last_log_id: Some(LogId::new(leader, index)),
            ..SnapshotMeta::default()
        }
    }

    fn bytes(meta: &SnapshotMeta) -> SnapshotBytes {
        SnapshotBytes::encode(meta, &ShardState::default()).unwrap()
    }

    #[test]
    fn an_older_snapshot_never_replaces_a_newer_one() {
        let home = tempfile::tempdir().unwrap();
        let mut stored = Stored {
            dir: SnapshotDir::open(home.path()).unwrap(),
            current: None,
        };
        let (old, new) = (meta(3), meta(7));
        stored.keep(&new, &bytes(&new)).unwrap();
        stored.keep(&old, &bytes(&old)).unwrap();
        assert_eq!(stored.dir.load().unwrap(), Some(bytes(&new)), "on disk");
        assert_eq!(
            stored.current.as_ref().map(|(held, _)| held),
            Some(&new),
            "held"
        );
        let newer = meta(9);
        stored.keep(&newer, &bytes(&newer)).unwrap();
        assert_eq!(stored.dir.load().unwrap(), Some(bytes(&newer)), "newer");
        stored.keep(&newer, &bytes(&meta(9))).unwrap();
        assert_eq!(
            stored.current.as_ref().map(|(held, _)| held),
            Some(&newer),
            "as new"
        );
    }
}
