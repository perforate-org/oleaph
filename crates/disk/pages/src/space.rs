//! The page space: the newest checkpoint's files, the pages being
//! written to the next one, and the pages changed since.
//!
//! The directory holds the files `<n>.base` and `<n>.overlay`, numbered
//! in the order they were made, and `CURRENT`, which names the newest
//! checkpoint's files:
//!
//! ```text
//! "OLPC" framed: seq u64 | base u64 (0 for none) | overlays u32 | overlay u64 * overlays | meta bytes
//!                | staged u8 | prior meta bytes (when staged is 1)
//! ```
//!
//! A checkpoint [staged](Install::Staged) rather than installed keeps the one
//! before it: the same files but its last overlay, with the prior meta. It
//! is settled, or taken back on opening, by [`Pages::open_at`], so that
//! two spaces can be checkpointed as one: one is staged, the other names
//! its seq as it is installed, and the first is settled after.
//!
//! `CURRENT` is replaced whole, durably, after the files it names are, so
//! a crash leaves the old checkpoint or the new one. Files it does not
//! name are what a crash cut short, or what a merge replaced: opening the
//! space removes them.

use std::fs;
use std::io;
use std::mem;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_codec::{DecodeError, Format, put_bytes};
use oleaph_cow::Sharing;
use oleaph_wal::disk;

use crate::cache::{Cache, DEFAULT_PAGES};
use crate::layer::{Base, Overlay};
use crate::merge::{self, Plan};
use crate::page::{Bytes, Page, ZEROS};
use crate::{PAGE, PageId, PagesError};

mod ahead;
mod checkpoint;
mod claims;
mod listing;
mod writing;

pub use self::checkpoint::{Checkpoint, Pinned};
use self::claims::Claims;
use self::listing::{Cause, Merger, Told};
pub use self::listing::{Listed, Listing, Replaced};
pub use self::writing::{Freezing, Merged, Merging, Written};
use self::writing::{Into, Made};

/// The name of the file that names the checkpoint's files.
const CURRENT: &str = "CURRENT";
const CURRENT_FORMAT: Format = Format::new(*b"OLPC", 1);
/// Whether `CURRENT` keeps the checkpoint before a staged one.
const UNSTAGED: u8 = 0;
const STAGED: u8 = 1;
/// What the temporary files of a write start with.
const TEMPORARY: &str = ".tmp-";

/// Pages changed in memory since the last freeze, by number: a copy of
/// the space shares them.
type Delta = Sharing<PageId, Box<Bytes>>;

/// Pages set aside, to be read until a checkpoint holds them.
#[derive(Debug, Clone, Default)]
struct Frozen {
    /// The number of the overlay they are being written to: none in a fork
    /// taken meanwhile, or once writing it failed, when they go into the next.
    into: Option<u64>,
    /// Newest first: a page is as the first that has it says.
    layers: Vec<Arc<Delta>>,
}

impl Frozen {
    /// Page `id`, if it is among them.
    fn get(&self, id: PageId) -> Option<&Bytes> {
        let mut layers = self.layers.iter();
        layers.find_map(|layer| layer.get(&id)).map(|page| &**page)
    }
}

/// Whether a space is the one its directory is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// It is: it takes its checkpoints there.
    Own,
    /// It is, and is being [filled](Pages::fill).
    Filling,
    /// It is a copy, and takes none.
    Copy,
}

/// What is known of the list of files on a space's disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnDisk {
    /// It names the files the space goes by.
    Same,
    /// Writing one after failed: it may name those. It is written anew before
    /// another checkpoint is.
    Unsure,
}

/// What was written, to be put in place: see [`Pages::installing`].
#[derive(Debug)]
#[must_use = "what was written counts only once it is installed"]
#[non_exhaustive]
pub enum Install {
    /// The newest checkpoint.
    Checkpoint(Written),
    /// The newest checkpoint, which keeps the one before it until it is
    /// [settled](Pages::settling): a crash before then opens at either, as
    /// [`Pages::open_at`] is told. No freeze or merge begins until then.
    Staged(Written),
    /// A merge, in the place of the files it merged, which are removed after.
    Merge(Merged),
}

/// A file of the space with its number.
#[derive(Debug)]
struct Numbered<T> {
    number: u64,
    file: T,
}

/// The files of a space, and the checkpoint they are.
#[derive(Debug, Clone)]
struct Files {
    base: Option<Arc<Numbered<Base>>>,
    /// Oldest first.
    overlays: Vec<Arc<Numbered<Overlay>>>,
    checkpoint: Checkpoint,
    /// The meta of the checkpoint before, while the newest is staged.
    prior: Option<Vec<u8>>,
}

impl Files {
    /// Page `id` as they hold it: `None` when none does.
    fn read(&self, id: PageId) -> Result<Option<Arc<Bytes>>, PagesError> {
        for overlay in self.overlays.iter().rev() {
            if let Some(page) = overlay.file.read(id)? {
                return Ok(Some(Arc::new(page)));
            }
        }
        match &self.base {
            Some(base) => Ok(base.file.read(id)?.map(Arc::new)),
            None => Ok(None),
        }
    }

    /// Has the system read the pages `ids` while the caller goes on, and says
    /// how many bytes of the files that takes.
    fn foretell(&self, ids: impl Iterator<Item = PageId>) -> u64 {
        let (mut blocks, mut below) = (Vec::new(), Vec::new());
        for id in ids {
            match self.overlaid(id) {
                Some(block) => blocks.push(block),
                None => below.push(id),
            }
        }
        if let Some(base) = self.base.as_ref().map(|base| &base.file) {
            // The base says where a page is in a place of its own.
            let layer = self.overlays.len();
            let of = |place: Range<u64>| (layer, place);
            let groups = below.iter().filter_map(|id| base.group(*id).map(of));
            let _ahead = self.read_ahead(groups.collect());
            blocks.extend(below.iter().filter_map(|id| base.place(*id).map(of)));
        }
        self.read_ahead(blocks)
    }

    /// Where the newest overlay with page `id` holds it, if one does: which
    /// that is, and the block there.
    fn overlaid(&self, id: PageId) -> Option<(usize, Range<u64>)> {
        let overlays = self.overlays.iter().enumerate().rev();
        let mut places =
            overlays.filter_map(|(layer, overlay)| Some((layer, overlay.file.place(id)?)));
        places.next()
    }

    /// Has the system read `blocks`, each in an overlay or, one past the last
    /// of those, in the base: how many bytes that takes.
    fn read_ahead(&self, blocks: Vec<(usize, Range<u64>)>) -> u64 {
        ahead::runs(blocks)
            .map(|(layer, run)| {
                let len = run.end.saturating_sub(run.start);
                match (self.overlays.get(layer), &self.base) {
                    (Some(overlay), _) => overlay.file.foretell(run),
                    (None, Some(base)) => base.file.foretell(run),
                    (None, None) => {}
                }
                len
            })
            .sum()
    }

    /// The list of them, as `CURRENT` holds it.
    fn encode(&self) -> Result<Vec<u8>, PagesError> {
        let listed = CurrentFiles {
            checkpoint: self.checkpoint.clone(),
            base: self.base.as_ref().map(|base| base.number),
            overlays: self.overlays.iter().map(|overlay| overlay.number).collect(),
            prior: self.prior.clone(),
        };
        Ok(listed.encode()?)
    }
}

/// A page space; see the crate's documentation.
#[derive(Debug)]
pub struct Pages {
    dir: PathBuf,
    standing: Standing,
    files: Files,
    /// The list it was told of last: one made after it holds the same.
    told: Told,
    /// Whether the list on disk is known to be of `files`.
    disk: OnDisk,
    frozen: Frozen,
    delta: Delta,
    /// The number the next file takes.
    next: u64,
    /// How many times pages were set aside, for a copy to tell whether it is
    /// of those changed since.
    freezes: u64,
    /// What the merges under way are of.
    claims: Claims,
    /// Pages last read from the files.
    cache: Cache,
}

impl Pages {
    /// Opens the space in `dir`, creating `dir` when it is not there, at
    /// its newest checkpoint.
    ///
    /// # Errors
    ///
    /// When a file cannot be read, or does not decode.
    pub fn open(dir: &Path) -> Result<Self, PagesError> {
        disk::create_dir_all(dir)?;
        let listed = match fs::read(dir.join(CURRENT)) {
            Ok(bytes) => CurrentFiles::decode(&bytes).map_err(PagesError::Current)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => CurrentFiles::default(),
            Err(error) => return Err(error.into()),
        };
        remove_unlisted(dir, &listed)?;
        let base = listed
            .base
            .map(|number| -> Result<_, PagesError> {
                let file = Base::open(&dir.join(base_name(number)))?;
                Ok(Arc::new(Numbered { number, file }))
            })
            .transpose()?;
        let overlays = listed
            .overlays
            .iter()
            .map(|&number| -> Result<_, PagesError> {
                let file = Overlay::open(&dir.join(overlay_name(number)))?;
                Ok(Arc::new(Numbered { number, file }))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            dir: dir.to_path_buf(),
            standing: Standing::Own,
            next: listed.last_number().saturating_add(1),
            files: Files {
                base,
                overlays,
                checkpoint: listed.checkpoint,
                prior: listed.prior,
            },
            told: Told::default(),
            disk: OnDisk::Same,
            frozen: Frozen::default(),
            delta: Delta::default(),
            freezes: 0,
            claims: Claims::default(),
            cache: Cache::new(DEFAULT_PAGES),
        })
    }

    /// Opens the space in `dir`, as [`Pages::open`] does, to be filled: most
    /// pages are written once, with few of those before them written again.
    /// Folding what it holds into a new base time and again as it grows would
    /// write each page several times. So its overlays pile up, squashed only
    /// where they would be too many, until whoever opens it next folds them.
    ///
    /// # Errors
    ///
    /// Those of [`Pages::open`].
    pub fn fill(dir: &Path) -> Result<Self, PagesError> {
        Ok(Self {
            standing: Standing::Filling,
            ..Self::open(dir)?
        })
    }

    /// Opens the space in `dir` at its checkpoint `seq`, as another
    /// space's checkpoint names it: the newest, settled if it was staged,
    /// or the one before a staged one, which is then taken back.
    ///
    /// # Errors
    ///
    /// [`PagesError::Unmatched`] when neither is `seq`; or when a file
    /// cannot be read, written or removed, or does not decode.
    pub fn open_at(dir: &Path, seq: u64) -> Result<Self, PagesError> {
        let mut pages = Self::open(dir)?;
        let held = pages.seq();
        if held == seq {
            if let Some(settling) = pages.settling()? {
                pages.adopt(settling)?;
            }
            return Ok(pages);
        }
        let back = held.checked_sub(1) == Some(seq);
        let files = &mut pages.files;
        let (true, Some(meta), Some(last)) = (back, files.prior.take(), files.overlays.pop())
        else {
            return Err(PagesError::Unmatched { held, wanted: seq });
        };
        files.checkpoint = Checkpoint::new(seq, meta);
        listing::replace(dir, &pages.files.encode()?)?;
        disk::remove_apart(&dir.join(overlay_name(last.number)))?;
        disk::sync_dir(dir)?;
        Ok(pages)
    }

    /// Whether `dir` holds a checkpoint of a space: its list of files is
    /// written last, once the checkpoint is whole. It opens nothing, so
    /// it clears nothing that a space still writes there.
    #[must_use]
    pub fn is_checkpointed_at(dir: &Path) -> bool {
        listing::is_in(dir)
    }

    /// The newest checkpoint installed, which the space opens at: `None` for
    /// one never checkpointed.
    #[must_use]
    pub fn checkpoint(&self) -> Option<&Checkpoint> {
        let checkpoint = &self.files.checkpoint;
        (checkpoint.seq() > 0).then_some(checkpoint)
    }

    /// How many checkpoints were installed.
    const fn seq(&self) -> u64 {
        self.files.checkpoint.seq()
    }

    /// Page `id` as last written: zeros when it never was.
    ///
    /// # Errors
    ///
    /// When a file cannot be read, or the page in it is damaged.
    pub fn read(&self, id: PageId) -> Result<Page<'_>, PagesError> {
        if let Some(page) = self.delta.get(&id) {
            return Ok(Page::lent(page));
        }
        if let Some(page) = self.frozen.get(id) {
            return Ok(Page::lent(page));
        }
        if let Some(page) = self.cache.get(id) {
            return Ok(Page::shared(page));
        }
        let Some(page) = self.files.read(id)? else {
            return Ok(Page::lent(&ZEROS));
        };
        self.cache.put(id, &page);
        Ok(Page::shared(page))
    }

    /// Has the system read the pages `ids` while the caller goes on, but for
    /// those in memory, and says how many bytes of the files that takes. Who
    /// reads them all after waits for the disk about once, not for each.
    pub fn foretell(&self, ids: impl IntoIterator<Item = PageId>) -> u64 {
        let away = |id: &PageId| {
            let here = self.delta.get(id).is_some() || self.frozen.get(*id).is_some();
            !here && !self.cache.holds(*id)
        };
        self.files.foretell(ids.into_iter().filter(away))
    }

    /// The newest checkpoint's pages, to read as they are while the space
    /// goes on changing: what a snapshot of the owner sends. They stay
    /// readable after a merge removes their files, as long as it is held.
    #[must_use]
    pub fn pinned(&self) -> Pinned {
        Pinned::of(&self.files)
    }

    /// How many bytes of pages read from the files it keeps in memory, to
    /// read them again. Pages changed since the last checkpoint are not
    /// among them.
    #[must_use]
    pub fn cached(&self) -> u64 {
        self.cache.bytes()
    }

    /// Keeps no more than `most` bytes of such pages from now on: it starts
    /// with 16 MiB. A copy or a fork starts with what this one may keep.
    pub fn cache_at_most(&mut self, most: u64) {
        self.cache.bound(most);
    }

    /// Page `id`, to change: the change is in memory until the next
    /// checkpoint is installed.
    ///
    /// # Errors
    ///
    /// When the page is not in memory yet and cannot be read.
    pub fn write(&mut self, id: PageId) -> Result<&mut Bytes, PagesError> {
        if self.delta.get(&id).is_none() {
            let page = Box::new(*self.read(id)?);
            let _new = self.delta.insert(&id, page);
        }
        self.delta
            .get_mut(&id)
            .map(|page| &mut **page)
            .ok_or(PagesError::Stale)
    }

    /// Has page `id` hold `page`, whatever it held, which is not read: the
    /// change is in memory until the next checkpoint is installed.
    pub fn replace(&mut self, id: PageId, page: Box<[u8; PAGE]>) {
        let _before = self.delta.insert(&id, page);
    }

    /// One past the highest page written: 0 when none was.
    #[must_use]
    pub fn end(&self) -> u64 {
        let last = |delta: &Delta| delta.last().map_or(0, |page| page.get().saturating_add(1));
        let frozen = self.frozen.layers.iter().map(|layer| last(layer));
        let overlays = self.files.overlays.iter();
        let overlays = overlays.map(|overlay| overlay.file.end());
        let base = self.files.base.as_ref();
        let base = base.map_or(0, |base| base.file.count());
        overlays
            .chain(frozen)
            .chain([last(&self.delta), base])
            .max()
            .unwrap_or(0)
    }

    /// A space in `into`'s directory that reads as this one does now, and
    /// goes on apart from it: its checkpoint's files are linked there, not
    /// copied, and it shares its pages changed since, frozen or not, at a
    /// cost that does not grow with them. `into` is a space never
    /// checkpointed; what it holds in memory is dropped.
    ///
    /// The fork names none of the files until its first checkpoint is
    /// installed: until then it has no checkpoint of its own, and a crash
    /// leaves `into`'s directory as empty as it was.
    ///
    /// # Errors
    ///
    /// [`PagesError::Taken`] when `into` was checkpointed; or when a file
    /// cannot be linked.
    pub fn fork(&self, into: Self) -> Result<Self, PagesError> {
        let held = &into.files;
        if held.checkpoint.seq() != 0 || held.base.is_some() || !held.overlays.is_empty() {
            return Err(PagesError::Taken);
        }
        let dir = into.dir;
        let base = self.files.base.iter();
        let base = base.map(|base| base_name(base.number));
        let overlays = self.files.overlays.iter();
        for name in base.chain(overlays.map(|overlay| overlay_name(overlay.number))) {
            disk::link(&self.dir.join(&name), &dir.join(&name))?;
        }
        // They are durable by the time a list names them: that syncs the
        // directory they are in.
        Ok(Self {
            dir,
            standing: Standing::Own,
            files: Files {
                checkpoint: Checkpoint::default(),
                prior: None,
                ..self.files.clone()
            },
            told: Told::default(),
            disk: OnDisk::Same,
            frozen: Frozen {
                into: None,
                layers: self.frozen.layers.clone(),
            },
            delta: self.delta.clone(),
            next: self.next,
            freezes: self.freezes,
            claims: Claims::default(),
            cache: self.cache.empty(),
        })
    }

    /// Goes on where its directory is now that `from`, which is that or one it
    /// is in, was moved to `to`. Nothing of it is being written meanwhile.
    pub fn moved(&mut self, from: &Path, to: &Path) {
        if let Ok(within) = self.dir.strip_prefix(from) {
            self.dir = to.join(within);
        }
    }

    /// A copy that reads as this one does now, and goes on apart from it in
    /// memory alone: it shares what neither changes, at a cost that does not
    /// grow with the space, and takes no checkpoint. The files it reads stay
    /// readable after a merge removes them, as long as it is held.
    #[must_use]
    pub fn share(&self) -> Self {
        Self {
            dir: self.dir.clone(),
            standing: Standing::Copy,
            files: self.files.clone(),
            told: Told::default(),
            disk: self.disk,
            frozen: self.frozen.clone(),
            delta: self.delta.clone(),
            next: self.next,
            freezes: self.freezes,
            claims: Claims::default(),
            cache: self.cache.empty(),
        }
    }

    /// Reads as `copy` does, a [copy](Self::share) of it that went on apart,
    /// and lets go of what it changed itself since: the pages the copy
    /// changed are then its own, to be checkpointed. A copy that reads as
    /// this one did comes back: to drop it takes as long as there are pages
    /// it alone keeps in memory.
    ///
    /// # Errors
    ///
    /// [`PagesError::Stale`] when a checkpoint of it was frozen or installed
    /// since the copy was taken: it then stays as it is. A merge changes no
    /// page.
    pub fn take_over(&mut self, mut copy: Self) -> Result<Self, PagesError> {
        if (copy.freezes, copy.seq()) != (self.freezes, self.seq()) {
            return Err(PagesError::Stale);
        }
        mem::swap(&mut self.delta, &mut copy.delta);
        Ok(copy)
    }

    /// Sets the pages changed since the last freeze aside, to be written
    /// as the next checkpoint with `meta`, while writes go on. `None` in a
    /// [copy](Pages::share), while the last one frozen is not installed yet, or the newest is
    /// staged and not settled.
    pub fn freeze(&mut self, meta: Vec<u8>) -> Option<Freezing> {
        let staged = self.files.prior.is_some();
        if self.standing == Standing::Copy || self.frozen.into.is_some() || staged {
            return None;
        }
        let anew = match self.disk {
            OnDisk::Same => None,
            OnDisk::Unsure => Some(self.files.clone()),
        };
        let number = self.take_number();
        self.freezes = self.freezes.saturating_add(1);
        let layer = Arc::new(mem::take(&mut self.delta));
        self.frozen.layers.insert(0, layer);
        self.frozen.into = Some(number);
        let checkpoint = Checkpoint::new(self.seq().saturating_add(1), meta);
        let layers = self.frozen.layers.clone();
        let into = (self.dir.clone(), number);
        Some(Freezing::new(into, layers, anew, checkpoint))
    }

    /// Gives up the checkpoint last frozen or staged, as a file of it could
    /// not be written: its pages go into the next one, which may be frozen
    /// from now on.
    ///
    /// A list of files that was not told back may be on the disk all the
    /// same. The next checkpoint writes that of the present files first, so
    /// that whoever checkpoints several spaces as one, and writes the pages of
    /// the one that names the others first, finds them as this one goes on.
    pub fn thaw(&mut self) {
        self.frozen.into = None;
        self.files.prior = None;
        self.disk = OnDisk::Unsure;
    }

    /// Writes the list `listing`, durably, and goes by it at once: for an
    /// owner that has nothing to do meanwhile.
    ///
    /// # Errors
    ///
    /// When it cannot be written, and as [`Self::listed`].
    pub fn adopt(&mut self, listing: Listing) -> Result<(), PagesError> {
        let listed = listing.write()?;
        self.listed(listed)?.remove()
    }

    /// The list that puts `install` in place, to be written outside any lock
    /// on the space and [told back](Self::listed).
    ///
    /// # Errors
    ///
    /// [`PagesError::Stale`] when a checkpoint is not the one last frozen, or
    /// the files that were merged are no longer listed as they were.
    pub fn installing(&self, install: Install) -> Result<Listing, PagesError> {
        match install {
            Install::Checkpoint(written) => self.checkpointing(written, None),
            Install::Staged(written) => {
                self.checkpointing(written, Some(self.files.checkpoint.meta().to_vec()))
            }
            Install::Merge(merged) => self.merged(merged),
        }
    }

    /// The list that lets go of the checkpoint a [staged](Install::Staged) one
    /// keeps, as [`Pages::installing`] gives one: the newest is then the only
    /// one. `None` when none is staged.
    ///
    /// # Errors
    ///
    /// When the list is too long to be one.
    pub fn settling(&self) -> Result<Option<Listing>, PagesError> {
        if self.files.prior.is_none() {
            return Ok(None);
        }
        let files = Files {
            prior: None,
            ..self.files.clone()
        };
        self.listing(files, Cause::Settled).map(Some)
    }

    /// The list of `written` as the newest checkpoint, keeping `prior` as the
    /// meta of the one before it.
    fn checkpointing(
        &self,
        written: Written,
        prior: Option<Vec<u8>>,
    ) -> Result<Listing, PagesError> {
        let (overlay, checkpoint) = written.into_parts();
        let ours = self.frozen.into == Some(overlay.number);
        if !ours || self.files.prior.is_some() {
            return Err(PagesError::Stale);
        }
        let mut files = self.files.clone();
        files.overlays.push(overlay);
        files.checkpoint = checkpoint;
        files.prior = prior;
        self.listing(files, Cause::Checkpointed)
    }

    /// The list of `files`, made for `cause`.
    fn listing(&self, files: Files, cause: Cause) -> Result<Listing, PagesError> {
        Listing::new(self.dir.clone(), files, cause, self.told.clone())
    }

    /// Goes by the files of a list that was written: what it lets go of comes
    /// back, to be removed outside any lock on the space.
    ///
    /// # Errors
    ///
    /// [`PagesError::Stale`] when it was told of another since the list was
    /// made.
    pub fn listed(&mut self, listed: Listed) -> Result<Replaced, PagesError> {
        let (frozen, cache) = (&mut self.frozen, &mut self.cache);
        let (files, replaced) = listed.after(&self.told, || {
            let frozen = mem::take(frozen);
            cache.forget(|id| frozen.get(id).is_some());
            frozen
        })?;
        self.told = Told::default();
        self.disk = OnDisk::Same;
        self.files = files;
        Ok(replaced)
    }

    /// The next merge of the overlays: into a new base once they hold
    /// half as many pages as it, else the newest few of about one size
    /// into one overlay, so that there are few of them and each page is
    /// rewritten a few times. `None` while none is due, in a copy, in a fork
    /// before its first checkpoint, whose files no list names yet, or
    /// while the newest checkpoint is staged. While it is being
    /// [filled](Self::fill), only many overlays are merged, into one.
    ///
    /// Several may be under way, each of other overlays: what one that is
    /// neither installed nor dropped is of waits for it.
    pub fn merging(&mut self) -> Option<Merging> {
        let (into, run) = match self.due()? {
            Plan::Fold(count) => (Into::Base(self.files.base.clone()), 0..count),
            Plan::Squash(run) => (Into::Overlay, run),
        };
        let number = self.take_number();
        let merged = self.files.overlays.get(run).unwrap_or_default();
        let place = (self.dir.clone(), number);
        Some(Merging::new(place, into, self.claims.claim(merged)))
    }

    /// How far merges are behind what comes, in thousandths: none while they
    /// keep up, and a thousand once whoever writes the space had better wait for
    /// them, for the files it reads a page from are many, or take several times
    /// the space's size on the disk.
    #[must_use]
    pub fn strain(&self) -> u32 {
        let (base, overlays) = (&self.files.base, &self.files.overlays);
        let base = base.as_ref().map_or(0, |base| base.file.count());
        let pages = overlays.iter().map(|overlay| overlay.file.count());
        merge::strain(base, (overlays.len(), pages.fold(0, u64::saturating_add)))
    }

    /// What is to be merged now.
    fn due(&self) -> Option<Plan> {
        if self.seq() == 0 || self.files.prior.is_some() {
            return None;
        }
        let loads = self.claims.loads(&self.files.overlays);
        match self.standing {
            Standing::Copy => None,
            Standing::Filling => merge::plan_filling(&loads),
            Standing::Own => {
                let base = self.files.base.as_ref();
                merge::plan(base.map_or(0, |base| base.file.count()), &loads)
            }
        }
    }

    /// The list that puts what `merged` wrote in the place of the files it
    /// merged.
    fn merged(&self, merged: Merged) -> Result<Listing, PagesError> {
        let (made, place, run) = merged.into_parts();
        // A checkpoint staged since the merge began keeps the one before it.
        let mut files = self.files.clone();
        let start = run.start_in(&files.overlays).ok_or(PagesError::Stale)?;
        let held = start..start.saturating_add(run.len());
        let mut replaced = None;
        match made {
            // A fold of the overlays from the oldest is of the base
            // they are over: a base folded since took them away.
            Made::Base(base) => {
                if start != 0 {
                    return Err(PagesError::Stale);
                }
                replaced = files.base.replace(base);
                drop(files.overlays.drain(held));
            }
            Made::Overlay(overlay) => {
                drop(files.overlays.splice(held, [overlay]));
            }
        }
        let replaced = replaced.map(|base| base_name(base.number));
        self.listing(files, Cause::Merged(Merger::new(run, replaced, place)))
    }

    const fn take_number(&mut self) -> u64 {
        let number = self.next;
        self.next = number.saturating_add(1);
        number
    }
}

/// What `CURRENT` says.
#[derive(Debug, Default)]
struct CurrentFiles {
    checkpoint: Checkpoint,
    base: Option<u64>,
    overlays: Vec<u64>,
    /// The meta of the checkpoint before, while the newest is staged.
    prior: Option<Vec<u8>>,
}

impl CurrentFiles {
    fn encode(&self) -> io::Result<Vec<u8>> {
        let overlays = u32::try_from(self.overlays.len()).map_err(io::Error::other)?;
        CURRENT_FORMAT.write(Vec::new(), |out| {
            out.write_all(&self.checkpoint.seq().to_le_bytes())?;
            out.write_all(&self.base.unwrap_or(0).to_le_bytes())?;
            out.write_all(&overlays.to_le_bytes())?;
            for number in &self.overlays {
                out.write_all(&number.to_le_bytes())?;
            }
            put_bytes(out, self.checkpoint.meta())?;
            match &self.prior {
                None => out.write_all(&[UNSTAGED]),
                Some(prior) => {
                    out.write_all(&[STAGED])?;
                    put_bytes(out, prior)
                }
            }
        })
    }

    fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = CURRENT_FORMAT.read(bytes)?;
        let seq = reader.read()?;
        let base = Some(reader.read::<u64>()?).filter(|number| *number != 0);
        let count: u32 = reader.read()?;
        let overlays = (0..count)
            .map(|_| reader.read::<u64>())
            .collect::<Result<Vec<_>, _>>()?;
        let meta = reader.bytes()?.to_vec();
        let prior = match reader.read::<u8>()? {
            UNSTAGED => None,
            STAGED => Some(reader.bytes()?.to_vec()),
            _ => return Err(DecodeError::Invalid),
        };
        reader.finish()?;
        Ok(Self {
            checkpoint: Checkpoint::new(seq, meta),
            base,
            overlays,
            prior,
        })
    }

    /// The highest file number it names: 0 when none.
    fn last_number(&self) -> u64 {
        self.overlays
            .iter()
            .copied()
            .chain(self.base)
            .max()
            .unwrap_or(0)
    }

    /// The names of the files it names.
    fn names(&self) -> impl Iterator<Item = String> + '_ {
        self.base
            .map(base_name)
            .into_iter()
            .chain(self.overlays.iter().map(|number| overlay_name(*number)))
    }
}

fn base_name(number: u64) -> String {
    format!("{number}.base")
}

fn overlay_name(number: u64) -> String {
    format!("{number}.overlay")
}

/// Removes every file in `dir` that `listed` does not name, but `CURRENT`.
fn remove_unlisted(dir: &Path, listed: &CurrentFiles) -> io::Result<()> {
    let kept: Vec<String> = listed.names().chain([CURRENT.to_owned()]).collect();
    let mut removed = false;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let named = kept.iter().any(|kept| name.as_os_str() == kept.as_str());
        if !named && !entry.file_type()?.is_dir() {
            disk::remove_apart(&entry.path())?;
            removed = true;
        }
    }
    if removed {
        disk::sync_dir(dir)?;
    }
    Ok(())
}
