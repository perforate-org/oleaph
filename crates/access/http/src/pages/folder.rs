//! The pages a server keeps on disk, those asked for most ([`Room`]), so
//! that they outlast it, and more of them than memory has room for.
//!
//! Every page that is kept is written here as it is drawn: that takes far
//! less than drawing it did. One is a file, `<app>/<page>` by its [`Name`].
//! Nothing here is ever waited for to reach the disk, and what a crash leaves
//! of a file is told by its checksum. That a page is read here says no more
//! than that it was drawn once: it is checked before it is served, as every
//! page is.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use parking_lot::Mutex;

use super::address::Name;
use super::page::{Page, decode, encode};
use super::room::Room;

/// How long nobody asks for a page of an app that gives way first.
const IDLE: Duration = Duration::from_secs(24 * 3600);

/// What a file takes at least, and in steps of what.
const BLOCK: usize = 4096;

/// The file a page is written to, before it gets its name.
const NEW: &str = "new";

/// The files of pages, below one directory.
#[derive(Debug)]
pub(crate) struct Folder {
    dir: PathBuf,
    /// The files there are, as far as they were looked through. It is held
    /// for no longer than it takes to look something up.
    room: Mutex<Room<()>>,
    /// Held by who changes a file and then what `room` says of it. Files are
    /// slow: only threads that may block wait for it.
    changes: Mutex<()>,
}

impl Folder {
    /// What `dir` holds, `most` bytes at most. It is as if empty until
    /// [`Folder::look`].
    pub(super) fn new(dir: PathBuf, most: usize) -> Self {
        Self {
            dir,
            room: Mutex::new(Room::new(most, IDLE)),
            changes: Mutex::default(),
        }
    }

    /// Looks through the files that are there, app by app, the oldest first.
    /// It leaves alone what no server put there. It may block.
    pub(super) fn look(&self) {
        for app in names(&self.dir) {
            let _changes = self.changes.lock();
            let pages = dated(&self.dir.join(in_hex(app))).into_iter();
            let pages = pages.map(|(_, page, size)| (Name::new(app, page), size));
            pages.for_each(|(name, size)| self.met(&name, size));
            self.shrink();
        }
    }

    /// Notes that the file of the page `name`, `size` bytes long, is there, if
    /// it was not noted.
    fn met(&self, name: &Name, size: usize) {
        let mut room = self.room.lock();
        if room.peek(name).is_none() {
            room.put(name, (), taken(size));
        }
    }

    /// Whether the page `name` is there, now used once more.
    pub(super) fn find(&self, name: &Name) -> bool {
        self.room.lock().find(name).is_some()
    }

    /// The page `name`, if it is there and whole. It may block.
    pub(super) fn read(&self, name: &Name) -> Option<Page> {
        let read = fs::read(self.path(name)).ok();
        let page = read.and_then(|bytes| decode(&bytes, SystemTime::now()).ok());
        if page.is_none() {
            self.forget(name);
        }
        page
    }

    /// Keeps `page` as the page `name`; or, if it cannot be written, none:
    /// it is drawn again when it is asked for. It may block.
    pub(super) fn write(&self, name: &Name, page: &Page) {
        let _changes = self.changes.lock();
        match self.written(name, page) {
            Ok(size) => {
                self.room.lock().put(name, (), taken(size));
                self.shrink();
            }
            Err(_unwritten) => self.remove(name),
        }
    }

    /// Keeps the page `name` no more. It may block.
    pub(super) fn forget(&self, name: &Name) {
        let _changes = self.changes.lock();
        self.remove(name);
    }

    /// Writes the file of the page `name`: how long it is.
    fn written(&self, name: &Name, page: &Page) -> io::Result<usize> {
        let bytes = encode(page, SystemTime::now())?;
        let path = self.path(name);
        if let Some(app) = path.parent() {
            fs::create_dir_all(app)?;
        }
        let new = self.dir.join(NEW);
        fs::write(&new, &bytes)?;
        fs::rename(&new, &path)?;
        Ok(bytes.len())
    }

    /// Removes the files there is no room for.
    fn shrink(&self) {
        let gone = self.room.lock().shrink();
        for name in gone {
            self.remove(&name);
        }
    }

    fn remove(&self, name: &Name) {
        self.room.lock().take(name);
        // One that is not there needs no removing, and one that stays is
        // found by the next server.
        let _gone = fs::remove_file(self.path(name));
    }

    fn path(&self, name: &Name) -> PathBuf {
        self.dir.join(in_hex(name.app())).join(in_hex(name.page()))
    }
}

/// What a file of `size` bytes takes.
fn taken(size: usize) -> usize {
    size.max(1)
        .checked_next_multiple_of(BLOCK)
        .unwrap_or(usize::MAX)
}

/// How a part of a [`Name`] names a file.
fn in_hex(part: u128) -> String {
    format!("{part:032x}")
}

/// The part of a [`Name`] that the file called `name` has, if it does.
fn of_hex(name: &str) -> Option<u128> {
    let part = u128::from_str_radix(name, 16).ok()?;
    (in_hex(part) == name).then_some(part)
}

/// The parts of [`Name`]s that files in `dir` have.
fn names(dir: &Path) -> Vec<u128> {
    dated(dir).into_iter().map(|(_, name, _)| name).collect()
}

/// The files in `dir` named by a part of a [`Name`]: when each was written,
/// the oldest first, and how long it is.
fn dated(dir: &Path) -> Vec<(SystemTime, u128, usize)> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut dated: Vec<_> = entries
        .filter_map(|entry| {
            let name = of_hex(entry.file_name().to_str()?)?;
            let of = entry.metadata().ok()?;
            let size = usize::try_from(of.len()).ok()?;
            Some((of.modified().ok()?, name, size))
        })
        .collect();
    dated.sort_unstable();
    dated
}

#[cfg(test)]
impl Folder {
    /// How many bytes its files take, as far as it knows.
    pub(super) fn size(&self) -> usize {
        self.room.lock().size()
    }
}
