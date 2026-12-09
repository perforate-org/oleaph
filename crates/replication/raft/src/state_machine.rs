//! The replicated state machine: one shard's state, made durable by the
//! Raft log and by snapshots.
//!
//! Its keys are kept in memory, or in pages on disk. A replica in pages
//! checkpoints them with each snapshot it takes, as of the snapshot's
//! entry, with the snapshot's meta, as [`ShardStateOn::cut`] does: the
//! checkpoint is the snapshot, sent from its pages, and no snapshot file
//! is kept. It opens at its newest checkpoint, or at its stored snapshot
//! when that is newer, a seed it was sown, and applies the log after it.

use std::io;
use std::mem;
use std::path::Path;
use std::sync::Arc;

use futures_util::{Stream, TryStreamExt as _};
use oleaph_shard::{
    Applied, NamespaceId, Opened, Shard, ShardId, ShardState, ShardStateOn, Split, Taken,
};
use oleaph_storage::{
    AnyMedium, Budget, KvState, Layering, Outcome, Paged, Pages, Restrata, Spans, Tree, Version,
};
use openraft::storage::{EntryResponder, RaftStateMachine};
use openraft::{EntryPayload, OptionalSend, RaftSnapshotBuilder};
use parking_lot::Mutex;

use crate::codec::Meta;
use crate::config::{Config, Entry};
use crate::error::{Error, Result, SnapshotDamage};
use crate::layout::Home;
use crate::network::chunk::Sink;
use crate::network::chunk::staging::Staging;
use crate::proposal::Body;
use crate::snapshot::{Snapshot, SnapshotBytes, SnapshotData, SnapshotDir, Staged, unsent};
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

impl AsMut<ShardStateOn<AnyMedium>> for Machine {
    fn as_mut(&mut self) -> &mut ShardStateOn<AnyMedium> {
        &mut self.state
    }
}

/// The replica's snapshot on disk.
#[derive(Debug)]
struct Stored {
    dir: SnapshotDir,
    /// The snapshot held, if there is one: the stored one, or the newest
    /// checkpoint of the replica's pages.
    current: Option<(SnapshotMeta, SnapshotData)>,
}

impl Stored {
    /// Keeps `data`, unless the snapshot held is as new: a snapshot
    /// installed while this one was taken is newer, and stays. Encoded,
    /// it is stored; a checkpoint is already, and the stored snapshot,
    /// older, goes.
    fn keep(&mut self, meta: &SnapshotMeta, data: SnapshotData) -> Result<()> {
        let newer = self
            .current
            .as_ref()
            .is_some_and(|(held, _)| held.last_log_id >= meta.last_log_id);
        if newer {
            return Ok(());
        }
        match &data {
            SnapshotData::Encoded(bytes) => self.dir.store(bytes)?,
            SnapshotData::Checkpoint(_) => self.dir.remove()?,
            SnapshotData::Staged(_) => return Err(Error::from(unsent())),
        }
        self.current = Some((meta.clone(), data));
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
        home.settle_pages()?;
        let snapshots = SnapshotDir::open(&home.snapshot())?;
        let current = snapshots
            .load()?
            .map(|bytes| {
                bytes
                    .decode::<SnapshotMeta>()
                    .map(|(meta, state)| (meta, state, bytes))
                    .map_err(|damage| snapshots.damaged(damage))
            })
            .transpose()?;
        let start = match &current {
            Some((meta, state, _)) => (meta.clone(), state.clone()),
            None => (SnapshotMeta::default(), empty(shard)),
        };
        let (opened, state, checkpoint) = open_pages(&home, start)?;
        let machine = Machine {
            state,
            applied: opened.last_log_id,
            membership: opened.last_membership.clone(),
            home,
        };
        // Opened at the pages' checkpoint, that is the snapshot; else the
        // stored one, newer, was put in them.
        let current = checkpoint.map_or_else(
            || current.map(|(meta, _, bytes)| (meta, bytes.into())),
            |checkpoint| Some((opened, SnapshotData::Checkpoint(checkpoint))),
        );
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
    pub(crate) fn snapshot(&self) -> Option<Snapshot> {
        let stored = self.stored.lock();
        stored.current.as_ref().map(|(meta, snapshot)| Snapshot {
            meta: meta.clone(),
            snapshot: snapshot.clone(),
        })
    }

    /// Drops new pages a snapshot was put in that were not installed.
    ///
    /// # Errors
    ///
    /// When they cannot be removed.
    pub(crate) fn drop_incoming(&self) -> Result<()> {
        self.machine.lock().home.drop_incoming()
    }

    /// Where the snapshot `meta` names goes as it comes in: into new
    /// pages beside the replica's own when it keeps its keys in pages,
    /// else into memory.
    ///
    /// # Errors
    ///
    /// When the new pages' place cannot be cleared.
    pub(crate) fn sink(&self, meta: &SnapshotMeta) -> Result<Sink> {
        let machine = self.machine.lock();
        if !machine.home.pages().is_dir() {
            return Ok(Sink::Memory);
        }
        Ok(Sink::Pages(Box::new(Staging::open(
            machine.home.incoming(),
            meta.clone(),
        )?)))
    }

    /// Moves the replica's keys a step towards keeping the keys of the
    /// spans `paged` in pages and the rest in memory: see
    /// [`ShardStateOn::restrata`]; only the spans' keys in the shard's
    /// span count. A replica that keeps its keys in memory
    /// alone is given pages to put them in, the first time some go into
    /// pages, and keeps them there from then on: what it opens from.
    ///
    /// # Errors
    ///
    /// When the pages cannot be made, or the keys cannot be read or kept.
    pub(crate) fn restrata(&self, paged: &Spans) -> Result<Restrata> {
        let mut machine = self.machine.lock();
        let Machine { state, home, .. } = &mut *machine;
        let restrata = restrata(state, home, paged);
        drop(machine);
        restrata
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

    /// The state as of the last applied entry: in pages, their checkpoint
    /// as of it; in memory, encoded. That is held and cut a chunk at a
    /// time, each under the state's lock alone, so entries apply between
    /// chunks; when the shard splits or a snapshot is installed
    /// meanwhile, it is held and cut again.
    fn cut(&self) -> Result<(SnapshotMeta, SnapshotData)> {
        let (meta, taken) = ShardStateOn::cut(
            || self.machine.lock(),
            |machine: &Machine| {
                let meta = machine.meta();
                let mut checkpoint = Vec::new();
                meta.put(&mut checkpoint);
                (meta, checkpoint)
            },
        )
        .map_err(Error::from)?;
        let data = match taken {
            Taken::Chunks(chunks) => SnapshotBytes::of_chunks(&meta, &chunks)?.into(),
            Taken::Checkpoint(checkpoint) => SnapshotData::Checkpoint(checkpoint),
            other => return Err(Error::from(io::Error::other(format!("{other:?}")))),
        };
        Ok((meta, data))
    }

    /// Takes again the checkpoint the replica holds as its snapshot,
    /// which `meta` names: the state is as of it already.
    ///
    /// # Errors
    ///
    /// When the state is not as of the snapshot held, or that is not the
    /// one `meta` names.
    fn retake(&self, meta: &SnapshotMeta) -> Result<()> {
        let as_of = self.machine.lock().applied == meta.last_log_id;
        let stored = self.stored.lock();
        if as_of
            && stored
                .current
                .as_ref()
                .is_some_and(|(held, _)| held == meta)
        {
            return Ok(());
        }
        Err(stored.dir.damaged(SnapshotDamage::MetaMismatch))
    }

    /// Takes the pages `staged` put the snapshot `meta` names in, in place
    /// of the replica's own: its state and the snapshot it holds, both in
    /// its pages, are let go first, then the pages swapped and opened at
    /// their checkpoint, which is the snapshot.
    ///
    /// # Errors
    ///
    /// When the pages are not the replica's incoming ones, or cannot be
    /// swapped or opened, or their checkpoint is not `meta`'s.
    fn take_staged(&self, meta: &SnapshotMeta, staged: &Staged) -> Result<()> {
        let mut stored = self.stored.lock();
        let mut machine = self.machine.lock();
        let home = machine.home.clone();
        if staged.dir() != home.incoming() {
            return Err(Error::from(unsent()));
        }
        let shard = machine.state.shard().id();
        stored.current = None;
        drop(mem::take(&mut machine.state));
        home.take_incoming()?;
        let (opened, state, checkpoint) =
            open_pages(&home, (SnapshotMeta::default(), empty(shard)))?;
        let Some(checkpoint) = checkpoint.filter(|_| &opened == meta) else {
            return Err(stored.dir.damaged(SnapshotDamage::MetaMismatch));
        };
        machine.state = state;
        machine.applied = opened.last_log_id;
        machine.membership = opened.last_membership.clone();
        drop(machine);
        stored.keep(&opened, SnapshotData::Checkpoint(checkpoint))
    }
}

/// Moves `state`'s keys, kept at `home`, a step towards keeping the keys
/// of the spans `paged` in pages and the rest in memory: see
/// [`ShardStateOn::restrata`]; only the spans' keys in the shard's span
/// count. A state in memory alone is given pages to put them in, the
/// first time some go into pages.
pub(crate) fn restrata(
    state: &mut ShardStateOn<AnyMedium>,
    home: &Home,
    paged: &Spans,
) -> Result<Restrata> {
    // Only the spans' keys in the shard count: a replica given none stays
    // as it is.
    let clipped = paged.within(state.shard().span());
    let step = state
        .restrata(Layering::new(&clipped, Budget::STEP))
        .map_err(Error::Medium)?;
    if step != Restrata::Unpaged {
        return Ok(step);
    }
    let dir = home.fresh_pages()?;
    let tree = Tree::open(Pages::open(&dir).map_err(Error::from)?).map_err(Error::from)?;
    let layering = Layering::new(&clipped, Budget::STEP).with_pages(Paged::new(tree));
    state.restrata(layering).map_err(Error::Medium)
}

/// The whole of `shard`, empty: the state a replica starts from when it
/// holds none, before any entry.
pub(crate) fn empty(shard: ShardId) -> ShardState {
    ShardState::new(
        Shard::whole(NamespaceId::DEFAULT, shard),
        KvState::default(),
    )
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
                Body::Command(moment, encoded) => self
                    .state
                    .apply_at(Version::new(log_id.index), moment, encoded.into_command())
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
        let seeded = LogId::new(SEED_LEADER, log_id.index);
        let meta = SnapshotMeta {
            last_log_id: Some(seeded),
            last_membership: StoredMembership::new(
                Some(seeded),
                self.membership.membership().clone(),
            ),
        };
        let layout = self.home.layout().clone();
        // A replica in pages forks them for the right half, copying no key.
        let scratch = self
            .home
            .pages()
            .is_dir()
            .then(|| layout.seed_scratch(split.right()))
            .transpose()?;
        let into = match &scratch {
            Some(dir) => paged_at(dir)?,
            None => AnyMedium::default(),
        };
        let (halves, right) = match self.state.split(split, into).map_err(Error::Medium)? {
            Ok(split) => split,
            Err(unsplit) => return Ok(unsplit.into()),
        };
        if scratch.is_some() {
            sow_pages(right, &meta)?;
            layout.sow_pages(halves.right().id())?;
        } else {
            let seed = SnapshotBytes::encode(&meta, &right)?;
            self.home.sow(halves.right().id(), &seed)?;
        }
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

    /// Takes `state` as of `meta` in place of the applied one, on the
    /// medium the applied one is kept on: the applied one is let go, and
    /// its pages opened again to take `state`.
    fn install(&mut self, meta: &SnapshotMeta, state: ShardState) -> Result<()> {
        drop(mem::take(&mut self.state));
        let keys = keys_at(&self.home)?;
        let (_, installed, _) =
            ShardStateOn::open(keys, (meta.clone(), state), SnapshotMeta::read, |_, _| {
                false
            })
            .map_err(Error::from)?;
        self.state = installed;
        self.applied = meta.last_log_id;
        self.membership = meta.last_membership.clone();
        Ok(())
    }
}

/// The state of the replica at `home` and the entry it is as of: `start`,
/// the state of its stored snapshot or else its first, in memory; or, when
/// it keeps its keys in pages, their newest checkpoint, or `start` put in
/// them when it is newer.
///
/// # Errors
///
/// When the pages cannot be read, or their checkpoint does not decode.
fn open_pages(
    home: &Home,
    start: (SnapshotMeta, ShardState),
) -> Result<Opened<SnapshotMeta, AnyMedium>> {
    ShardStateOn::open(
        keys_at(home)?,
        start,
        SnapshotMeta::read,
        |checkpoint, start| checkpoint.last_log_id >= start.last_log_id,
    )
    .map_err(Error::from)
}

/// Where the replica at `home` keeps its keys: in its pages when it keeps
/// them in pages, else in memory.
///
/// # Errors
///
/// When the pages cannot be read.
pub(crate) fn keys_at(home: &Home) -> Result<AnyMedium> {
    let dir = home.pages();
    if !dir.is_dir() {
        return Ok(AnyMedium::default());
    }
    paged_at(&dir)
}

/// Keys kept in the pages in `dir`.
///
/// # Errors
///
/// When the pages cannot be read.
pub(crate) fn paged_at(dir: &Path) -> Result<AnyMedium> {
    let tree = Tree::open(Pages::open(dir).map_err(Error::from)?).map_err(Error::from)?;
    Ok(AnyMedium::from(Paged::new(tree)))
}

/// Checkpoints `right`, the right half of a split in pages, as of
/// `meta`, the seed's: its pages then open as the new shard's.
///
/// # Errors
///
/// When the pages cannot be written.
pub(crate) fn sow_pages<T: Meta>(right: ShardStateOn<AnyMedium>, meta: &T) -> Result<()> {
    let right = Mutex::new(Sowing(right));
    let ((), taken) = ShardStateOn::cut(
        || right.lock(),
        |_| {
            let mut checkpoint = Vec::new();
            meta.put(&mut checkpoint);
            ((), checkpoint)
        },
    )
    .map_err(Error::from)?;
    let Taken::Checkpoint(_) = taken else {
        return Err(Error::from(io::Error::other(
            "a seed in pages was not cut as a checkpoint",
        )));
    };
    Ok(())
}

/// The right half of a split in pages, being sown.
struct Sowing(ShardStateOn<AnyMedium>);

impl AsMut<ShardStateOn<AnyMedium>> for Sowing {
    fn as_mut(&mut self) -> &mut ShardStateOn<AnyMedium> {
        &mut self.0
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
    type SnapshotData = SnapshotData;

    async fn build_snapshot(&mut self) -> io::Result<Snapshot> {
        // One at a time, and not while one is installed: a replica in
        // pages checkpoints them as of each.
        let mut stored = self.stored.lock();
        let (meta, snapshot) = self.cut().map_err(Error::into_io)?;
        stored
            .keep(&meta, snapshot.clone())
            .map_err(Error::into_io)?;
        drop(stored);
        Ok(Snapshot { meta, snapshot })
    }
}

impl<C: Config> RaftStateMachine<C> for StateMachine {
    type SnapshotData = SnapshotData;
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
        snapshot: SnapshotData,
    ) -> io::Result<()> {
        let snapshot = match snapshot {
            SnapshotData::Encoded(snapshot) => snapshot,
            SnapshotData::Staged(staged) => {
                return self.take_staged(meta, &staged).map_err(Error::into_io);
            }
            SnapshotData::Checkpoint(_) => {
                return self.retake(meta).map_err(Error::into_io);
            }
        };
        let mut stored = self.stored.lock();
        let (held, state) = snapshot
            .decode()
            .map_err(|damage| stored.dir.damaged(damage).into_io())?;
        if &held != meta {
            return Err(stored.dir.damaged(SnapshotDamage::MetaMismatch).into_io());
        }
        stored.dir.store(&snapshot).map_err(Error::into_io)?;
        let mut machine = self.machine.lock();
        machine.install(&held, state).map_err(Error::into_io)?;
        let in_pages = machine.home.pages().is_dir();
        drop(machine);
        if in_pages {
            // The pages take it as a checkpoint, which then is the
            // snapshot, and the file goes.
            let (taken, checkpoint) = self.cut().map_err(Error::into_io)?;
            stored.keep(&taken, checkpoint).map_err(Error::into_io)?;
        } else {
            stored.current = Some((held, snapshot.into()));
        }
        drop(stored);
        Ok(())
    }

    async fn get_current_snapshot(&mut self) -> io::Result<Option<Snapshot>> {
        Ok(self.snapshot())
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;
    use oleaph_shard::{ShardId, ShardState, Split};
    use oleaph_storage::{Command, End, Memory, Restrata, Span, Spans, Version, WriteBatch};
    use openraft::RaftSnapshotBuilder;
    use openraft::storage::RaftStateMachine;

    use super::{SEED_LEADER, StateMachine, Stored};
    use crate::layout::{Layout, Seed};
    use crate::snapshot::{SnapshotBytes, SnapshotData, SnapshotDir};
    use crate::types::testing::membership;
    use crate::types::{LeaderId, LogId, NodeId, SnapshotMeta, StoredMembership};

    crate::declare_config!(Test, openraft_rt_sim::SimRuntime);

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
        stored.keep(&new, bytes(&new).into()).unwrap();
        stored.keep(&old, bytes(&old).into()).unwrap();
        assert_eq!(stored.dir.load().unwrap(), Some(bytes(&new)), "on disk");
        assert_eq!(
            stored.current.as_ref().map(|(held, _)| held),
            Some(&new),
            "held"
        );
        let newer = meta(9);
        stored.keep(&newer, bytes(&newer).into()).unwrap();
        assert_eq!(stored.dir.load().unwrap(), Some(bytes(&newer)), "newer");
        stored.keep(&newer, bytes(&meta(9)).into()).unwrap();
        assert_eq!(
            stored.current.as_ref().map(|(held, _)| held),
            Some(&newer),
            "as new"
        );
    }

    /// A replica in pages takes a snapshot it is sent into its pages, and
    /// opens at it again: newer than its pages' checkpoint, which is as of
    /// the snapshot it took before, it is put in them.
    #[test]
    fn a_replica_in_pages_installs_a_snapshot_into_them() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout::open(root.path()).unwrap();
        let shard = ShardId::new(3);
        layout.keep_in_pages(shard).unwrap();
        let mut machine = StateMachine::open(layout.home(shard), shard).unwrap();
        let _taken = RaftSnapshotBuilder::<Test>::build_snapshot(&mut machine)
            .now_or_never()
            .unwrap()
            .unwrap();
        assert!(
            machine.read(|state| state.kv().checkpointed().is_some()),
            "checkpointed before"
        );
        let mut sent = ShardState::default();
        let write = (0_u8..50).fold(WriteBatch::new(), |batch, key| batch.put([key], [key]));
        let _put = sent.apply(Version::new(4), Command::Kv(write)).unwrap();
        let snapshot = meta(7);
        RaftStateMachine::<Test>::install_snapshot(
            &mut machine,
            &snapshot,
            SnapshotBytes::encode(&snapshot, &sent).unwrap().into(),
        )
        .now_or_never()
        .unwrap()
        .unwrap();
        let held = |opened: &StateMachine| {
            opened.read(|state| {
                ShardState::new(state.shard().clone(), state.kv().to_memory().unwrap())
            })
        };
        assert_eq!(held(&machine), sent, "installed");
        let checkpointed = |opened: &mut StateMachine| {
            let current = RaftStateMachine::<Test>::get_current_snapshot(opened)
                .now_or_never()
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(current.meta, snapshot, "the snapshot's meta");
            let SnapshotData::Checkpoint(checkpoint) = &current.snapshot else {
                panic!("the snapshot is the checkpoint");
            };
            let chunks = current.snapshot.chunks().unwrap();
            assert_eq!(
                chunks.first().map(AsRef::as_ref),
                Some(checkpoint.head().unwrap().as_slice())
            );
            let parts = chunks.iter().map(AsRef::as_ref);
            assert_eq!(ShardState::assemble(parts).unwrap(), sent, "it holds");
            let stored = SnapshotDir::open(&layout.home(shard).snapshot()).unwrap();
            assert_eq!(stored.load().unwrap(), None, "no snapshot file");
        };
        checkpointed(&mut machine);
        drop(machine);
        let mut again = StateMachine::open(layout.home(shard), shard).unwrap();
        assert_eq!(again.applied(), snapshot.last_log_id, "as of the snapshot");
        assert_eq!(held(&again), sent, "opened again");
        checkpointed(&mut again);

        // The checkpoint held, given again, is taken as it is; one that
        // names another snapshot is not.
        let current = RaftStateMachine::<Test>::get_current_snapshot(&mut again)
            .now_or_never()
            .unwrap()
            .unwrap()
            .unwrap();
        let mut retake = |named: &SnapshotMeta| {
            RaftStateMachine::<Test>::install_snapshot(&mut again, named, current.snapshot.clone())
                .now_or_never()
                .unwrap()
        };
        assert!(retake(&snapshot).is_ok(), "the one held");
        let relabelled = SnapshotMeta {
            last_membership: StoredMembership::new(snapshot.last_log_id, membership(&[1, 2], &[])),
            ..snapshot.clone()
        };
        assert!(retake(&relabelled).is_err(), "another at the same entry");
        assert!(retake(&meta(8)).is_err(), "a later one");
    }

    /// A replica that keeps its keys in memory alone is given pages the
    /// first time a span goes into pages, a step at a time; its snapshots
    /// are their checkpoints from then on, and it opens from them, every
    /// key in pages, until it is told again.
    #[test]
    fn a_replica_in_memory_moves_a_span_into_pages() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout::open(root.path()).unwrap();
        let shard = ShardId::new(4);
        std::fs::create_dir_all(layout.home(shard).log()).unwrap();
        let mut machine = StateMachine::open(layout.home(shard), shard).unwrap();
        let mut sent = ShardState::default();
        let write = (0_u8..50).fold(WriteBatch::new(), |batch, key| batch.put([key], [key]));
        let _put = sent.apply(Version::new(4), Command::Kv(write)).unwrap();
        let snapshot = meta(7);
        RaftStateMachine::<Test>::install_snapshot(
            &mut machine,
            &snapshot,
            SnapshotBytes::encode(&snapshot, &sent).unwrap().into(),
        )
        .now_or_never()
        .unwrap()
        .unwrap();
        let held = |opened: &StateMachine| {
            opened.read(|state| {
                ShardState::new(state.shard().clone(), state.kv().to_memory().unwrap())
            })
        };
        let dir = layout.home(shard).pages();
        assert_eq!(
            machine.restrata(&Spans::default()).unwrap(),
            Restrata::Settled,
            "nothing to page"
        );
        assert!(!dir.is_dir(), "no pages yet");

        let paged = Spans::of(&Span::new([10], End::Before(vec![20])).unwrap());
        let steps = (0..100)
            .take_while(|_| machine.restrata(&paged).unwrap() == Restrata::Going)
            .count();
        assert!(steps > 0, "it moved");
        assert!(dir.is_dir(), "given pages");
        assert_eq!(held(&machine), sent, "it reads as it did");
        let taken = RaftSnapshotBuilder::<Test>::build_snapshot(&mut machine)
            .now_or_never()
            .unwrap()
            .unwrap();
        assert!(
            matches!(taken.snapshot, SnapshotData::Checkpoint(_)),
            "its snapshot is its pages' checkpoint"
        );
        drop(machine);
        let again = StateMachine::open(layout.home(shard), shard).unwrap();
        assert_eq!(held(&again), sent, "opened from its pages");
        assert_eq!(again.applied(), snapshot.last_log_id, "as of the snapshot");
    }

    /// A replica in pages splits by forking them: the right half is sown
    /// as pages checkpointed as of the split, with no snapshot written,
    /// and the new shard opens from them once they are planted.
    #[test]
    fn a_replica_in_pages_sows_the_right_half_as_pages() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout::open(root.path()).unwrap();
        let shard = ShardId::new(3);
        layout.keep_in_pages(shard).unwrap();
        let mut machine = StateMachine::open(layout.home(shard), shard).unwrap();
        let mut sent = ShardState::default();
        let write = (0_u8..50).fold(WriteBatch::new(), |batch, key| batch.put([key], [key]));
        let _put = sent.apply(Version::new(4), Command::Kv(write)).unwrap();
        let snapshot = meta(7);
        RaftStateMachine::<Test>::install_snapshot(
            &mut machine,
            &snapshot,
            SnapshotBytes::encode(&snapshot, &sent).unwrap().into(),
        )
        .now_or_never()
        .unwrap()
        .unwrap();

        let right = ShardId::new(9);
        let epoch = machine.read(|state| state.shard().epoch());
        let at = meta(8).last_log_id.unwrap();
        let split = Split::new([25_u8], right, epoch);
        let _applied = machine.machine.lock().split(at, &split).unwrap();
        let seeds = layout.seeds().unwrap();
        assert_eq!(seeds, [(right, Seed::Paged)], "sown as pages");
        assert!(
            !root.path().join("seeds/9/snapshot").exists(),
            "no snapshot written"
        );
        layout.plant_pages(right).unwrap();
        layout.discard(right).unwrap();

        let held = |opened: &StateMachine| {
            opened.read(|state| {
                ShardState::new(state.shard().clone(), state.kv().to_memory().unwrap())
            })
        };
        let mut left = sent.clone();
        let (_, from) = left.split(&split, Memory::default()).unwrap().unwrap();
        assert_eq!(held(&machine), left, "the left half stays");
        let planted = StateMachine::open(layout.home(right), right).unwrap();
        assert_eq!(
            planted.applied(),
            Some(LogId::new(SEED_LEADER, at.index)),
            "as of the split"
        );
        assert_eq!(held(&planted), from, "the right half");
    }
}
