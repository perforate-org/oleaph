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
//! A checkpoint [staged](Pages::stage) rather than installed keeps the one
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

/// Whether a space is the one its directory is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// It is: it takes its checkpoints there.
    Own,
    /// It is a copy, and takes none.
    Copy,
}

/// Page `id` as `base` and `overlays` over it hold it: `None` when neither
/// does.
fn read_files(
    base: Option<&Arc<Numbered<Base>>>,
    overlays: &[Arc<Numbered<Overlay>>],
    id: PageId,
) -> Result<Option<Arc<Bytes>>, PagesError> {
    for overlay in overlays.iter().rev() {
        if let Some(page) = overlay.file.read(id)? {
            return Ok(Some(Arc::new(page)));
        }
    }
    match base {
        Some(base) => Ok(base.file.read(id)?.map(Arc::new)),
        None => Ok(None),
    }
}

/// A checkpoint's pages, held open: see [`Pages::pinned`].
#[derive(Debug, Clone)]
pub struct Pinned {
    base: Option<Arc<Numbered<Base>>>,
    overlays: Vec<Arc<Numbered<Overlay>>>,
    checkpoint: Checkpoint,
}

impl Pinned {
    /// The checkpoint they are.
    #[must_use]
    pub const fn checkpoint(&self) -> &Checkpoint {
        &self.checkpoint
    }

    /// Page `id` as the checkpoint holds it: zeros when it never wrote it.
    ///
    /// # Errors
    ///
    /// When a file cannot be read, or the page in it is damaged.
    pub fn read(&self, id: PageId) -> Result<Page<'static>, PagesError> {
        let page = read_files(self.base.as_ref(), &self.overlays, id)?;
        Ok(page.map_or_else(|| Page::lent(&ZEROS), Page::shared))
    }
}

/// A file of the space with its number.
#[derive(Debug)]
struct Numbered<T> {
    number: u64,
    file: T,
}

/// A checkpoint: the space as it was frozen, with its owner's bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Checkpoint {
    seq: u64,
    meta: Vec<u8>,
}

impl Checkpoint {
    /// How many checkpoints were installed before it and it: 0 for an
    /// empty space that was never checkpointed.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    /// The owner's bytes, as they were given to [`Pages::freeze`].
    #[must_use]
    pub fn meta(&self) -> &[u8] {
        &self.meta
    }
}

/// A page space; see the crate's documentation.
#[derive(Debug)]
pub struct Pages {
    dir: PathBuf,
    standing: Standing,
    base: Option<Arc<Numbered<Base>>>,
    /// Oldest first.
    overlays: Vec<Arc<Numbered<Overlay>>>,
    /// The pages being written to an overlay, with its number.
    frozen: Option<(u64, Arc<Delta>)>,
    delta: Delta,
    checkpoint: Checkpoint,
    /// The meta of the checkpoint before, while the newest is staged.
    prior: Option<Vec<u8>>,
    /// The number the next file takes.
    next: u64,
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
            Ok(bytes) => Listed::decode(&bytes).map_err(PagesError::Current)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Listed::default(),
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
            base,
            overlays,
            frozen: None,
            delta: Delta::default(),
            next: listed.last_number().saturating_add(1),
            checkpoint: listed.checkpoint,
            prior: listed.prior,
            cache: Cache::new(DEFAULT_PAGES),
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
        let held = pages.checkpoint.seq;
        if held == seq {
            pages.settle()?;
            return Ok(pages);
        }
        let back = held.checked_sub(1) == Some(seq);
        let (true, Some(meta), Some(last)) = (back, pages.prior.take(), pages.overlays.pop())
        else {
            return Err(PagesError::Unmatched { held, wanted: seq });
        };
        let checkpoint = Checkpoint { seq, meta };
        pages.list(pages.base.as_ref(), &pages.overlays, &checkpoint, None)?;
        pages.checkpoint = checkpoint;
        disk::remove_apart(&dir.join(overlay_name(last.number)))?;
        disk::sync_dir(dir)?;
        Ok(pages)
    }

    /// Whether `dir` holds a checkpoint of a space: its list of files is
    /// written last, once the checkpoint is whole. It opens nothing, so
    /// it clears nothing that a space still writes there.
    #[must_use]
    pub fn is_checkpointed_at(dir: &Path) -> bool {
        dir.join(CURRENT).is_file()
    }

    /// The newest checkpoint installed: what the space opens at.
    #[must_use]
    pub const fn checkpoint(&self) -> &Checkpoint {
        &self.checkpoint
    }

    /// How many checkpoints were installed: the newest's
    /// [`Checkpoint::seq`], 0 before the first.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.checkpoint.seq
    }

    /// The owner's bytes of the newest checkpoint, as they were given to
    /// [`Pages::freeze`]: `None` for a space never checkpointed.
    #[must_use]
    pub fn checkpointed(&self) -> Option<&[u8]> {
        (self.checkpoint.seq > 0).then_some(self.checkpoint.meta.as_slice())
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
        if let Some(page) = self.frozen.as_ref().and_then(|(_, frozen)| frozen.get(&id)) {
            return Ok(Page::lent(page));
        }
        if let Some(page) = self.cache.get(id) {
            return Ok(Page::shared(page));
        }
        let Some(page) = read_files(self.base.as_ref(), &self.overlays, id)? else {
            return Ok(Page::lent(&ZEROS));
        };
        self.cache.put(id, &page);
        Ok(Page::shared(page))
    }

    /// The newest checkpoint's pages, to read as they are while the space
    /// goes on changing: what a snapshot of the owner sends. They stay
    /// readable after a merge removes their files, as long as it is held.
    #[must_use]
    pub fn pinned(&self) -> Pinned {
        Pinned {
            base: self.base.clone(),
            overlays: self.overlays.clone(),
            checkpoint: self.checkpoint.clone(),
        }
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
        let frozen = self.frozen.as_ref().map_or(0, |(_, frozen)| last(frozen));
        let overlays = self.overlays.iter().map(|overlay| overlay.file.end());
        let base = self.base.as_ref().map_or(0, |base| base.file.count());
        overlays
            .chain([last(&self.delta), frozen, base])
            .max()
            .unwrap_or(0)
    }

    /// A space in `into`'s directory that reads as this one does now, and
    /// goes on apart from it: its checkpoint's files are linked there, not
    /// copied, and its pages changed since, frozen or not, are copied in
    /// memory. `into` is a space never checkpointed; what it holds in
    /// memory is dropped.
    ///
    /// The fork names none of the files until its first checkpoint is
    /// installed: until then it has no checkpoint of its own, and a crash
    /// leaves `into`'s directory as empty as it was.
    ///
    /// # Errors
    ///
    /// [`PagesError::Taken`] when `into` was checkpointed; or when a file
    /// cannot be linked or opened.
    pub fn fork(&self, into: Self) -> Result<Self, PagesError> {
        if into.checkpoint.seq != 0 || into.base.is_some() || !into.overlays.is_empty() {
            return Err(PagesError::Taken);
        }
        let dir = into.dir;
        let base = self
            .base
            .as_ref()
            .map(|base| -> Result<_, PagesError> {
                let name = base_name(base.number);
                disk::link(&self.dir.join(&name), &dir.join(&name))?;
                let file = Base::open(&dir.join(&name))?;
                Ok(Arc::new(Numbered {
                    number: base.number,
                    file,
                }))
            })
            .transpose()?;
        let overlays = self
            .overlays
            .iter()
            .map(|overlay| -> Result<_, PagesError> {
                let name = overlay_name(overlay.number);
                disk::link(&self.dir.join(&name), &dir.join(&name))?;
                let file = Overlay::open(&dir.join(&name))?;
                Ok(Arc::new(Numbered {
                    number: overlay.number,
                    file,
                }))
            })
            .collect::<Result<_, _>>()?;
        disk::sync_dir(&dir)?;
        let mut delta = self
            .frozen
            .as_ref()
            .map(|(_, frozen)| Delta::clone(frozen))
            .unwrap_or_default();
        delta.extend(self.delta.iter().map(|(id, page)| (id, page.clone())));
        Ok(Self {
            dir,
            standing: Standing::Own,
            base,
            overlays,
            frozen: None,
            delta,
            checkpoint: Checkpoint::default(),
            prior: None,
            next: self.next,
            cache: self.cache.empty(),
        })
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
            base: self.base.clone(),
            overlays: self.overlays.clone(),
            frozen: self.frozen.clone(),
            delta: self.delta.clone(),
            checkpoint: self.checkpoint.clone(),
            prior: self.prior.clone(),
            next: self.next,
            cache: self.cache.empty(),
        }
    }

    /// Reads as `copy` does, a [copy](Self::share) of it that went on apart,
    /// and lets go of what it changed itself since: the pages the copy
    /// changed are then its own, to be checkpointed.
    ///
    /// # Errors
    ///
    /// [`PagesError::Stale`] when a checkpoint of it was frozen, installed
    /// or merged since the copy was taken: it then stays as it is.
    pub fn take_over(&mut self, copy: Self) -> Result<(), PagesError> {
        if (copy.next, copy.checkpoint.seq) != (self.next, self.checkpoint.seq) {
            return Err(PagesError::Stale);
        }
        self.delta = copy.delta;
        Ok(())
    }

    /// Sets the pages changed since the last freeze aside, to be written
    /// as the next checkpoint with `meta`, while writes go on. `None` in a
    /// [copy](Pages::share), while the last one frozen is not installed yet, or the newest is
    /// staged and not settled.
    pub fn freeze(&mut self, meta: Vec<u8>) -> Option<Freezing> {
        if self.standing == Standing::Copy || self.frozen.is_some() || self.prior.is_some() {
            return None;
        }
        let number = self.take_number();
        let pages = Arc::new(mem::take(&mut self.delta));
        self.frozen = Some((number, Arc::clone(&pages)));
        Some(Freezing {
            dir: self.dir.clone(),
            number,
            pages,
            checkpoint: Checkpoint {
                seq: self.checkpoint.seq.saturating_add(1),
                meta,
            },
        })
    }

    /// Makes the overlay `written` the newest checkpoint, durably.
    ///
    /// # Errors
    ///
    /// [`PagesError::Stale`] when it is not the one last frozen, or when
    /// the list of files cannot be written.
    pub fn install(&mut self, written: Written) -> Result<(), PagesError> {
        self.put(written, None)
    }

    /// Makes the overlay `written` the newest checkpoint, durably, but
    /// keeps the one before it until [`Pages::settle`]: a crash before
    /// then opens at either, as [`Pages::open_at`] is told. No freeze or
    /// merge begins until it is settled.
    ///
    /// # Errors
    ///
    /// As [`Pages::install`].
    pub fn stage(&mut self, written: Written) -> Result<(), PagesError> {
        let prior = self.checkpoint.meta.clone();
        self.put(written, Some(prior))
    }

    /// Lets go of the checkpoint a [staged](Pages::stage) one keeps,
    /// durably: the newest is then the only one. Nothing when none is
    /// staged.
    ///
    /// # Errors
    ///
    /// When the list of files cannot be written.
    pub fn settle(&mut self) -> Result<(), PagesError> {
        if self.prior.is_some() {
            self.list(self.base.as_ref(), &self.overlays, &self.checkpoint, None)?;
            self.prior = None;
        }
        Ok(())
    }

    /// Lists `written` as the newest checkpoint, keeping `prior` as the
    /// meta of the one before it.
    fn put(&mut self, written: Written, prior: Option<Vec<u8>>) -> Result<(), PagesError> {
        let ours = self.frozen.as_ref().map(|(number, _)| *number) == Some(written.overlay.number);
        if !ours || self.prior.is_some() {
            return Err(PagesError::Stale);
        }
        let mut overlays = self.overlays.clone();
        overlays.push(written.overlay);
        self.list(
            self.base.as_ref(),
            &overlays,
            &written.checkpoint,
            prior.as_deref(),
        )?;
        self.overlays = overlays;
        if let Some((_, pages)) = self.frozen.take() {
            self.cache.forget(pages.iter().map(|(page, _)| page));
        }
        self.checkpoint = written.checkpoint;
        self.prior = prior;
        Ok(())
    }

    /// The next merge of the overlays: into a new base once they hold
    /// half as many pages as it, else the newest few of about one size
    /// into one overlay, so that there are few of them and each page is
    /// rewritten a few times. `None` while none is due, in a copy, in a fork
    /// before its first checkpoint, whose files no list names yet, or
    /// while the newest checkpoint is staged.
    pub fn merging(&mut self) -> Option<Merging> {
        if self.standing == Standing::Copy || self.checkpoint.seq == 0 || self.prior.is_some() {
            return None;
        }
        let base = self.base.as_ref().map_or(0, |base| base.file.count());
        let sizes: Vec<u64> = self
            .overlays
            .iter()
            .map(|overlay| overlay.file.count())
            .collect();
        let (into, from) = match merge::plan(base, &sizes)? {
            Plan::Fold => (Into::Base(self.base.clone()), 0),
            Plan::Squash(from) => (Into::Overlay, from),
        };
        let number = self.take_number();
        Some(Merging {
            dir: self.dir.clone(),
            number,
            into,
            overlays: self.overlays.get(from..).unwrap_or_default().to_vec(),
        })
    }

    /// Puts what `merged` wrote in the place of the files it merged,
    /// durably, and removes them.
    ///
    /// # Errors
    ///
    /// [`PagesError::Stale`] when the files it merged are no longer
    /// listed as they were, or when the files cannot be listed or
    /// removed.
    pub fn install_merge(&mut self, merged: Merged) -> Result<(), PagesError> {
        let numbers: Vec<u64> = self.overlays.iter().map(|overlay| overlay.number).collect();
        let start = numbers
            .windows(merged.folded.len().max(1))
            .position(|run| run == merged.folded.as_slice())
            .ok_or(PagesError::Stale)?;
        let end = start.saturating_add(merged.folded.len());
        let before = self.overlays.get(..start).unwrap_or_default();
        let after = self.overlays.get(end..).unwrap_or_default();
        let (base, overlays, replaced) = match merged.made {
            // A fold of the overlays from the oldest is of the base
            // they are over: a base folded since took them away.
            Made::Base(base) => {
                if start != 0 {
                    return Err(PagesError::Stale);
                }
                let replaced = self.base.as_ref().map(|held| held.number);
                (Some(base), after.to_vec(), replaced)
            }
            Made::Overlay(overlay) => {
                let overlays = [before, &[overlay], after].concat();
                (self.base.clone(), overlays, None)
            }
        };
        // A checkpoint staged since the merge began keeps the one before it.
        let prior = self.prior.as_deref();
        self.list(base.as_ref(), &overlays, &self.checkpoint, prior)?;
        self.base = base;
        self.overlays = overlays;
        let old = replaced
            .map(base_name)
            .into_iter()
            .chain(merged.folded.iter().map(|number| overlay_name(*number)));
        for name in old {
            disk::remove_apart(&self.dir.join(name))?;
        }
        disk::sync_dir(&self.dir)?;
        Ok(())
    }

    const fn take_number(&mut self) -> u64 {
        let number = self.next;
        self.next = number.saturating_add(1);
        number
    }

    /// Writes `CURRENT` to name `base`, `overlays` and `checkpoint`, and
    /// the meta of the checkpoint before it if it is staged.
    fn list(
        &self,
        base: Option<&Arc<Numbered<Base>>>,
        overlays: &[Arc<Numbered<Overlay>>],
        checkpoint: &Checkpoint,
        prior: Option<&[u8]>,
    ) -> Result<(), PagesError> {
        let listed = Listed {
            checkpoint: checkpoint.clone(),
            base: base.map(|base| base.number),
            overlays: overlays.iter().map(|overlay| overlay.number).collect(),
            prior: prior.map(<[u8]>::to_vec),
        };
        let bytes = listed.encode()?;
        let path = self.dir.join(CURRENT);
        disk::replace(&self.dir, &path, TEMPORARY, |file| {
            io::Write::write_all(file, &bytes)
        })?;
        Ok(())
    }
}

/// The pages a freeze set aside, to be written as an overlay.
#[derive(Debug)]
#[must_use = "the frozen pages are kept in memory until they are written and installed"]
pub struct Freezing {
    dir: PathBuf,
    number: u64,
    pages: Arc<Delta>,
    checkpoint: Checkpoint,
}

impl Freezing {
    /// Writes the overlay, durably: on any thread, while the space goes
    /// on.
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub fn write(self) -> Result<Written, PagesError> {
        let path = self.dir.join(overlay_name(self.number));
        let changed: Vec<(PageId, &Bytes)> = self
            .pages
            .iter()
            .map(|(page, bytes)| (page, &**bytes))
            .collect();
        write_file(&self.dir, &path, |file| {
            Overlay::write(file, changed.iter().copied())
        })?;
        let file = Overlay::open(&path)?;
        Ok(Written {
            overlay: Arc::new(Numbered {
                number: self.number,
                file,
            }),
            checkpoint: self.checkpoint,
        })
    }
}

/// An overlay written, to be installed.
#[derive(Debug)]
#[must_use = "an overlay counts only once it is installed"]
pub struct Written {
    overlay: Arc<Numbered<Overlay>>,
    checkpoint: Checkpoint,
}

/// Overlays to merge, with each other or with the base.
#[derive(Debug)]
#[must_use = "a merge does nothing until it is written and installed"]
pub struct Merging {
    dir: PathBuf,
    number: u64,
    into: Into,
    /// Oldest first.
    overlays: Vec<Arc<Numbered<Overlay>>>,
}

/// What a merge writes.
#[derive(Debug)]
enum Into {
    /// A new base, of this one and the overlays.
    Base(Option<Arc<Numbered<Base>>>),
    /// One overlay, of the overlays.
    Overlay,
}

impl Merging {
    /// Writes the new file, durably: on any thread, while the space goes
    /// on.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written.
    pub fn write(self) -> Result<Merged, PagesError> {
        let folded = self.overlays.iter().map(|overlay| overlay.number).collect();
        let made = match &self.into {
            Into::Base(base) => {
                let path = self.dir.join(base_name(self.number));
                let base_end = base.as_ref().map_or(0, |base| base.file.count());
                let count = self
                    .overlays
                    .iter()
                    .map(|overlay| overlay.file.end())
                    .fold(base_end, u64::max);
                let layers: Vec<&Overlay> =
                    self.overlays.iter().map(|overlay| &overlay.file).collect();
                let held = base.as_ref().map(|base| &base.file);
                write_file(&self.dir, &path, |file| {
                    Base::fold(file, count, held, &layers)
                })?;
                Made::Base(Arc::new(Numbered {
                    number: self.number,
                    file: Base::open(&path)?,
                }))
            }
            Into::Overlay => {
                let path = self.dir.join(overlay_name(self.number));
                let squashed: Vec<&Overlay> =
                    self.overlays.iter().map(|overlay| &overlay.file).collect();
                write_file(&self.dir, &path, |file| Overlay::squash(file, &squashed))?;
                Made::Overlay(Arc::new(Numbered {
                    number: self.number,
                    file: Overlay::open(&path)?,
                }))
            }
        };
        Ok(Merged { made, folded })
    }
}

/// A merge written, to be installed.
#[derive(Debug)]
#[must_use = "a merge counts only once it is installed"]
pub struct Merged {
    made: Made,
    /// The overlays it merged, oldest first.
    folded: Vec<u64>,
}

/// The file a merge wrote.
#[derive(Debug)]
enum Made {
    /// A new base, in the place of the base and the overlays it folded.
    Base(Arc<Numbered<Base>>),
    /// An overlay, in the place of those it merged.
    Overlay(Arc<Numbered<Overlay>>),
}

/// Writes the file at `path` in `dir` whole, durably, as `fill` writes it.
fn write_file(
    dir: &Path,
    path: &Path,
    fill: impl FnOnce(&mut disk::Sheet<'_>) -> Result<(), PagesError>,
) -> Result<(), PagesError> {
    disk::replace(dir, path, TEMPORARY, |file| {
        fill(file).map_err(|error| match error {
            PagesError::Io(error) => error,
            // Carried through the file system's error, and back.
            other @ (PagesError::Current(_)
            | PagesError::Header { .. }
            | PagesError::Damaged { .. }
            | PagesError::Stale
            | PagesError::Unmatched { .. }
            | PagesError::Taken) => io::Error::other(other),
        })
    })
    .map_err(|error| {
        error
            .downcast::<PagesError>()
            .unwrap_or_else(PagesError::Io)
    })
}

/// What `CURRENT` says.
#[derive(Debug, Default)]
struct Listed {
    checkpoint: Checkpoint,
    base: Option<u64>,
    overlays: Vec<u64>,
    /// The meta of the checkpoint before, while the newest is staged.
    prior: Option<Vec<u8>>,
}

impl Listed {
    fn encode(&self) -> io::Result<Vec<u8>> {
        let overlays = u32::try_from(self.overlays.len()).map_err(io::Error::other)?;
        CURRENT_FORMAT.write(Vec::new(), |out| {
            out.write_all(&self.checkpoint.seq.to_le_bytes())?;
            out.write_all(&self.base.unwrap_or(0).to_le_bytes())?;
            out.write_all(&overlays.to_le_bytes())?;
            for number in &self.overlays {
                out.write_all(&number.to_le_bytes())?;
            }
            put_bytes(out, &self.checkpoint.meta)?;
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
            checkpoint: Checkpoint { seq, meta },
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
fn remove_unlisted(dir: &Path, listed: &Listed) -> io::Result<()> {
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
