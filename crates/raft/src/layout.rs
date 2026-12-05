//! Where a node keeps its shards, and the seeds of the shards its splits
//! make.
//!
//! ```text
//! <root>/shards/<id>/log/        a replica's Raft log
//! <root>/shards/<id>/snapshot/   its latest snapshot, in memory
//! <root>/shards/<id>/pages/      its keys, when it keeps them in pages,
//!                                whose newest checkpoint is its snapshot
//! <root>/shards/<id>/pages.new/  a snapshot it is sent, put in pages
//! <root>/shards/<id>/pages.old/  the pages that one took the place of
//! <root>/seeds/<id>/snapshot     the first snapshot of a shard a split made,
//!                                until the store plants it
//! <root>/seeds/<id>/pages/       or, when the shard split kept its keys in
//!                                pages, the new shard's pages, whose
//!                                newest checkpoint is its first snapshot
//! <root>/seeds/<id>/pages.new/   those pages, until they are checkpointed
//! <root>/shards/<id>.new/        a replica's home being replaced
//! <root>/shards/<id>.old/        the home it replaces
//! ```
//!
//! A split writes its seed, durably, before it finishes applying, so a
//! crash either replays the split or finds the seed. The store plants each
//! seed as the new shard's snapshot, unless the shard already holds one,
//! and only then removes it. Seeded pages are not copied: they are
//! forked from the splitting shard's, and planted by moving them into
//! the new shard's home. They are checkpointed beside the seed and only
//! then moved in its place, so a seed in pages is always whole.
//!
//! A home is replaced by renaming the old one aside and the new one into
//! its place. Opening the layout finishes a replacement a crash cut short
//! once the old home is aside, and drops it before.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_shard::ShardId;
use oleaph_wal::{disk, sync_dir};
use parking_lot::Mutex;

use crate::error::Result;
use crate::snapshot::{SnapshotBytes, SnapshotDir};

const SHARDS: &str = "shards";
const SEEDS: &str = "seeds";
const LOG: &str = "log";
const SNAPSHOT: &str = "snapshot";
const PAGES: &str = "pages";
/// Pages a snapshot is received into, until they take the place of
/// [`PAGES`].
const INCOMING: &str = "pages.new";
/// The pages incoming ones took the place of, until they are removed.
const OUTGOING: &str = "pages.old";
/// Pages a split puts in a seed, until they are checkpointed.
const SCRATCH: &str = "pages.new";

/// What a home being replaced is, by the suffix of its directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Aside {
    /// The new home, until it takes the old one's place.
    New,
    /// The old home, until it is removed.
    Old,
}

impl Aside {
    const fn suffix(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Old => "old",
        }
    }

    /// The shard and what it is of the directory named `name`, if it is
    /// a home being replaced.
    fn parse(name: &str) -> Option<(ShardId, Self)> {
        let (id, suffix) = name.split_once('.')?;
        let aside = [Self::New, Self::Old]
            .into_iter()
            .find(|aside| aside.suffix() == suffix)?;
        Some((ShardId::new(id.parse().ok()?), aside))
    }
}

/// A node's directory, and the seeds written since the store last looked.
/// Clones share the same seeds.
#[derive(Debug, Clone)]
pub(crate) struct Layout {
    root: PathBuf,
    sown: Arc<Mutex<BTreeSet<ShardId>>>,
}

/// The first state of a shard a split made, as it was sown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Seed {
    /// A snapshot, to store as the shard's own.
    Encoded(SnapshotBytes),
    /// Pages checkpointed as of the split, to take as the shard's own.
    Paged,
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
            sown: Arc::default(),
        };
        for dir in [layout.root.join(SHARDS), layout.root.join(SEEDS)] {
            disk::create_dir_all(&dir)?;
        }
        layout.finish_replacing()?;
        let left = ids(&layout.root.join(SEEDS))?;
        layout.sown.lock().extend(left);
        Ok(layout)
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

    /// Whether the node holds nothing yet: no shard has a home, and no
    /// seed waits to be planted.
    pub(crate) fn is_empty(&self) -> Result<bool> {
        Ok(self.shards()?.is_empty() && ids(&self.root.join(SEEDS))?.is_empty())
    }

    /// Writes `seed` as the first snapshot of shard `id`, durably, for the
    /// store to plant.
    pub(crate) fn sow(&self, id: ShardId, seed: &SnapshotBytes) -> Result<()> {
        let dir = self.seed_dir(id);
        // Opening the seed's directory makes it durable in SEEDS.
        SnapshotDir::open(&dir)?.store(seed)?;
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
        Ok(SnapshotDir::open(&seed)?.load()?.map(Seed::Encoded))
    }

    /// Where the split that makes shard `id` puts its pages while it
    /// checkpoints them, cleared of what an earlier try left: they are
    /// sown by [`Layout::sow_pages`] once checkpointed.
    pub(crate) fn seed_scratch(&self, id: ShardId) -> Result<PathBuf> {
        let scratch = self.seed_dir(id).join(SCRATCH);
        remove(&scratch)?;
        disk::create_dir_all(&scratch)?;
        Ok(scratch)
    }

    /// Sows the pages checkpointed in shard `id`'s scratch as its seed,
    /// durably, for the store to plant. Pages sown before a crash, by the
    /// same split as of the same entry, stay, and the scratch goes.
    pub(crate) fn sow_pages(&self, id: ShardId) -> Result<()> {
        let seed = self.seed_dir(id);
        if seeded_pages(&seed.join(PAGES)) {
            remove(&seed.join(SCRATCH))?;
        } else {
            remove(&seed.join(PAGES))?;
            disk::rename(&seed.join(SCRATCH), &seed.join(PAGES))?;
        }
        sync_dir(&seed)?;
        sync_dir(&self.root.join(SEEDS))?;
        let _new: bool = self.sown.lock().insert(id);
        Ok(())
    }

    /// Moves the pages seeded for shard `id` into its home, as its own,
    /// durably: the home holds none yet.
    pub(crate) fn plant_pages(&self, id: ShardId) -> Result<()> {
        let home = self.home(id);
        disk::create_dir_all(&home.dir)?;
        remove(&home.pages())?;
        let seed = self.seed_dir(id);
        disk::rename(&seed.join(PAGES), &home.pages())?;
        sync_dir(&home.dir)?;
        sync_dir(&seed)?;
        Ok(())
    }

    /// Removes the seed of shard `id`.
    pub(crate) fn discard(&self, id: ShardId) -> Result<()> {
        remove(&self.seed_dir(id))?;
        sync_dir(&self.root.join(SEEDS))?;
        Ok(())
    }

    /// Finishes each replacement of a home that a crash cut short: one
    /// whose old home is aside, and whose new one is not in its place
    /// yet, goes on; one whose old home is still in place is dropped.
    fn finish_replacing(&self) -> Result<()> {
        let shards = self.root.join(SHARDS);
        let mut aside = BTreeSet::new();
        for entry in fs::read_dir(&shards)? {
            let name = entry?.file_name();
            if let Some((id, what)) = name.to_str().and_then(Aside::parse) {
                let _new: bool = aside.insert((what, id));
            }
        }
        if aside.is_empty() {
            return Ok(());
        }
        // The new homes first: an old one is kept only while no home is
        // in place.
        for (what, id) in aside {
            let home = self.home(id);
            settle(&home.aside(what), &home.dir)?;
        }
        sync_dir(&shards)?;
        Ok(())
    }

    fn seed_dir(&self, id: ShardId) -> PathBuf {
        self.root.join(SEEDS).join(id.get().to_string())
    }
}

impl Home {
    /// Where the replica's log is.
    pub(crate) fn log(&self) -> PathBuf {
        self.dir.join(LOG)
    }

    /// Where the replica's snapshot is.
    pub(crate) fn snapshot(&self) -> PathBuf {
        self.dir.join(SNAPSHOT)
    }

    /// Where the replica keeps its keys in pages, when it keeps them so:
    /// a replica whose home holds this directory does.
    pub(crate) fn pages(&self) -> PathBuf {
        self.dir.join(PAGES)
    }

    /// Makes the replica's pages, empty, for it to keep its keys in from
    /// now on: it keeps them in memory alone until now, so any there are
    /// left over and go.
    pub(crate) fn fresh_pages(&self) -> Result<PathBuf> {
        let pages = self.pages();
        remove(&pages)?;
        disk::create_dir_all(&pages)?;
        sync_dir(&self.dir)?;
        Ok(pages)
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

    /// Drops incoming pages, if there are any.
    pub(crate) fn drop_incoming(&self) -> Result<()> {
        remove(&self.incoming())?;
        Ok(())
    }

    /// Finishes taking incoming pages that a crash cut short once the
    /// replica's own were aside, and drops incoming pages before.
    pub(crate) fn settle_pages(&self) -> Result<()> {
        for aside in [self.incoming(), self.dir.join(OUTGOING)] {
            settle(&aside, &self.pages())?;
        }
        sync_dir(&self.dir)?;
        Ok(())
    }

    /// Writes `seed` as the first snapshot of the new shard `id`, durably,
    /// for the store to plant.
    pub(crate) fn sow(&self, id: ShardId, seed: &SnapshotBytes) -> Result<()> {
        self.layout.sow(id, seed)
    }

    /// The layout this home is in.
    pub(crate) const fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Replaces this home, durably, by a new one that `fill` fills: a
    /// crash leaves either, whole.
    pub(crate) fn replace(&self, fill: impl FnOnce(&Self) -> Result<()>) -> Result<()> {
        let new = self.aside(Aside::New);
        let old = self.aside(Aside::Old);
        remove(&new)?;
        disk::create_dir_all(&new)?;
        fill(&Self {
            dir: new.clone(),
            layout: self.layout.clone(),
        })?;
        swap(&new, &self.dir, &old, &self.layout.root.join(SHARDS))?;
        Ok(())
    }

    /// Where this home goes while it is replaced, as `what`.
    fn aside(&self, what: Aside) -> PathBuf {
        let mut name = self.dir.clone().into_os_string();
        name.push(".");
        name.push(what.suffix());
        PathBuf::from(name)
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
    remove(aside)?;
    sync_dir(parent)
}

/// Settles the directory `aside`, one of the two a swap a crash cut
/// short left beside `place`: while a directory is in place, it goes;
/// else it takes the place. Settle the new one first, then the old.
fn settle(aside: &Path, place: &Path) -> io::Result<()> {
    if place.exists() {
        remove(aside)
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

/// Removes the directory `dir` and what it holds, if it is there.
fn remove(dir: &Path) -> io::Result<()> {
    match disk::remove_dir_all(dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        Ok(()) | Err(_) => Ok(()),
    }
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
    use oleaph_shard::{ShardId, ShardState};

    use super::{Layout, Seed};
    use crate::snapshot::SnapshotBytes;
    use crate::types::SnapshotMeta;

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
        assert!(
            marked("sent") && !home.incoming().exists(),
            "dropped before"
        );

        std::fs::rename(home.pages(), &old).unwrap();
        mark(&home.incoming(), "aside");
        home.settle_pages().unwrap();
        assert!(marked("aside") && !old.exists(), "finished once aside");

        std::fs::rename(home.pages(), &old).unwrap();
        home.settle_pages().unwrap();
        assert!(marked("aside"), "put back with none incoming");

        mark(&home.incoming(), "left");
        home.drop_incoming().unwrap();
        home.drop_incoming().unwrap();
        assert!(!home.incoming().exists() && marked("aside"), "dropped");
    }

    #[test]
    fn seeds_stay_until_they_are_discarded() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout::open(root.path()).unwrap();
        assert!(layout.is_empty().unwrap(), "new");
        let seed = SnapshotBytes::encode(&SnapshotMeta::default(), &ShardState::default()).unwrap();
        let home = layout.home(ShardId::FIRST);
        assert!(home.log().ends_with("shards/1/log"), "log");
        assert!(home.snapshot().ends_with("shards/1/snapshot"), "snapshot");
        home.sow(ShardId::new(2), &seed).unwrap();
        assert_eq!(
            layout.seeds().unwrap(),
            [(ShardId::new(2), Seed::Encoded(seed.clone()))],
            "sown"
        );
        assert!(layout.seeds().unwrap().is_empty(), "taken");
        std::fs::create_dir_all(home.log()).unwrap();
        std::fs::create_dir_all(root.path().join("shards/not-a-shard")).unwrap();
        assert_eq!(layout.shards().unwrap(), [ShardId::FIRST].into(), "homes");
        assert!(!layout.is_empty().unwrap(), "holds a shard");

        let reopened = Layout::open(root.path()).unwrap();
        assert_eq!(
            reopened.seeds().unwrap(),
            [(ShardId::new(2), Seed::Encoded(seed.clone()))],
            "left from before"
        );
        reopened.discard(ShardId::new(2)).unwrap();
        reopened.discard(ShardId::new(2)).unwrap();
        let again = Layout::open(root.path()).unwrap();
        assert!(again.seeds().unwrap().is_empty(), "gone");

        home.sow(ShardId::new(3), &seed).unwrap();
        layout.discard(ShardId::new(3)).unwrap();
        assert!(
            layout.seeds().unwrap().is_empty(),
            "a seed discarded since it was written is left out"
        );
    }

    #[test]
    fn a_home_is_replaced_whole_and_a_replacement_cut_short_is_finished_or_dropped() {
        let root = tempfile::tempdir().unwrap();
        let layout = Layout::open(root.path()).unwrap();
        let home = layout.home(ShardId::FIRST);
        std::fs::create_dir_all(home.log()).unwrap();
        std::fs::write(home.log().join("old"), b"").unwrap();
        home.replace(|new| Ok(std::fs::create_dir_all(new.log())?))
            .unwrap();
        assert!(home.log().exists(), "the new home");
        assert!(!home.log().join("old").exists(), "the old one is gone");
        let shards = root.path().join("shards");
        let names = |dir: &std::path::Path| -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        assert_eq!(names(&shards), ["1"], "nothing aside");
        let failed = home.replace(|_| Err(crate::error::Error::Initialized));
        assert!(failed.is_err(), "a fill that fails");
        assert!(home.log().exists(), "leaves the home");

        // Cut short before the old home moved aside: the new one is
        // dropped.
        std::fs::create_dir_all(shards.join("1.new/log")).unwrap();
        // Cut short once it moved aside: the new one takes its place.
        std::fs::create_dir_all(shards.join("2.new/log")).unwrap();
        std::fs::create_dir_all(shards.join("2.old/old")).unwrap();
        // Cut short before the old one was removed.
        std::fs::create_dir_all(shards.join("3/new")).unwrap();
        std::fs::create_dir_all(shards.join("3.old/old")).unwrap();
        // Not a home.
        std::fs::create_dir_all(shards.join("4.other")).unwrap();
        let _reopened = Layout::open(root.path()).unwrap();
        assert_eq!(names(&shards), ["1", "2", "3", "4.other"], "finished");
        assert!(shards.join("1/log").exists(), "kept");
        assert!(shards.join("2/log").exists(), "the new home");
        assert!(shards.join("3/new").exists(), "the new home");
    }
}
