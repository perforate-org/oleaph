//! The page space: the newest checkpoint's files, the pages being
//! written to the next one, and the pages changed since.
//!
//! The directory holds the files `<n>.base` and `<n>.overlay`, numbered
//! in the order they were made, and `CURRENT`, which names the newest
//! checkpoint's files:
//!
//! ```text
//! "OLPC" framed: seq u64 | base u64 (0 for none) | overlays u32 | overlay u64 * overlays | meta bytes
//! ```
//!
//! `CURRENT` is replaced whole, durably, after the files it names are, so
//! a crash leaves the old checkpoint or the new one. Files it does not
//! name are what a crash cut short, or what a merge replaced: opening the
//! space removes them.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oleaph_codec::{DecodeError, Format, put_bytes};
use oleaph_wal::disk;

use crate::cache::{Cache, DEFAULT_PAGES};
use crate::layer::{Base, Overlay};
use crate::page::{Bytes, ZEROS};
use crate::{PageId, PagesError};

/// The name of the file that names the checkpoint's files.
const CURRENT: &str = "CURRENT";
const CURRENT_FORMAT: Format = Format::new(*b"OLPC", 1);
/// What the temporary files of a write start with.
const TEMPORARY: &str = ".tmp-";
/// How many overlays [`Pages::merging`] lets pile up before it folds them
/// into a new base.
const MERGE_AT: usize = 8;

/// Pages changed in memory since the last freeze, by number.
type Delta = BTreeMap<PageId, Box<Bytes>>;

/// Page `id` as `base` and `overlays` over it hold it.
fn read_files<'a>(
    base: Option<&Arc<Numbered<Base>>>,
    overlays: &[Arc<Numbered<Overlay>>],
    id: PageId,
) -> Result<Cow<'a, Bytes>, PagesError> {
    for overlay in overlays.iter().rev() {
        if let Some(page) = overlay.file.read(id)? {
            return Ok(Cow::Owned(page));
        }
    }
    match base {
        Some(base) => Ok(base
            .file
            .read(id)?
            .map_or(Cow::Borrowed(&ZEROS), Cow::Owned)),
        None => Ok(Cow::Borrowed(&ZEROS)),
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
    pub fn read(&self, id: PageId) -> Result<Cow<'static, Bytes>, PagesError> {
        read_files(self.base.as_ref(), &self.overlays, id)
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
    base: Option<Arc<Numbered<Base>>>,
    /// Oldest first.
    overlays: Vec<Arc<Numbered<Overlay>>>,
    /// The pages being written to an overlay, with its number.
    frozen: Option<(u64, Arc<Delta>)>,
    delta: Delta,
    checkpoint: Checkpoint,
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
            base,
            overlays,
            frozen: None,
            delta: Delta::new(),
            next: listed.last_number().saturating_add(1),
            checkpoint: listed.checkpoint,
            cache: Cache::new(DEFAULT_PAGES),
        })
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
    pub fn read(&self, id: PageId) -> Result<Cow<'_, Bytes>, PagesError> {
        if let Some(page) = self.delta.get(&id) {
            return Ok(Cow::Borrowed(page));
        }
        if let Some(page) = self.frozen.as_ref().and_then(|(_, frozen)| frozen.get(&id)) {
            return Ok(Cow::Borrowed(page));
        }
        if let Some(page) = self.cache.get(id) {
            return Ok(Cow::Owned(page));
        }
        let page = self.read_files(id)?;
        if let Cow::Owned(page) = &page {
            self.cache.put(id, page);
        }
        Ok(page)
    }

    /// Page `id` as the files of the newest checkpoint hold it.
    fn read_files(&self, id: PageId) -> Result<Cow<'_, Bytes>, PagesError> {
        read_files(self.base.as_ref(), &self.overlays, id)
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

    /// Page `id`, to change: the change is in memory until the next
    /// checkpoint is installed.
    ///
    /// # Errors
    ///
    /// When the page is not in memory yet and cannot be read.
    pub fn write(&mut self, id: PageId) -> Result<&mut Bytes, PagesError> {
        if !self.delta.contains_key(&id) {
            let page = Box::new(self.read(id)?.into_owned());
            let _new = self.delta.insert(id, page);
        }
        self.delta
            .get_mut(&id)
            .map(|page| &mut **page)
            .ok_or(PagesError::Stale)
    }

    /// One past the highest page written: 0 when none was.
    #[must_use]
    pub fn end(&self) -> u64 {
        let last = |delta: &Delta| {
            delta
                .last_key_value()
                .map_or(0, |(page, _)| page.get().saturating_add(1))
        };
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
        delta.extend(self.delta.iter().map(|(id, page)| (*id, page.clone())));
        Ok(Self {
            dir,
            base,
            overlays,
            frozen: None,
            delta,
            checkpoint: Checkpoint::default(),
            next: self.next,
            cache: Cache::new(DEFAULT_PAGES),
        })
    }

    /// Sets the pages changed since the last freeze aside, to be written
    /// as the next checkpoint with `meta`, while writes go on. `None`
    /// while the last one frozen is not installed yet.
    pub fn freeze(&mut self, meta: Vec<u8>) -> Option<Freezing> {
        if self.frozen.is_some() {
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
        if self.frozen.as_ref().map(|(number, _)| *number) != Some(written.overlay.number) {
            return Err(PagesError::Stale);
        }
        let mut overlays = self.overlays.clone();
        overlays.push(written.overlay);
        self.list(self.base.as_ref(), &overlays, &written.checkpoint)?;
        self.overlays = overlays;
        if let Some((_, pages)) = self.frozen.take() {
            self.cache.forget(pages.keys().copied());
        }
        self.checkpoint = written.checkpoint;
        Ok(())
    }

    /// A merge of the base and the overlays into a new base, once enough
    /// overlays piled up: `None` before, and in a fork before its first
    /// checkpoint, whose files no list names yet.
    pub fn merging(&mut self) -> Option<Merging> {
        if self.overlays.len() < MERGE_AT || self.checkpoint.seq == 0 {
            return None;
        }
        let number = self.take_number();
        Some(Merging {
            dir: self.dir.clone(),
            number,
            base: self.base.clone(),
            overlays: self.overlays.clone(),
        })
    }

    /// Replaces the base and the overlays `merged` folded with its new
    /// base, durably, and removes their files.
    ///
    /// # Errors
    ///
    /// [`PagesError::Stale`] when the base changed since the merge began,
    /// or when the files cannot be listed or removed.
    pub fn install_merge(&mut self, merged: Merged) -> Result<(), PagesError> {
        let current = self.base.as_ref().map(|base| base.number);
        let folded = merged.folded.len();
        let still = self.overlays.get(..folded).is_some_and(|ours| {
            ours.iter()
                .map(|overlay| overlay.number)
                .eq(merged.folded.iter().copied())
        });
        if current != merged.replaced || !still {
            return Err(PagesError::Stale);
        }
        let overlays = self.overlays.get(folded..).unwrap_or_default().to_vec();
        self.list(Some(&merged.base), &overlays, &self.checkpoint)?;
        let old_base = self.base.replace(merged.base);
        self.overlays = overlays;
        let old = old_base
            .map(|base| base_name(base.number))
            .into_iter()
            .chain(merged.folded.iter().map(|number| overlay_name(*number)));
        for name in old {
            disk::remove_file(&self.dir.join(name))?;
        }
        disk::sync_dir(&self.dir)?;
        Ok(())
    }

    const fn take_number(&mut self) -> u64 {
        let number = self.next;
        self.next = number.saturating_add(1);
        number
    }

    /// Writes `CURRENT` to name `base`, `overlays` and `checkpoint`.
    fn list(
        &self,
        base: Option<&Arc<Numbered<Base>>>,
        overlays: &[Arc<Numbered<Overlay>>],
        checkpoint: &Checkpoint,
    ) -> Result<(), PagesError> {
        let listed = Listed {
            checkpoint: checkpoint.clone(),
            base: base.map(|base| base.number),
            overlays: overlays.iter().map(|overlay| overlay.number).collect(),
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
        let changed = self.pages.iter().map(|(page, bytes)| (*page, &**bytes));
        disk::replace(&self.dir, &path, TEMPORARY, |file| {
            Overlay::write(file, changed)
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

/// A base and overlays to fold into a new base.
#[derive(Debug)]
#[must_use = "a merge does nothing until it is written and installed"]
pub struct Merging {
    dir: PathBuf,
    number: u64,
    base: Option<Arc<Numbered<Base>>>,
    overlays: Vec<Arc<Numbered<Overlay>>>,
}

impl Merging {
    /// Writes the new base, durably: on any thread, while the space goes
    /// on.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written.
    pub fn write(self) -> Result<Merged, PagesError> {
        let base_end = self.base.as_ref().map_or(0, |base| base.file.count());
        let count = self
            .overlays
            .iter()
            .map(|overlay| overlay.file.end())
            .fold(base_end, u64::max);
        let page = |id: PageId| self.page(id);
        let path = self.dir.join(base_name(self.number));
        disk::replace(&self.dir, &path, TEMPORARY, |file| {
            Base::write(file, count, page).map_err(|error| match error {
                PagesError::Io(error) => error,
                // Carried through the file system's error, and back.
                other @ (PagesError::Current(_)
                | PagesError::Header { .. }
                | PagesError::Damaged { .. }
                | PagesError::Stale
                | PagesError::Taken) => io::Error::other(other),
            })
        })
        .map_err(|error| {
            error
                .downcast::<PagesError>()
                .unwrap_or_else(PagesError::Io)
        })?;
        let file = Base::open(&path)?;
        Ok(Merged {
            base: Arc::new(Numbered {
                number: self.number,
                file,
            }),
            replaced: self.base.as_ref().map(|base| base.number),
            folded: self.overlays.iter().map(|overlay| overlay.number).collect(),
        })
    }

    /// Page `id` as the base and overlays it folds hold it.
    fn page(&self, id: PageId) -> Result<Bytes, PagesError> {
        for overlay in self.overlays.iter().rev() {
            if let Some(page) = overlay.file.read(id)? {
                return Ok(page);
            }
        }
        let in_base = match &self.base {
            Some(base) => base.file.read(id)?,
            None => None,
        };
        Ok(in_base.unwrap_or(ZEROS))
    }
}

/// A new base written, to be installed.
#[derive(Debug)]
#[must_use = "a merge counts only once it is installed"]
pub struct Merged {
    base: Arc<Numbered<Base>>,
    /// The base it replaces.
    replaced: Option<u64>,
    /// The overlays it folded, oldest first.
    folded: Vec<u64>,
}

/// What `CURRENT` says.
#[derive(Debug, Default)]
struct Listed {
    checkpoint: Checkpoint,
    base: Option<u64>,
    overlays: Vec<u64>,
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
            put_bytes(out, &self.checkpoint.meta)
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
        reader.finish()?;
        Ok(Self {
            checkpoint: Checkpoint { seq, meta },
            base,
            overlays,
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
            disk::remove_file(&entry.path())?;
            removed = true;
        }
    }
    if removed {
        disk::sync_dir(dir)?;
    }
    Ok(())
}
