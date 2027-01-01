//! Where a node keeps its shards, and the seeds of the shards its splits
//! make.
//!
//! ```text
//! <root>/shards/<id>/log/        a replica's Raft log
//! <root>/shards/<id>/snapshot/   its latest snapshot, in memory
//! <root>/shards/<id>/pages/      its keys, when it keeps them in pages,
//!                                whose newest checkpoint is its snapshot
//! <root>/shards/<id>/changes/    what each version changed, while its space
//!                                has that kept
//! <root>/shards/<id>/pages.new/  a snapshot it is sent, put in pages
//! <root>/shards/<id>/pages.old/  the pages that one took the place of
//! <root>/shards/<id>/sown/       while its log does not name yet the seed it
//!                                was planted with
//! <root>/shards/<id>/damaged/    a state that did not read, or that was not
//!                                the others', until the replica holds all
//!                                that its shard does again
//! <root>/shards/<id>/astray/     while its state is not the others', until that
//!                                is set aside
//! <root>/ran/<id>/               once its replica ran on a state of its own
//! <root>/seeds/<id>/snapshot     the first snapshot of a shard a split made,
//!                                until the store plants it
//! <root>/seeds/<id>/pages/       or, when the shard split kept its keys in
//!                                pages, the new shard's pages, whose
//!                                newest checkpoint is its first snapshot
//! <root>/seeds/<id>/pages.new/   those pages, until they are checkpointed
//! ```
//!
//! A replica that the members left out keeps its log's directory: its term,
//! its vote and where its log ended, which it must not forget. An empty
//! `<root>/shards/<id>/left/` beside it says that its state is gone.
//!
//! A crash either replays a split or finds its seed: the log of the shard
//! that split keeps the split until the seed is there, durably. The store
//! plants each seed as the new shard's snapshot, unless the shard already
//! holds one, and only then removes it. A new shard whose first state is in
//! memory need not wait for its seed: once this node's log holds the split,
//! durably, it opens on that, and `<root>/shards/<id>/unseeded/<by>-<index>/`
//! names the split until a state of its own is there. After a crash before
//! that, it has a log and no state: it stays closed until the split applies
//! again, which it does as the replica of the shard that split starts.
//!
//! Seeded pages are not copied: they are forked from the splitting shard's,
//! and planted by moving them into the new shard's home. They are
//! checkpointed beside the seed and only then moved in its place, so a seed
//! in pages is always whole.
//!
//! A home that a replica never ran in says that it is just sown until the
//! replica's log names its first state: one without a log and without that
//! word lost its log. `<root>/ran/<id>/` tells the same of a home that is
//! gone as a whole.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_cft::Index;
use oleaph_levels::Release;
use oleaph_shard::{ShardId, ShardStateOn};
use oleaph_storage::Medium;
use oleaph_wal::sync_dir;
use oleaph_wal::{disk, loss};
use parking_lot::Mutex;

use crate::error::Result;
#[cfg(test)]
use crate::snapshot::SnapshotBytes;
use crate::snapshot::codec::Meta;
use crate::snapshot::{FILE, SnapshotDir};

const SHARDS: &str = "shards";
const SEEDS: &str = "seeds";
const RAN: &str = "ran";
const LOG: &str = "log";
const SNAPSHOT: &str = "snapshot";
const LEFT: &str = "left";
const SOWN: &str = "sown";
const DAMAGED: &str = "damaged";
const FORFEIT: &str = "forfeit";
const ASTRAY: &str = "astray";
const UNSEEDED: &str = "unseeded";
const CHANGES: &str = "changes";
const PAGES: &str = "pages";
/// Pages a snapshot is received into, until they take the place of
/// [`PAGES`].
const INCOMING: &str = "pages.new";
/// The pages incoming ones took the place of, until they are removed.
const OUTGOING: &str = "pages.old";
/// Pages a split puts in a seed, until they are checkpointed.
const SCRATCH: &str = "pages.new";

/// A node's directory, and the seeds written since the store last looked.
/// Clones share the same seeds.
#[derive(Debug, Clone)]
pub(crate) struct Layout {
    root: PathBuf,
    /// Which release goes on from what it holds.
    release: Release,
    sown: Arc<Mutex<BTreeSet<ShardId>>>,
}

/// The split that makes a shard: the shard that split, and where the log of
/// that holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Origin {
    by: ShardId,
    index: Index,
}

impl Origin {
    /// The split of `by` at `index` of its log.
    pub(crate) const fn new(by: ShardId, index: Index) -> Self {
        Self { by, index }
    }

    /// Whether it is a split of `by` at `index` of its log or before.
    pub(crate) fn is_within(self, by: ShardId, index: Index) -> bool {
        self.by == by && self.index <= index
    }

    /// The name of the entry of [`UNSEEDED`] that notes it.
    fn name(self) -> String {
        format!("{}-{}", self.by.get(), self.index.get())
    }

    fn named(name: &str) -> Option<Self> {
        let (by, index) = name.split_once('-')?;
        Some(Self::new(
            ShardId::new(by.parse().ok()?),
            Index::new(index.parse().ok()?),
        ))
    }
}

/// The first state of a shard a split made, as it was sown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Seed {
    /// A snapshot, to take as the shard's own.
    Encoded,
    /// Pages checkpointed as of the split, to take as the shard's own.
    Paged,
}

/// Where the checkpointed pages of a shard that a split made lie, until they
/// are in its home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sown {
    /// Where the split put them.
    Scratch,
    /// Where the store plants them from.
    Seed,
}

/// What [`Layout::plant_snapshot`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Planted {
    /// It moved the seed's snapshot into the home.
    Moved,
    /// The home held a snapshot already; the seed's stays, to discard.
    Held,
}

/// The directory of one shard's replica.
#[derive(Debug, Clone)]
pub(crate) struct Home {
    dir: PathBuf,
    layout: Layout,
}

impl Layout {
    /// The node directory `root`, creating what is missing. The seeds left
    /// from before are waiting to be planted.
    pub(crate) fn open(root: &Path) -> Result<Self> {
        let layout = Self {
            root: root.to_path_buf(),
            release: Release::OURS,
            sown: Arc::default(),
        };
        for dir in [SHARDS, SEEDS, RAN] {
            disk::create_dir_all(&layout.root.join(dir))?;
        }
        let left = ids(&layout.root.join(SEEDS))?;
        layout.sown.lock().extend(left);
        Ok(layout)
    }

    /// The same, where `release` goes on from what it holds.
    pub(crate) const fn of(mut self, release: Release) -> Self {
        self.release = release;
        self
    }

    /// Which release goes on from what it holds.
    pub(crate) const fn release(&self) -> Release {
        self.release
    }

    /// The home of shard `id`.
    pub(crate) fn home(&self, id: ShardId) -> Home {
        Home {
            dir: self.root.join(SHARDS).join(id.get().to_string()),
            layout: self.clone(),
        }
    }

    /// Has the replica of `id`, which is not open, keep its keys in pages
    /// from now on: those it kept in memory go into pages as it opens.
    pub(crate) fn keep_in_pages(&self, id: ShardId) -> Result<()> {
        disk::create_dir_all(&self.home(id).pages())?;
        Ok(())
    }

    /// The shards that have a home.
    pub(crate) fn shards(&self) -> Result<BTreeSet<ShardId>> {
        Ok(ids(&self.root.join(SHARDS))?)
    }

    /// How far the replica of `by` applied its log, for all that this node
    /// noted: the last split of it that made a shard which lacks its state.
    pub(crate) fn split_through(&self, by: ShardId) -> Result<Index> {
        let mut through = Index::ZERO;
        for id in self.shards()? {
            let home = self.home(id);
            if home.lacks_state()
                && let Some(origin) = home.origin()?
                && origin.by == by
            {
                through = through.max(origin.index);
            }
        }
        Ok(through)
    }

    /// Notes, durably, that the node's replica of `id` ran on a state of its
    /// own: it may have voted, and counted.
    pub(crate) fn ran(&self, id: ShardId) -> Result<()> {
        if !self.has_run(id) {
            let ran = self.root.join(RAN);
            disk::create_dir_all(&ran.join(id.get().to_string()))?;
            sync_dir(&ran)?;
        }
        Ok(())
    }

    /// Whether [`Layout::ran`] was noted of `id`.
    pub(crate) fn has_run(&self, id: ShardId) -> bool {
        self.root.join(RAN).join(id.get().to_string()).is_dir()
    }

    /// Whether the node holds nothing yet: no shard has a home, and no
    /// seed waits to be planted.
    pub(crate) fn is_empty(&self) -> Result<bool> {
        Ok(self.shards()?.is_empty() && ids(&self.root.join(SEEDS))?.is_empty())
    }

    /// Writes `seed` as the first snapshot of shard `id`, durably, for the
    /// store to plant.
    #[cfg(test)]
    pub(crate) fn sow(&self, id: ShardId, seed: &SnapshotBytes) -> Result<()> {
        let dir = self.seed_dir(id);
        // Opening the seed's directory makes it durable in SEEDS.
        SnapshotDir::open(&dir)?.store(seed)?;
        let _new: bool = self.sown.lock().insert(id);
        Ok(())
    }

    /// Writes the snapshot of `state` with `meta` as the first snapshot of
    /// shard `id`, durably, for the store to plant.
    pub(crate) fn sow_state<T: Meta, M: Medium>(
        &self,
        id: ShardId,
        meta: &T,
        state: &ShardStateOn<M>,
    ) -> Result<()> {
        SnapshotDir::open(&self.seed_dir(id))?.store_state(meta, state)?;
        let _new: bool = self.sown.lock().insert(id);
        Ok(())
    }

    /// The seeds written since the last call, by shard. A seed discarded
    /// since it was written is left out.
    pub(crate) fn seeds(&self) -> Result<Vec<(ShardId, Seed)>> {
        let sown = std::mem::take(&mut *self.sown.lock());
        let mut seeds = Vec::new();
        for id in sown {
            if let Some(seed) = self.seed(id)? {
                seeds.push((id, seed));
            }
        }
        Ok(seeds)
    }

    /// The seed of shard `id`, if there is one.
    fn seed(&self, id: ShardId) -> Result<Option<Seed>> {
        let seed = self.seed_dir(id);
        if !seed.exists() {
            return Ok(None);
        }
        if seeded_pages(&seed.join(PAGES)) {
            return Ok(Some(Seed::Paged));
        }
        // Opening it removes what a crash left of a seed being written.
        let _snapshot = SnapshotDir::open(&seed)?;
        Ok(seed.join(FILE).is_file().then_some(Seed::Encoded))
    }

    /// Where the split that makes shard `id` puts its pages while it
    /// checkpoints them, cleared of what an earlier try left: they are
    /// sown by [`Layout::sow_pages`] once checkpointed.
    pub(crate) fn seed_scratch(&self, id: ShardId) -> Result<PathBuf> {
        let scratch = self.seed_dir(id).join(SCRATCH);
        disk::clear_dir(&scratch)?;
        disk::create_dir_all(&scratch)?;
        Ok(scratch)
    }

    /// Sows the pages checkpointed in shard `id`'s scratch as its seed,
    /// durably, for the store to plant: `rename` moves them there from where
    /// they are. Pages sown before a crash, by the same split as of the same
    /// entry, go.
    pub(crate) fn sow_pages(
        &self,
        id: ShardId,
        rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
    ) -> Result<()> {
        let seed = self.seed_dir(id);
        disk::clear_dir(&seed.join(PAGES))?;
        rename(&seed.join(SCRATCH), &seed.join(PAGES))?;
        sync_dir(&seed)?;
        sync_dir(&self.root.join(SEEDS))?;
        let _new: bool = self.sown.lock().insert(id);
        Ok(())
    }

    /// Moves the snapshot seeded for shard `id` into its home, as its own,
    /// durably, unless the home holds one already: whether it did.
    pub(crate) fn plant_snapshot(&self, id: ShardId) -> Result<Planted> {
        let home = self.home(id);
        disk::create_dir_all(&home.snapshot())?;
        if home.holds_snapshot() {
            home.seeded()?;
            return Ok(Planted::Held);
        }
        home.sow()?;
        let seed = self.seed_dir(id);
        let snapshot = home.snapshot();
        disk::rename(&seed.join(FILE), &snapshot.join(FILE))?;
        sync_dir(&snapshot)?;
        sync_dir(&seed)?;
        home.seeded()?;
        Ok(Planted::Moved)
    }

    /// Moves the pages seeded for shard `id`, or `still` in its scratch,
    /// into its home, as its own, durably: the home holds none yet. `rename`
    /// moves them there.
    pub(crate) fn plant_pages(
        &self,
        id: ShardId,
        still: Sown,
        rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
    ) -> Result<()> {
        let home = self.home(id);
        disk::create_dir_all(&home.dir)?;
        disk::clear_dir(&home.pages())?;
        home.sow()?;
        let seed = self.seed_dir(id);
        let from = match still {
            Sown::Scratch => seed.join(SCRATCH),
            Sown::Seed => seed.join(PAGES),
        };
        rename(&from, &home.pages())?;
        sync_dir(&home.dir)?;
        sync_dir(&seed)?;
        home.seeded()?;
        Ok(())
    }

    /// Removes the seed of shard `id`.
    pub(crate) fn discard(&self, id: ShardId) -> Result<()> {
        disk::clear_dir(&self.seed_dir(id))?;
        sync_dir(&self.root.join(SEEDS))?;
        Ok(())
    }

    /// The snapshot seeded for shard `id`, if there is one.
    #[cfg(test)]
    pub(crate) fn seed_snapshot(&self, id: ShardId) -> Option<SnapshotBytes> {
        SnapshotDir::open(&self.seed_dir(id)).ok()?.bytes().ok()?
    }

    pub(crate) fn seed_dir(&self, id: ShardId) -> PathBuf {
        self.root.join(SEEDS).join(id.get().to_string())
    }
}

impl Home {
    /// The home of shard `id` on the same node.
    pub(crate) fn beside(&self, id: ShardId) -> Self {
        self.layout.home(id)
    }

    /// Where the replica's files are.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// Where the replica's log is.
    pub(crate) fn log(&self) -> PathBuf {
        self.dir.join(LOG)
    }

    /// Where the replica's snapshot is.
    pub(crate) fn snapshot(&self) -> PathBuf {
        self.dir.join(SNAPSHOT)
    }

    /// Where the replica keeps what each version changed.
    pub(crate) fn changes(&self) -> PathBuf {
        self.dir.join(CHANGES)
    }

    /// Whether a snapshot is stored there: a seed planted, or one of the
    /// replica's own.
    pub(crate) fn holds_snapshot(&self) -> bool {
        self.snapshot().join(FILE).is_file()
    }

    /// Where the replica keeps its keys in pages, when it keeps them so:
    /// a replica whose home holds this directory does.
    pub(crate) fn pages(&self) -> PathBuf {
        self.dir.join(PAGES)
    }

    /// Whether a page of the replica's was found not to read as it was
    /// written, since it opened or before.
    pub(crate) fn is_spoilt(&self) -> Result<bool> {
        Ok(loss::is_spoilt(&self.pages())?)
    }

    /// Makes the replica's pages, empty, for it to keep its keys in from
    /// now on: it keeps them in memory alone until now, so any there are
    /// left over and go.
    pub(crate) fn fresh_pages(&self) -> Result<PathBuf> {
        let pages = self.pages();
        disk::clear_dir(&pages)?;
        disk::create_dir_all(&pages)?;
        sync_dir(&self.dir)?;
        Ok(pages)
    }

    /// Removes the state of the replica, which dropped its log and does not
    /// run: its log's directory stays, with what it must not forget. One
    /// that kept its keys in pages will again, should it join again.
    pub(crate) fn clear(&self) -> Result<()> {
        let paged = self.pages().is_dir();
        for state in [
            self.incoming(),
            self.dir.join(OUTGOING),
            self.pages(),
            self.snapshot(),
            self.changes(),
            self.dir.join(SOWN),
            self.dir.join(DAMAGED),
            self.dir.join(UNSEEDED),
        ] {
            disk::clear_dir(&state)?;
        }
        if paged {
            disk::create_dir_all(&self.pages())?;
        }
        sync_dir(&self.dir)?;
        disk::create_dir_all(&self.left())?;
        sync_dir(&self.dir)?;
        Ok(())
    }

    /// Whether the replica's state was cleared, and nothing opened it
    /// since.
    pub(crate) fn is_cleared(&self) -> bool {
        self.left().is_dir()
    }

    /// Has the replica hold a state again, once it was cleared.
    pub(crate) fn enter(&self) -> Result<()> {
        if self.is_cleared() {
            disk::clear_dir(&self.left())?;
            sync_dir(&self.dir)?;
        }
        Ok(())
    }

    /// Says that the replica's log does not name yet the first state it is
    /// given, unless it may have run on that already, unseeded.
    fn sow(&self) -> Result<()> {
        if self.is_unseeded() {
            return Ok(());
        }
        disk::create_dir_all(&self.dir.join(SOWN))?;
        sync_dir(&self.dir)?;
        Ok(())
    }

    /// Has the replica open, durably, on the first state that the split
    /// `origin` made, whose seed is not planted yet: its log starts after a
    /// state that is not there.
    pub(crate) fn unseeded(&self, origin: Origin) -> Result<()> {
        self.sow()?;
        let unseeded = self.dir.join(UNSEEDED);
        disk::create_dir_all(&unseeded.join(origin.name()))?;
        sync_dir(&unseeded)?;
        sync_dir(&self.dir)?;
        Ok(())
    }

    /// Whether the replica was given a first state that its log may not name
    /// yet.
    pub(crate) fn is_sown(&self) -> bool {
        self.dir.join(SOWN).is_dir()
    }

    /// Takes back [`Home::is_sown`]: the replica's log names its first
    /// state.
    pub(crate) fn sprouted(&self) -> Result<()> {
        if self.is_sown() {
            disk::clear_dir(&self.dir.join(SOWN))?;
            sync_dir(&self.dir)?;
        }
        Ok(())
    }

    /// Notes that the replica is to go on without what its disk lost, from
    /// when it next opens.
    pub(crate) fn forfeit(&self) -> Result<()> {
        disk::create_dir_all(&self.dir.join(FORFEIT))?;
        Ok(())
    }

    /// Whether [`Home::forfeit`] was called, and [`Home::forfeited`] not yet.
    pub(crate) fn is_forfeit(&self) -> bool {
        self.dir.join(FORFEIT).is_dir()
    }

    /// Takes back [`Home::forfeit`]: the replica's log says so.
    pub(crate) fn forfeited(&self) -> Result<()> {
        disk::clear_dir(&self.dir.join(FORFEIT))?;
        sync_dir(&self.dir)?;
        Ok(())
    }

    /// Notes that the replica's state is not the one its shard came to: it is
    /// not to open on it again.
    pub(crate) fn stray(&self) -> Result<()> {
        disk::create_dir_all(&self.dir.join(ASTRAY))?;
        Ok(())
    }

    /// Whether [`Home::stray`] was called, and [`Home::strayed`] not yet.
    pub(crate) fn is_astray(&self) -> bool {
        self.dir.join(ASTRAY).is_dir()
    }

    /// Takes back [`Home::stray`]: the state is set aside, and the log with it.
    pub(crate) fn strayed(&self) -> Result<()> {
        if self.is_astray() {
            disk::clear_dir(&self.dir.join(ASTRAY))?;
            sync_dir(&self.dir)?;
        }
        Ok(())
    }

    /// Sets the replica's state aside, whole as it is, for one who looks
    /// into what became of it: the replica, which does not run, starts
    /// without one. One set aside before goes. A replica that kept its
    /// keys in pages will again.
    pub(crate) fn set_aside(&self) -> Result<()> {
        let paged = self.pages().is_dir();
        let mut states = Vec::new();
        for state in [self.snapshot(), self.pages()] {
            if state.is_dir() && fs::read_dir(&state)?.next().is_some() {
                states.push(state);
            }
        }
        if states.is_empty() {
            return Ok(());
        }
        let damaged = self.dir.join(DAMAGED);
        disk::clear_dir(&damaged)?;
        disk::create_dir_all(&damaged)?;
        for state in states {
            if let Some(name) = state.file_name() {
                disk::rename(&state, &damaged.join(name))?;
            }
        }
        sync_dir(&damaged)?;
        if paged {
            disk::create_dir_all(&self.pages())?;
        }
        sync_dir(&self.dir)?;
        Ok(())
    }

    /// Removes the state set aside, if one was: the replica holds all that
    /// its shard does again.
    pub(crate) fn mended(&self) -> Result<()> {
        let damaged = self.dir.join(DAMAGED);
        if damaged.is_dir() {
            disk::clear_dir(&damaged)?;
            sync_dir(&self.dir)?;
        }
        Ok(())
    }

    /// The split that made the shard, if the replica may have no state yet.
    fn origin(&self) -> Result<Option<Origin>> {
        for entry in fs::read_dir(self.dir.join(UNSEEDED))? {
            let name = entry?.file_name();
            if let Some(origin) = name.to_str().and_then(Origin::named) {
                return Ok(Some(origin));
            }
        }
        Ok(None)
    }

    /// Whether the replica may have no state yet that its log starts after.
    pub(crate) fn is_unseeded(&self) -> bool {
        self.dir.join(UNSEEDED).is_dir()
    }

    /// Whether a state is there for the replica to open on: a snapshot, or
    /// the checkpoint of its pages.
    pub(crate) fn holds_state(&self) -> bool {
        self.holds_snapshot() || seeded_pages(&self.pages())
    }

    /// Whether the replica has a log and lost the state it starts after: a
    /// crash came before its seed was written. It has it again once the split
    /// that made it applies again.
    pub(crate) fn lacks_state(&self) -> bool {
        self.is_unseeded() && !self.holds_state()
    }

    /// Notes that a state that the replica's log starts after is there,
    /// durably.
    pub(crate) fn seeded(&self) -> Result<()> {
        if self.is_unseeded() {
            disk::clear_dir(&self.dir.join(UNSEEDED))?;
            sync_dir(&self.dir)?;
        }
        Ok(())
    }

    fn left(&self) -> PathBuf {
        self.dir.join(LEFT)
    }

    /// Where pages a snapshot sent to the replica is put in go, until they
    /// take the place of its own.
    pub(crate) fn incoming(&self) -> PathBuf {
        self.dir.join(INCOMING)
    }

    /// Puts the incoming pages in the place of the replica's own,
    /// durably: a crash leaves either, whole, once the home is settled.
    pub(crate) fn take_incoming(&self) -> Result<()> {
        swap(
            &self.incoming(),
            &self.pages(),
            &self.dir.join(OUTGOING),
            &self.dir,
        )?;
        Ok(())
    }

    /// Finishes taking incoming pages that a crash cut short once the
    /// replica's own were aside. Before that they may have only some of their
    /// image in, so they stay where they are.
    pub(crate) fn settle_pages(&self) -> Result<()> {
        let (pages, outgoing) = (self.pages(), self.dir.join(OUTGOING));
        if outgoing.exists() {
            for aside in [self.incoming(), outgoing] {
                settle(&aside, &pages)?;
            }
        }
        sync_dir(&self.dir)?;
        Ok(())
    }

    /// Moves the snapshot seeded for the new shard `id` into its home: see
    /// [`Layout::plant_snapshot`].
    pub(crate) fn plant(&self, id: ShardId) -> Result<Planted> {
        self.layout.plant_snapshot(id)
    }

    /// Writes the snapshot of `state` with `meta` as the first snapshot of
    /// the new shard `id`, durably, for the store to plant.
    pub(crate) fn sow_state<T: Meta, M: Medium>(
        &self,
        id: ShardId,
        meta: &T,
        state: &ShardStateOn<M>,
    ) -> Result<()> {
        self.layout.sow_state(id, meta, state)
    }

    /// Which release goes on from what it holds.
    pub(crate) const fn release(&self) -> Release {
        self.layout.release
    }

    /// The layout this home is in.
    pub(crate) const fn layout(&self) -> &Layout {
        &self.layout
    }
}

/// Puts the directory `new` in the place of `place`, durably, with what
/// was there set `aside` meanwhile and then removed, all in `parent`.
fn swap(new: &Path, place: &Path, aside: &Path, parent: &Path) -> io::Result<()> {
    if place.exists() {
        disk::rename(place, aside)?;
        sync_dir(parent)?;
    }
    disk::rename(new, place)?;
    sync_dir(parent)?;
    disk::clear_dir(aside)?;
    sync_dir(parent)
}

/// Settles the directory `aside`, one of the two a swap a crash cut
/// short left beside `place`: while a directory is in place, it goes;
/// else it takes the place. Settle the new one first, then the old.
fn settle(aside: &Path, place: &Path) -> io::Result<()> {
    if place.exists() {
        disk::clear_dir(aside)
    } else if aside.exists() {
        disk::rename(aside, place)
    } else {
        Ok(())
    }
}

/// Whether seeded pages in `dir` hold a checkpoint, looked at without
/// opening them, which would clear what a split still writes there.
fn seeded_pages(dir: &Path) -> bool {
    oleaph_storage::Pages::is_checkpointed_at(dir)
}

/// The shard ids named by the entries of `dir`. Entries that do not name
/// one are left alone.
fn ids(dir: &Path) -> io::Result<BTreeSet<ShardId>> {
    let mut ids = BTreeSet::new();
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if let Some(id) = name.to_str().and_then(|name| name.parse().ok()) {
            let _new: bool = ids.insert(ShardId::new(id));
        }
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use oleaph_shard::ShardId;

    use oleaph_cft::Index;

    use super::{Layout, Origin, Planted};
    use crate::snapshot::{SnapshotBytes, SnapshotDir};

    /// The seeds `layout` took since the last call, with the snapshots
    /// they store.
    fn sown(layout: &Layout) -> Vec<(ShardId, Option<SnapshotBytes>)> {
        let seeds = layout.seeds().unwrap();
        seeds
            .iter()
            .map(|(id, _)| (*id, layout.seed_snapshot(*id)))
            .collect()
    }

    #[test]
    fn a_seeded_snapshot_moves_into_a_home_that_holds_none() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout::open(root.path()).unwrap();
        let (shard, seed) = (ShardId::new(2), SnapshotBytes::from_vec(vec![1, 2, 3]));
        layout.sow(shard, &seed).unwrap();
        assert_eq!(layout.plant_snapshot(shard).unwrap(), Planted::Moved);
        let home = SnapshotDir::open(&layout.home(shard).snapshot()).unwrap();
        assert_eq!(home.bytes().unwrap(), Some(seed.clone()), "the home's own");
        assert_eq!(layout.seed_snapshot(shard), None, "moved, not copied");
        layout
            .sow(shard, &SnapshotBytes::from_vec(vec![4]))
            .unwrap();
        assert_eq!(layout.plant_snapshot(shard).unwrap(), Planted::Held);
        assert_eq!(home.bytes().unwrap(), Some(seed), "kept");
    }

    #[test]
    fn a_home_names_the_split_that_makes_its_state_until_it_has_one() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout::open(root.path()).unwrap();
        let by = ShardId::new(4);
        let through = |shard| layout.split_through(shard).unwrap();
        assert_eq!(through(by), Index::ZERO, "nothing noted");
        for (shard, index) in [(5, 9), (6, 7)] {
            let home = layout.home(ShardId::new(shard));
            assert!(!home.is_unseeded());
            home.unseeded(Origin::new(by, Index::new(index))).unwrap();
            assert!(home.is_unseeded() && home.lacks_state());
        }
        assert_eq!(through(by), Index::new(9), "the later one");
        assert_eq!(through(ShardId::new(5)), Index::ZERO, "another's");
        let seed = SnapshotBytes::from_vec(vec![1]);
        layout.sow(ShardId::new(5), &seed).unwrap();
        let _planted = layout.plant_snapshot(ShardId::new(5)).unwrap();
        assert!(!layout.home(ShardId::new(5)).is_unseeded(), "it has one");
        assert_eq!(through(by), Index::new(7), "the one left");
        layout.home(ShardId::new(6)).clear().unwrap();
        assert!(!layout.home(ShardId::new(6)).is_unseeded(), "left out");
        assert_eq!(through(by), Index::ZERO);
    }

    #[test]
    fn a_home_is_forfeit_until_the_log_says_so() {
        let root = tempfile::tempdir().unwrap();
        let home = Layout::open(root.path()).unwrap().home(ShardId::FIRST);
        assert!(!home.is_forfeit());
        home.forfeit().unwrap();
        assert!(home.is_forfeit());
        home.forfeited().unwrap();
        assert!(!home.is_forfeit());
    }

    /// Incoming pages take the place of a home's own whole; a swap a
    /// crash cut short is finished once the home's own are aside, and
    /// dropped before.
    #[test]
    fn incoming_pages_take_the_place_of_a_homes_own() {
        let root = tempfile::tempdir().unwrap();
        let home = Layout::open(root.path()).unwrap().home(ShardId::FIRST);
        let mark = |dir: &std::path::Path, name: &str| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(name), b"").unwrap();
        };
        let marked = |name: &str| home.pages().join(name).is_file();
        let old = home.pages().with_file_name("pages.old");
        mark(&home.pages(), "own");
        mark(&home.incoming(), "sent");
        home.take_incoming().unwrap();
        assert!(marked("sent") && !marked("own"), "taken");
        assert!(!home.incoming().exists() && !old.exists(), "nothing aside");

        mark(&home.incoming(), "cut short");
        home.settle_pages().unwrap();
        assert!(marked("sent") && !marked("cut short"), "not before");
        assert!(home.incoming().exists(), "it may go on");

        std::fs::rename(home.pages(), &old).unwrap();
        mark(&home.incoming(), "aside");
        home.settle_pages().unwrap();
        assert!(marked("aside") && !old.exists(), "finished once aside");

        std::fs::rename(home.pages(), &old).unwrap();
        home.settle_pages().unwrap();
        assert!(marked("aside"), "put back with none incoming");
    }

    #[test]
    fn seeds_stay_until_they_are_discarded() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout::open(root.path()).unwrap();
        assert!(layout.is_empty().unwrap(), "new");
        let seed = SnapshotBytes::from_vec(vec![1, 2, 3]);
        let home = layout.home(ShardId::FIRST);
        assert!(home.log().ends_with("shards/1/log"), "log");
        assert!(home.snapshot().ends_with("shards/1/snapshot"), "snapshot");
        layout.sow(ShardId::new(2), &seed).unwrap();
        assert_eq!(
            sown(&layout),
            [(ShardId::new(2), Some(seed.clone()))],
            "sown"
        );
        assert!(layout.seeds().unwrap().is_empty(), "taken");
        std::fs::create_dir_all(home.log()).unwrap();
        std::fs::create_dir_all(root.path().join("shards/not-a-shard")).unwrap();
        assert_eq!(layout.shards().unwrap(), [ShardId::FIRST].into(), "homes");
        assert!(!layout.is_empty().unwrap(), "holds a shard");

        let reopened = Layout::open(root.path()).unwrap();
        assert_eq!(
            sown(&reopened),
            [(ShardId::new(2), Some(seed.clone()))],
            "left from before"
        );
        reopened.discard(ShardId::new(2)).unwrap();
        reopened.discard(ShardId::new(2)).unwrap();
        let again = Layout::open(root.path()).unwrap();
        assert!(again.seeds().unwrap().is_empty(), "gone");

        layout.sow(ShardId::new(3), &seed).unwrap();
        layout.discard(ShardId::new(3)).unwrap();
        assert!(
            layout.seeds().unwrap().is_empty(),
            "a seed discarded since it was written is left out"
        );
    }
}
