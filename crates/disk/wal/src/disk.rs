//! The file system operations that make data durable, in one place.
//!
//! The log's segments and every file a store replaces whole (snapshots,
//! the BFT states) go through these, so that what survives a power loss
//! is decided by one set of rules.
//!
//! A write is durable once its file is synced. A file or directory that
//! was created, renamed or removed is durable once its directory is
//! synced. [`create_dir_all`] and [`replace`] do both before they
//! return.
//!
//! With the `power-loss` feature, every operation is also recorded for
//! the directories [`power_loss::watch`] names, and [`power_loss::lose`]
//! throws away what was not durable yet, as a power loss would: the
//! simulator's crashes use it. In those directories the record alone
//! decides what is durable, so syncs are recorded but not made: a
//! simulation that synced for real would spend most of its time waiting
//! on the disk.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use self::apart::{Apart, Closing};
use crate::at::At as _;

pub(crate) mod apart;
mod pile;
#[cfg(feature = "power-loss")]
pub mod power_loss;
mod room;
mod scratch;
mod sheet;

pub use self::pile::{Pile, Piled};
pub use self::room::Room;
pub use self::scratch::Scratch;
pub use self::sheet::{GoesOn, Sheet};

/// What a store does to a file, recorded when the `power-loss` feature
/// is on and a watched directory holds the file.
#[cfg(feature = "power-loss")]
use power_loss::note;

/// Does nothing: nothing is recorded without the `power-loss` feature.
#[cfg(not(feature = "power-loss"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the same signature as the recording note of the power-loss feature"
)]
const fn note(_event: Event<'_>) -> io::Result<()> {
    Ok(())
}

/// Whether syncs at a path are only recorded.
#[cfg(feature = "power-loss")]
use power_loss::watches;

/// Syncs are always made without the `power-loss` feature.
#[cfg(not(feature = "power-loss"))]
const fn watches(_path: &Path) -> bool {
    false
}

/// How much of a file a sync makes durable.
#[derive(Debug, Clone, Copy)]
enum Reach {
    /// Its data, and its metadata as far as reading the data back needs.
    Data,
    /// Its data and all its metadata.
    All,
}

/// Syncs `file`, which is at `path`, as far as `reach` says, unless the
/// power-loss record decides what is durable there.
fn sync(file: &File, path: &Path, reach: Reach) -> io::Result<()> {
    if watches(path) {
        return Ok(());
    }
    match reach {
        Reach::Data => file.sync_data(),
        Reach::All => file.sync_all(),
    }
}

/// One operation on a file or a directory.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(
    not(feature = "power-loss"),
    expect(dead_code, reason = "read only by the power-loss feature's recorder")
)]
enum Event<'path> {
    /// A file was created, empty.
    CreatedFile(&'path Path),
    /// A directory was created, empty.
    CreatedDir(&'path Path),
    /// A file was opened that existed already: what it holds counts as
    /// durable.
    Opened(&'path Path),
    /// A file was synced while `len` bytes long.
    Synced(&'path Path, u64),
    /// A directory was synced.
    SyncedDir(&'path Path),
    /// A file was linked, or copied, to a new path: what it holds, durable
    /// at the first, is at the second.
    Linked(&'path Path, &'path Path),
    /// A file is about to be removed.
    Removing(&'path Path),
    /// A file, or a directory, is about to be renamed over `to`, in the
    /// same directory.
    Renaming(&'path Path, &'path Path),
    /// A directory is about to be removed, with all it holds.
    RemovingDir(&'path Path),
}

/// Flushes a directory's entries, so that files created, renamed or removed
/// in it survive a crash. Windows has no call for that: its file system
/// keeps a journal of them.
///
/// # Errors
///
/// When the directory cannot be opened or synced.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    if cfg!(not(windows)) {
        sync(&File::open(dir)?, dir, Reach::All)?;
    }
    note(Event::SyncedDir(dir))
}

/// Creates `dir` and every missing directory above it, each one durable
/// in its parent before the next is made inside it.
///
/// # Errors
///
/// When a directory cannot be created, or its parent cannot be synced.
pub fn create_dir_all(dir: &Path) -> io::Result<()> {
    let missing: Vec<&Path> = dir.ancestors().take_while(|at| !at.exists()).collect();
    for created in missing.into_iter().rev() {
        // One level at a time; another thread may have made it since.
        fs::create_dir_all(created)?;
        note(Event::CreatedDir(created))?;
        sync_dir(parent(created))?;
    }
    Ok(())
}

/// Removes the file at `path`. Its removal is durable once its directory
/// is synced. It does not wait for the file system to free what was in it.
///
/// # Errors
///
/// When the file cannot be removed, or is not there.
pub fn remove_file(path: &Path) -> io::Result<()> {
    let last = unlink(path, || File::open(path))?;
    if let Some(last) = last {
        Closing::Whole(last).hand_over();
    }
    Ok(())
}

/// Removes the file at `path`, as [`remove_file`] does: one that whoever has
/// it open has as an [`Apart`].
///
/// # Errors
///
/// As [`remove_file`].
pub fn remove_apart(path: &Path) -> io::Result<()> {
    unlink(path, || Apart::open(path)).map(drop)
}

/// Removes the file at `path`, which `open` opens, and gives that: its space
/// is free once nobody has it open, and this is the last to, if all others
/// are done with it.
fn unlink<T>(path: &Path, open: impl FnOnce() -> io::Result<T>) -> io::Result<Option<T>> {
    note(Event::Removing(path))?;
    // Windows keeps the name of a file that is open.
    let last = cfg!(unix).then(open).and_then(Result::ok);
    fs::remove_file(path)?;
    Ok(last)
}

/// Creates the file at `path`, which must not exist, with what `write`
/// writes, and gives it to read. It is never written again. It is durable
/// once its directory is synced.
///
/// # Errors
///
/// When the file is there, or cannot be written or synced, or when `write`
/// fails.
pub fn create<F>(path: &Path, write: F) -> io::Result<File>
where
    F: FnOnce(&mut Sheet<'_>) -> io::Result<()>,
{
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)?;
    note(Event::CreatedFile(path))?;
    write(&mut Sheet::new(&mut file, path, &|| Ok(())))?;
    sync(&file, path, Reach::All)?;
    note(Event::Synced(path, file.metadata()?.len()))?;
    Ok(file)
}

/// Links the file at `from`, durable and never written again, to `to`.
///
/// `to` is a path not taken, in another directory or the same one. Where
/// the file system cannot link it there, it copies the file and syncs the
/// copy. The new entry is durable once its directory is synced.
///
/// # Errors
///
/// When the file can be neither linked nor copied.
pub fn link(from: &Path, to: &Path) -> io::Result<()> {
    if fs::hard_link(from, to).is_err() {
        let _bytes: u64 = fs::copy(from, to)?;
        sync(&File::open(to)?, to, Reach::All)?;
    }
    note(Event::Linked(from, to))
}

/// Renames the file or directory at `from` to `to`, in the same
/// directory. The rename is durable once that directory is synced.
///
/// # Errors
///
/// When it cannot be renamed.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    note(Event::Renaming(from, to))?;
    fs::rename(from, to)
}

/// Moves the directory at `from` to `to`, a path not taken, whose files, never
/// written again, may be open meanwhile. The move is durable once the
/// directories of both are synced.
///
/// # Errors
///
/// When it cannot be moved.
pub fn move_dir(from: &Path, to: &Path) -> io::Result<()> {
    if cfg!(windows) {
        relink_dir(from, to)
    } else {
        rename(from, to)
    }
}

/// As [`move_dir`], where a directory that holds a file that is open cannot be
/// renamed, as on Windows: one with links to the same files, which nobody opened by
/// those, can. So `to` is there whole or not at all, and `from` goes after.
fn relink_dir(from: &Path, to: &Path) -> io::Result<()> {
    let mut links = to.as_os_str().to_owned();
    links.push(".links");
    let links = PathBuf::from(links);
    // What a crash left of another try.
    if links.exists() {
        remove_dir_all(&links)?;
    }
    link_dir(from, &links)?;
    rename(&links, to)?;
    remove_dir_all(from)
}

/// Makes `to`, with links to all that `from` holds.
fn link_dir(from: &Path, to: &Path) -> io::Result<()> {
    create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            link_dir(&entry.path(), &to)?;
        } else {
            link(&entry.path(), &to)?;
        }
    }
    sync_dir(to)
}

/// Removes the directory `dir` and all it holds. Its removal is durable
/// once its parent is synced.
///
/// # Errors
///
/// When it cannot be removed, or is not there.
pub fn remove_dir_all(dir: &Path) -> io::Result<()> {
    note(Event::RemovingDir(dir))?;
    fs::remove_dir_all(dir)
}

/// Removes the directory `dir` and all it holds, if it is there: see
/// [`remove_dir_all`].
///
/// # Errors
///
/// When it is there and cannot be removed.
pub fn clear_dir(dir: &Path) -> io::Result<()> {
    match remove_dir_all(dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        Ok(()) | Err(_) => Ok(()),
    }
}

/// Replaces the file at `path`, in `dir`, durably, with what `write`
/// writes: [`place`], then `dir` synced.
///
/// # Errors
///
/// As [`place`], and when `dir` cannot be synced.
pub fn replace<F>(dir: &Path, path: &Path, prefix: &str, write: F) -> io::Result<()>
where
    F: FnOnce(&mut Sheet<'_>) -> io::Result<()>,
{
    place(dir, path, prefix, write)?;
    sync_dir(dir)
}

/// Puts what `write` writes at `path`, in `dir`, in place of any file
/// there, whole or not at all.
///
/// It is durable once `dir` is synced, so that a store placing many files
/// syncs it once. It is a [`Draft`] put in place at once.
///
/// # Errors
///
/// As [`Draft::write`] and [`Draft::place`].
pub fn place<F>(dir: &Path, path: &Path, prefix: &str, write: F) -> io::Result<()>
where
    F: FnOnce(&mut Sheet<'_>) -> io::Result<()>,
{
    Draft::write(dir, prefix, write)?.place(path).map(drop)
}

/// A file written and synced, but not in its place yet: dropping it removes
/// it.
///
/// It is a temporary file, in the directory it goes to, whose name starts
/// with a prefix. A crash may leave it, for the store to remove when it
/// opens.
#[derive(Debug)]
pub struct Draft(tempfile::NamedTempFile);

impl Draft {
    /// What `write` writes, in a temporary file in `dir` whose name starts
    /// with `prefix`, synced.
    ///
    /// # Errors
    ///
    /// When the file cannot be written or synced, or when `write` fails.
    pub fn write<F>(dir: &Path, prefix: &str, write: F) -> io::Result<Self>
    where
        F: FnOnce(&mut Sheet<'_>) -> io::Result<()>,
    {
        Self::write_while(&|| Ok(()), (dir, prefix), write)
    }

    /// As [`Draft::write`], but only while it `goes_on`.
    ///
    /// # Errors
    ///
    /// As [`Draft::write`], and that of `goes_on`.
    pub fn write_while<F>(
        goes_on: GoesOn<'_>,
        (dir, prefix): (&Path, &str),
        write: F,
    ) -> io::Result<Self>
    where
        F: FnOnce(&mut Sheet<'_>) -> io::Result<()>,
    {
        let mut temp = tempfile::Builder::new().prefix(prefix).tempfile_in(dir)?;
        note(Event::CreatedFile(temp.path()))?;
        let path = temp.path().to_path_buf();
        write(&mut Sheet::new(temp.as_file_mut(), &path, goes_on))?;
        let file = temp.as_file();
        sync(file, temp.path(), Reach::All)?;
        note(Event::Synced(temp.path(), file.metadata()?.len()))?;
        Ok(Self(temp))
    }

    /// Where it is until it is put in its place.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// Renames it to `path`, over any file there, which is durable once its
    /// directory is synced: a crash leaves the old file or this one. Returns
    /// the file, open, to read.
    ///
    /// # Errors
    ///
    /// When it cannot be renamed.
    pub fn place(self, path: &Path) -> io::Result<File> {
        note(Event::Renaming(self.0.path(), path))?;
        self.0.persist(path).map_err(|error| error.error)
    }
}

/// The most zeros one write puts ahead of itself.
const AHEAD: u64 = 256 << 10;

/// The longest write that puts zeros ahead of itself. Growing a file costs
/// each sync a write of its metadata, about as long as writing this much
/// more data takes: a longer write would lose by writing its blocks twice.
const SHORT: usize = 32 << 10;

/// A file a store appends to, such as a log segment. It writes at its
/// own position rather than at the end of the file, so that it can write
/// over a file used before (see `Segment::recycle`): overwriting blocks a
/// file has makes a sync of its data cheaper than growing it, which also
/// has to record where its new blocks are.
#[derive(Debug)]
pub(crate) struct Appender {
    file: File,
    path: PathBuf,
    /// Where the next write goes: the end of what it wrote.
    at: u64,
    /// Up to where the file holds what it held before it was opened to be
    /// written over, or zeros written ahead.
    stale: u64,
}

impl Appender {
    /// Creates the file at `path`, which must not exist. It is durable in
    /// its directory once that is synced.
    pub(crate) fn create_new(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().create_new(true).write(true).open(path)?;
        note(Event::CreatedFile(path))?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
            at: 0,
            stale: 0,
        })
    }

    /// Opens the file at `path` to append to it.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().write(true).open(path)?;
        note(Event::Opened(path))?;
        let at = file.metadata()?.len();
        Ok(Self {
            file,
            path: path.to_path_buf(),
            at,
            stale: at,
        })
    }

    /// Opens the file at `path` to write over it from the start: what it
    /// holds past what it writes stays, behind the mark of
    /// [`Appender::write_marked`].
    pub(crate) fn overwrite(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().write(true).open(path)?;
        note(Event::Opened(path))?;
        let stale = file.metadata()?.len();
        Ok(Self {
            file,
            path: path.to_path_buf(),
            at: 0,
            stale,
        })
    }

    /// How many bytes the file holds past those it wrote, if they are more
    /// than the zeros that go ahead of a write.
    pub(crate) const fn room(&self) -> u64 {
        let past = self.stale.saturating_sub(self.at);
        if past > AHEAD.saturating_mul(2) {
            past
        } else {
            0
        }
    }

    /// How long the file is.
    pub(crate) fn len(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    /// Writes all of `bytes` after what it wrote. They are durable once
    /// synced.
    pub(crate) fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let end = self.after(bytes)?;
        self.file.write_all_at(bytes, self.at)?;
        self.at = end;
        Ok(())
    }

    /// Writes `bytes`, which the file ends with, in their place again: a
    /// sync brings them to the disk then, even if one before failed to.
    pub(crate) fn write_again(&self, bytes: &[u8]) -> io::Result<()> {
        let from = self.at.saturating_sub(crate::bytes::len_u64(bytes.len()));
        self.file.write_all_at(bytes, from)
    }

    /// Writes all of `bytes` after what it wrote, and `mark` right after
    /// them in the same write, so that a reader knows where they end,
    /// whatever the file holds past them. The next write goes over the
    /// mark. They are durable once synced; `bytes` is left as it was.
    ///
    /// Where the file ends there, zeros follow the mark, so that most short
    /// writes go over blocks the file has, as they do in one used before.
    pub(crate) fn write_marked(&mut self, bytes: &mut Vec<u8>, mark: &[u8]) -> io::Result<()> {
        let end = self.after(bytes)?;
        let kept = bytes.len();
        let ahead = self.ahead(bytes, end);
        bytes.extend_from_slice(mark);
        bytes.resize(bytes.len().saturating_add(ahead), 0);
        let written = self.file.write_all_at(bytes, self.at);
        let whole = self.after(bytes);
        bytes.truncate(kept);
        written?;
        self.stale = self.stale.max(whole?);
        self.at = end;
        Ok(())
    }

    /// How many zeros to write past `bytes`, which end at `end`, and their
    /// mark: none while the file goes on past them, nor after more than
    /// [`SHORT`] bytes; else as many as the file has bytes, up to
    /// [`AHEAD`], so that a short file stays short.
    fn ahead(&self, bytes: &[u8], end: u64) -> usize {
        if end < self.stale || bytes.len() > SHORT {
            return 0;
        }
        usize::try_from(end.min(AHEAD)).unwrap_or(0)
    }

    /// Where writing `bytes` would end.
    fn after(&self, bytes: &[u8]) -> io::Result<u64> {
        u64::try_from(bytes.len())
            .ok()
            .and_then(|len| self.at.checked_add(len))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "a file past u64::MAX bytes")
            })
    }

    /// Renames the file to `to`, in the same directory, as [`rename`]
    /// does.
    pub(crate) fn rename(&mut self, to: &Path) -> io::Result<()> {
        rename(&self.path, to)?;
        to.clone_into(&mut self.path);
        Ok(())
    }

    /// Cuts the file to `len` bytes, durably.
    pub(crate) fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.file.set_len(len)?;
        self.at = len;
        self.stale = len;
        self.sync_all()
    }

    /// Syncs the file's data, and its metadata as far as reading the data
    /// back needs it.
    pub(crate) fn sync_data(&self) -> io::Result<()> {
        sync(&self.file, &self.path, Reach::Data)?;
        self.synced()
    }

    /// Syncs the file's data and metadata.
    pub(crate) fn sync_all(&self) -> io::Result<()> {
        sync(&self.file, &self.path, Reach::All)?;
        self.synced()
    }

    fn synced(&self) -> io::Result<()> {
        if cfg!(feature = "power-loss") {
            // What it wrote over and did not sync may hold what was there
            // or what it wrote: the record keeps neither, nor the mark.
            note(Event::Synced(&self.path, self.at))
        } else {
            Ok(())
        }
    }
}

/// The directory that holds `path`: `.` for a bare name.
fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use super::{AHEAD, Appender, SHORT, clear_dir, move_dir, relink_dir, remove_apart};
    use crate::{Apart, At as _};

    #[test]
    fn a_removed_file_is_gone_but_for_whoever_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        std::fs::write(&path, b"held").unwrap();
        let held = Apart::open(&path).unwrap();
        remove_apart(&path).unwrap();
        assert_eq!(Apart::open(&path).unwrap_err().kind(), ErrorKind::NotFound);
        if cfg!(unix) {
            let mut read = [0; 4];
            held.get().unwrap().read_exact_at(&mut read, 0).unwrap();
            assert_eq!(&read, b"held");
        }
    }

    #[test]
    fn a_file_has_room_past_more_zeros_than_go_ahead_of_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        let room = |held: u64| {
            std::fs::File::create(&path).unwrap().set_len(held).unwrap();
            Appender::overwrite(&path).unwrap().room()
        };
        assert_eq!(room(2 * AHEAD), 0);
        assert_eq!(room(2 * AHEAD + 1), 2 * AHEAD + 1);
    }

    #[test]
    fn a_directory_is_cleared_whether_it_is_there_or_not() {
        let dir = tempfile::tempdir().unwrap();
        let cleared = dir.path().join("cleared");
        std::fs::create_dir_all(&cleared).unwrap();
        std::fs::write(cleared.join("file"), b"1").unwrap();
        clear_dir(&cleared).unwrap();
        assert!(!cleared.exists());
        clear_dir(&cleared).unwrap();
        // A file is no directory to clear.
        std::fs::write(&cleared, b"1").unwrap();
        assert!(clear_dir(&cleared).is_err());
    }

    #[test]
    fn a_directory_moves_whole_while_its_files_are_open() {
        let dir = tempfile::tempdir().unwrap();
        let place = |name: &str| dir.path().join(name);
        std::fs::create_dir_all(place("a/within")).unwrap();
        std::fs::write(place("a/one"), b"1").unwrap();
        std::fs::write(place("a/within/two"), b"2").unwrap();
        let open = std::fs::File::open(place("a/within/two")).unwrap();
        // A crash cut another try short.
        std::fs::create_dir_all(place("b.links/left")).unwrap();
        relink_dir(&place("a"), &place("b")).unwrap();
        move_dir(&place("b"), &place("c")).unwrap();
        let mut read = [0];
        open.read_exact_at(&mut read, 0).unwrap();
        assert_eq!(&read, b"2", "it reads on");
        assert_eq!(std::fs::read(place("c/one")).unwrap(), b"1");
        assert_eq!(std::fs::read(place("c/within/two")).unwrap(), b"2");
        assert!(!place("c/left").exists(), "none of the other try");
        assert_eq!(dir.path().read_dir().unwrap().count(), 1, "it alone");
    }

    #[test]
    fn every_write_ends_with_the_mark_and_goes_over_what_the_file_has() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        std::fs::write(&path, [7; 8]).unwrap();
        let mut file = Appender::overwrite(&path).unwrap();
        let mut bytes = vec![1, 2];
        file.write_marked(&mut bytes, &[9, 9]).unwrap();
        assert_eq!(bytes, [1, 2], "left as it was");
        assert_eq!(
            std::fs::read(&path).unwrap(),
            [1, 2, 9, 9, 7, 7, 7, 7],
            "over what it held"
        );
        file.write_marked(&mut vec![3; 6], &[9, 9]).unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            [1, 2, 3, 3, 3, 3, 3, 3, 9, 9, 0, 0, 0, 0, 0, 0, 0, 0],
            "as many zeros ahead as it had bytes"
        );
        file.write_marked(&mut vec![4; 9], &[9]).unwrap();
        let whole = std::fs::read(&path).unwrap();
        assert_eq!(whole.len(), 18, "over the zeros");
        assert_eq!(whole.get(16..), Some(&[4, 9][..]));
    }

    #[test]
    fn a_long_file_gets_a_bounded_run_of_zeros_and_none_after_a_long_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        let mut file = Appender::create_new(&path).unwrap();
        for _ in 0..9 {
            file.write_marked(&mut vec![1; SHORT + 1], &[9]).unwrap();
        }
        let long = file.len().unwrap();
        assert_eq!(long, file.at + 1, "the mark alone");
        file.write_marked(&mut vec![1; SHORT], &[9]).unwrap();
        assert_eq!(file.len().unwrap(), file.at + 1 + AHEAD);
    }

    #[test]
    fn what_a_file_ends_with_is_written_in_its_place_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        std::fs::write(&path, [1, 2, 7, 7]).unwrap();
        let file = Appender::open(&path).unwrap();
        file.write_again(&[3, 4]).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), [1, 2, 3, 4]);
    }
}
