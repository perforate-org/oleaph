//! A power loss, for tests: what [`super`] did in a watched directory is
//! recorded, and [`lose`] undoes what was not durable yet.
//!
//! The rules are POSIX's, taken at their weakest:
//!
//! - bytes written to a file after its last sync are lost;
//! - a file or directory created, renamed or removed after its directory's
//!   last sync is not created, renamed back, or comes back.
//!
//! One is taken stronger: a directory removed whole stays removed, as
//! the stores that remove one put nothing they need back in it.
//!
//! A file that was there before the directory was watched counts as
//! durable as it is. Only operations of [`super`] are recorded: a file
//! written another way counts as durable.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use super::{Event, parent};

/// Every watched directory's record. Stores of one test may write from
/// several threads, so the record is shared.
static RECORD: Mutex<Record> = Mutex::new(Record::new());

#[derive(Debug)]
struct Record {
    /// The watched directories, each with where it keeps copies of files
    /// that were removed or replaced.
    watched: BTreeMap<PathBuf, PathBuf>,
    /// How long each file was when last synced.
    synced: BTreeMap<PathBuf, u64>,
    /// What undoes each change of a directory entry not synced yet, in
    /// the order they were made.
    pending: Vec<Pending>,
    /// Names the next copy.
    copies: u64,
    /// How many more syncs count in the directories whose power is to go.
    going: BTreeMap<PathBuf, u64>,
}

/// A change of an entry of `dir` that a sync of `dir` makes durable.
#[derive(Debug)]
struct Pending {
    dir: PathBuf,
    undo: Undo,
}

#[derive(Debug)]
enum Undo {
    /// Remove what was created.
    Remove(PathBuf),
    /// Put back the copy of a removed file.
    Restore { path: PathBuf, copy: PathBuf },
    /// Rename `to` back to `from`, and put back the copy of what `to`
    /// replaced, if anything.
    Rename {
        from: PathBuf,
        to: PathBuf,
        copy: Option<PathBuf>,
    },
}

/// Watches `dir`: from now on, what [`super`] does in it is recorded.
/// Copies of files that are removed or replaced are kept beside it, in
/// `<dir>.power-loss`, so that [`lose`] can bring them back.
///
/// # Errors
///
/// When `dir` has no name, or the directory of copies cannot be created.
pub fn watch(dir: &Path) -> io::Result<()> {
    let name = dir.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "a watched directory needs a name",
        )
    })?;
    let mut copies_name = name.to_os_string();
    copies_name.push(".power-loss");
    let copies = dir.with_file_name(copies_name);
    fs::create_dir_all(&copies)?;
    lock().watch(dir, copies);
    Ok(())
}

/// Has the power of `dir`, a watched directory, go after `syncs` more syncs
/// in it.
///
/// Whatever is done there later is recorded, but [`lose`] undoes it, synced
/// or not. So a test loses the power in the midst of what a store does, and
/// starts it again as after any other loss.
pub fn go_after(dir: &Path, syncs: u64) {
    lock().go_after(dir, syncs);
}

/// Whether the power of `dir` went, as [`go_after`] had it.
#[must_use]
pub fn went(dir: &Path) -> bool {
    lock().went(dir)
}

/// Whether `path` is in a watched directory. There the record alone
/// decides what a power loss keeps, so the file system need not sync.
pub(super) fn watches(path: &Path) -> bool {
    lock().copies_of(path).is_some()
}

/// Throws away what was not durable in `dir`, a watched directory.
///
/// It cuts every recorded file to the length it was synced at, then
/// undoes the changes of entries not synced, newest first. The record of
/// `dir` then starts afresh, as if the files were there before.
///
/// # Errors
///
/// When a file cannot be cut, removed, renamed or put back.
pub fn lose(dir: &Path) -> io::Result<()> {
    let (synced, lost) = lock().forget(dir);
    for (path, len) in synced {
        match fs::OpenOptions::new().write(true).open(&path) {
            Ok(file) => {
                let now = file.metadata()?.len();
                file.set_len(now.min(len))?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    for pending in lost.into_iter().rev() {
        undo(pending.undo)?;
    }
    Ok(())
}

/// Records `event`, if a watched directory holds what it touches.
pub(super) fn note(event: Event<'_>) -> io::Result<()> {
    lock().note(event)
}

impl Record {
    const fn new() -> Self {
        Self {
            watched: BTreeMap::new(),
            synced: BTreeMap::new(),
            pending: Vec::new(),
            copies: 0,
            going: BTreeMap::new(),
        }
    }

    /// Starts recording what is done in `dir`, keeping copies in `copies`.
    fn watch(&mut self, dir: &Path, copies: PathBuf) {
        drop(self.watched.insert(dir.to_path_buf(), copies));
    }

    fn go_after(&mut self, dir: &Path, syncs: u64) {
        let _before: Option<u64> = self.going.insert(dir.to_path_buf(), syncs);
    }

    fn went(&self, dir: &Path) -> bool {
        self.going.get(dir) == Some(&0)
    }

    /// Whether a sync at `path` makes anything durable: not once the power
    /// went. It counts towards when that is.
    fn is_on(&mut self, path: &Path) -> bool {
        let mut going = self.going.iter_mut();
        let Some((_, left)) = going.find(|(dir, _)| path.starts_with(dir)) else {
            return true;
        };
        let was_on = *left > 0;
        *left = left.saturating_sub(1);
        was_on
    }

    fn note(&mut self, event: Event<'_>) -> io::Result<()> {
        if let Event::Synced(path, _) | Event::SyncedDir(path) = event
            && !self.is_on(path)
        {
            return Ok(());
        }
        match event {
            Event::CreatedFile(path) => {
                if self.copies_of(path).is_some() {
                    let _before: Option<u64> = self.synced.insert(path.to_path_buf(), 0);
                    self.change(path, Undo::Remove(path.to_path_buf()));
                }
            }
            Event::CreatedDir(path) => {
                if self.copies_of(path).is_some() {
                    self.change(path, Undo::Remove(path.to_path_buf()));
                }
            }
            Event::Opened(path) => {
                if self.copies_of(path).is_some() && !self.synced.contains_key(path) {
                    let len = fs::metadata(path)?.len();
                    let _before: Option<u64> = self.synced.insert(path.to_path_buf(), len);
                }
            }
            Event::Synced(path, len) => {
                if self.copies_of(path).is_some() {
                    let _before: Option<u64> = self.synced.insert(path.to_path_buf(), len);
                }
            }
            Event::Linked(from, to) => {
                if self.copies_of(to).is_some() {
                    let len = match self.synced.get(from) {
                        Some(&len) => len,
                        None => fs::metadata(to)?.len(),
                    };
                    let _before: Option<u64> = self.synced.insert(to.to_path_buf(), len);
                    self.change(to, Undo::Remove(to.to_path_buf()));
                }
            }
            Event::SyncedDir(dir) => self.synced_dir(dir)?,
            Event::Removing(path) => self.removing(path)?,
            Event::Renaming(from, to) => self.renaming(from, to)?,
            Event::RemovingDir(dir) => self.removing_dir(dir),
        }
        Ok(())
    }

    fn removing(&mut self, path: &Path) -> io::Result<()> {
        if let Some(copy) = self.keep(path)? {
            let _len: Option<u64> = self.synced.remove(path);
            let path = path.to_path_buf();
            self.change(
                &path,
                Undo::Restore {
                    path: path.clone(),
                    copy,
                },
            );
        }
        Ok(())
    }

    /// Forgets what is recorded inside `dir`, which goes whole.
    fn removing_dir(&mut self, dir: &Path) {
        self.synced.retain(|path, _| !path.starts_with(dir));
        self.pending.retain(|pending| !pending.dir.starts_with(dir));
    }

    fn renaming(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        if self.copies_of(to).is_none() {
            return Ok(());
        }
        let copy = self.keep(to)?;
        // What is recorded of a file, or of what a directory holds, moves
        // with it.
        let moved: Vec<(PathBuf, u64)> = self
            .synced
            .iter()
            .filter(|(path, _)| path.starts_with(from))
            .map(|(path, len)| (path.clone(), *len))
            .collect();
        for (path, len) in moved {
            let _len: Option<u64> = self.synced.remove(&path);
            let at = if path == from {
                to.to_path_buf()
            } else {
                moved_to(&path, from, to)
            };
            let _before: Option<u64> = self.synced.insert(at, len);
        }
        for pending in &mut self.pending {
            pending.move_to(from, to);
        }
        let undo = Undo::Rename {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
            copy,
        };
        self.change(to, undo);
        Ok(())
    }

    /// Forgets what is recorded in `dir`, and returns the lengths its files
    /// were synced at and the changes of its entries not synced yet, in
    /// the order they were made.
    fn forget(&mut self, dir: &Path) -> (Vec<(PathBuf, u64)>, Vec<Pending>) {
        let synced = self
            .synced
            .iter()
            .filter(|(path, _)| path.starts_with(dir))
            .map(|(path, len)| (path.clone(), *len))
            .collect();
        self.synced.retain(|path, _| !path.starts_with(dir));
        let _went: Option<u64> = self.going.remove(dir);
        let (lost, kept) = self
            .pending
            .drain(..)
            .partition(|pending| pending.dir.starts_with(dir));
        self.pending = kept;
        (synced, lost)
    }

    /// Where the watched directory that holds `path` keeps its copies.
    fn copies_of(&self, path: &Path) -> Option<&Path> {
        self.watched
            .iter()
            .find(|(dir, _)| path.starts_with(dir))
            .map(|(_, copies)| copies.as_path())
    }

    /// Records a change of `path`'s entry in its directory.
    fn change(&mut self, path: &Path, undo: Undo) {
        self.pending.push(Pending {
            dir: parent(path).to_path_buf(),
            undo,
        });
    }

    /// Makes the changes of `dir`'s entries durable: their copies go.
    fn synced_dir(&mut self, dir: &Path) -> io::Result<()> {
        let (durable, waiting): (Vec<Pending>, Vec<Pending>) = self
            .pending
            .drain(..)
            .partition(|pending| pending.dir == dir);
        self.pending = waiting;
        let copies = durable.into_iter().filter_map(|change| match change.undo {
            Undo::Restore { copy, .. }
            | Undo::Rename {
                copy: Some(copy), ..
            } => Some(copy),
            Undo::Remove(_) | Undo::Rename { copy: None, .. } => None,
        });
        for copy in copies {
            fs::remove_file(copy)?;
        }
        Ok(())
    }

    /// Keeps a copy of the file at `path`, if a watched directory holds
    /// it and it is there.
    fn keep(&mut self, path: &Path) -> io::Result<Option<PathBuf>> {
        let Some(copies) = self.copies_of(path) else {
            return Ok(None);
        };
        if !path.is_file() {
            return Ok(None);
        }
        let copy = copies.join(self.copies.to_string());
        self.copies = self.copies.saturating_add(1);
        if fs::hard_link(path, &copy).is_err() {
            let _bytes: u64 = fs::copy(path, &copy)?;
        }
        Ok(Some(copy))
    }
}

impl Pending {
    /// Follows a rename of a directory `from`, above what it changed, to
    /// `to`. The change of `from`'s own entry keeps its name: the rename
    /// is undone before it.
    fn move_to(&mut self, from: &Path, to: &Path) {
        let follow = |path: &mut PathBuf| *path = moved_to(path, from, to);
        // The changes in `from` itself are in `to` now.
        if let Ok(rest) = self.dir.strip_prefix(from) {
            self.dir = to.join(rest);
        }
        match &mut self.undo {
            Undo::Remove(path) | Undo::Restore { path, .. } => follow(path),
            Undo::Rename {
                from: before,
                to: after,
                ..
            } => {
                follow(before);
                follow(after);
            }
        }
    }
}

/// Where `path` is once `from`, a directory above it, is renamed to
/// `to`; `from` itself, and what is not in it, stay where they are.
fn moved_to(path: &Path, from: &Path, to: &Path) -> PathBuf {
    match path.strip_prefix(from) {
        Ok(rest) if !rest.as_os_str().is_empty() => to.join(rest),
        Ok(_) | Err(_) => path.to_path_buf(),
    }
}

fn undo(undo: Undo) -> io::Result<()> {
    match undo {
        Undo::Remove(path) => match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(&path),
            Ok(_) => fs::remove_file(&path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        },
        Undo::Restore { path, copy } => fs::rename(copy, path),
        Undo::Rename { from, to, copy } => {
            if to.exists() {
                fs::rename(&to, from)?;
            }
            copy.map_or(Ok(()), |copy| fs::rename(copy, to))
        }
    }
}

fn lock() -> std::sync::MutexGuard<'static, Record> {
    RECORD.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write as _;

    use super::{go_after, lose, watch, went};
    use crate::disk::{self, Appender};

    #[test]
    fn a_power_loss_keeps_only_what_was_durable() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("store");
        fs::create_dir_all(&dir).unwrap();
        watch(&dir).unwrap();

        // Synced in a synced directory: kept, up to the sync.
        let kept = dir.join("kept");
        let mut file = Appender::create_new(&kept).unwrap();
        file.write_all(b"synced").unwrap();
        file.sync_data().unwrap();
        disk::sync_dir(&dir).unwrap();
        file.write_all(b" and not").unwrap();

        // Replaced durably: the new one.
        let replaced = dir.join("replaced");
        fs::write(&replaced, b"old").unwrap();
        disk::replace(&dir, &replaced, ".tmp", |new| new.write_all(b"new")).unwrap();

        // Made by create_dir_all: there.
        let nested = dir.join("a").join("b");
        disk::create_dir_all(&nested).unwrap();

        // After the last sync of the directory: synced, but never listed;
        // removed, but back.
        let unlisted = dir.join("unlisted");
        let other = Appender::create_new(&unlisted).unwrap();
        other.sync_all().unwrap();

        let removed = dir.join("removed");
        fs::write(&removed, b"here").unwrap();
        disk::remove_file(&removed).unwrap();

        lose(&dir).unwrap();
        assert_eq!(fs::read(&kept).unwrap(), b"synced", "cut to the sync");
        assert!(!unlisted.exists(), "never listed");
        assert_eq!(fs::read(&replaced).unwrap(), b"new", "replaced");
        assert_eq!(fs::read(&removed).unwrap(), b"here", "came back");
        assert!(nested.is_dir(), "durable directories");
    }

    #[test]
    fn nothing_done_after_the_power_went_lasts() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("store");
        fs::create_dir_all(&dir).unwrap();
        watch(&dir).unwrap();
        let make = |name: &str| {
            let path = dir.join(name);
            drop(disk::create(&path, |new| new.write_all(b"held")).unwrap());
            disk::sync_dir(&dir).unwrap();
            path
        };
        // Two syncs for each: the second file is never listed.
        go_after(&dir, 3);
        let first = make("first");
        assert!(!went(&dir));
        let second = make("second");
        assert!(went(&dir));
        disk::remove_file(&first).unwrap();
        disk::sync_dir(&dir).unwrap();
        lose(&dir).unwrap();
        assert_eq!(fs::read(&first).unwrap(), b"held", "came back");
        assert!(!second.exists());
        // It is on again.
        assert!(!went(&dir));
        let third = make("third");
        lose(&dir).unwrap();
        assert!(third.exists());
    }

    #[test]
    fn a_link_lasts_once_its_directory_is_synced() {
        let root = tempfile::tempdir().unwrap();
        let [from, to] = ["from", "to"].map(|name| root.path().join(name));
        for dir in [&from, &to] {
            fs::create_dir_all(dir).unwrap();
            watch(dir).unwrap();
        }
        let file = from.join("file");
        disk::replace(&from, &file, ".tmp", |out| out.write_all(b"held")).unwrap();
        let [kept, lost] = ["kept", "lost"].map(|name| to.join(name));
        disk::link(&file, &kept).unwrap();
        disk::sync_dir(&to).unwrap();
        disk::link(&file, &lost).unwrap();
        lose(&to).unwrap();
        assert_eq!(fs::read(&kept).unwrap(), b"held", "synced in its directory");
        assert!(!lost.exists(), "not synced");
        assert_eq!(fs::read(&file).unwrap(), b"held", "the first stays");
    }

    #[test]
    fn a_file_there_before_keeps_what_it_held_when_opened() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("store");
        fs::create_dir_all(&dir).unwrap();
        let old = dir.join("old");
        fs::write(&old, b"before").unwrap();
        watch(&dir).unwrap();
        let mut file = Appender::open(&old).unwrap();
        file.write_all(b", and not synced").unwrap();
        lose(&dir).unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"before", "what it held");
    }

    #[test]
    fn opening_a_file_again_makes_nothing_durable() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("store");
        fs::create_dir_all(&dir).unwrap();
        watch(&dir).unwrap();
        let path = dir.join("log");
        let mut file = Appender::create_new(&path).unwrap();
        file.write_all(b"synced").unwrap();
        file.sync_all().unwrap();
        disk::sync_dir(&dir).unwrap();
        file.write_all(b", then not").unwrap();
        drop(Appender::open(&path).unwrap());
        lose(&dir).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"synced", "cut to the sync");
    }

    #[test]
    fn a_power_loss_leaves_other_directories_alone() {
        let root = tempfile::tempdir().unwrap();
        let [one, two] = ["one", "two"].map(|name| root.path().join(name));
        let mut files = Vec::new();
        for dir in [&one, &two] {
            fs::create_dir_all(dir).unwrap();
            watch(dir).unwrap();
            let path = dir.join("log");
            let mut file = Appender::create_new(&path).unwrap();
            file.write_all(b"synced").unwrap();
            file.sync_data().unwrap();
            disk::sync_dir(dir).unwrap();
            file.write_all(b", then not").unwrap();
            files.push(path);
        }
        lose(&one).unwrap();
        assert_eq!(fs::read(&files[1]).unwrap(), b"synced, then not", "not yet");
        lose(&two).unwrap();
        assert_eq!(fs::read(&files[1]).unwrap(), b"synced", "its own loss");
    }

    #[test]
    fn a_new_file_gone_another_way_stays_gone() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("store");
        fs::create_dir_all(&dir).unwrap();
        watch(&dir).unwrap();
        let path = dir.join("new");
        drop(Appender::create_new(&path).unwrap());
        fs::remove_file(&path).unwrap();
        lose(&dir).unwrap();
        assert!(!path.exists(), "gone");
    }

    #[test]
    fn a_power_loss_undoes_what_its_directory_did_not_sync() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("store");
        fs::create_dir_all(&dir).unwrap();
        watch(&dir).unwrap();
        let replaced = dir.join("replaced");
        fs::write(&replaced, b"old").unwrap();
        let temp = dir.join(".tmp");
        let new = Appender::create_new(&temp).unwrap();
        new.sync_all().unwrap();
        super::note(super::Event::Renaming(&temp, &replaced)).unwrap();
        fs::rename(&temp, &replaced).unwrap();
        let made = dir.join("made");
        fs::create_dir_all(&made).unwrap();
        super::note(super::Event::CreatedDir(&made)).unwrap();

        lose(&dir).unwrap();
        assert_eq!(fs::read(&replaced).unwrap(), b"old", "renamed back");
        assert!(!temp.exists(), "the temporary file was never listed");
        assert!(!made.exists(), "never listed");
    }

    /// A directory renamed durably takes what is recorded of its files
    /// along: they keep what was synced, and the files of a directory
    /// removed whole before it do not cut them.
    #[test]
    fn a_directory_swapped_in_keeps_what_its_files_synced() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("store");
        fs::create_dir_all(&dir).unwrap();
        watch(&dir).unwrap();
        let write = |at: &std::path::Path, bytes: &[u8]| {
            disk::create_dir_all(at).unwrap();
            let mut file = Appender::create_new(&at.join("file")).unwrap();
            file.write_all(bytes).unwrap();
            file.sync_data().unwrap();
            disk::sync_dir(at).unwrap();
        };
        let (place, new, aside) = (dir.join("place"), dir.join("new"), dir.join("aside"));
        write(&place, b"old");
        write(&new, b"newer and longer");
        disk::rename(&place, &aside).unwrap();
        disk::sync_dir(&dir).unwrap();
        disk::rename(&new, &place).unwrap();
        disk::sync_dir(&dir).unwrap();
        let mut outside = Appender::create_new(&dir.join("outside")).unwrap();
        disk::sync_dir(&dir).unwrap();
        outside.write_all(b"synced").unwrap();
        outside.sync_data().unwrap();
        outside.write_all(b", then not").unwrap();
        let other = dir.join("other");
        disk::create_dir_all(&other).unwrap();
        drop(Appender::create_new(&other.join("unlisted")).unwrap());
        disk::remove_dir_all(&aside).unwrap();
        disk::sync_dir(&dir).unwrap();
        // Written again another way where the removed directory was, it
        // counts as durable: nothing of the old one cuts it.
        fs::create_dir_all(&aside).unwrap();
        fs::write(aside.join("file"), b"written another way").unwrap();
        lose(&dir).unwrap();
        assert_eq!(
            fs::read(aside.join("file")).unwrap(),
            b"written another way"
        );
        assert_eq!(
            fs::read(dir.join("outside")).unwrap(),
            b"synced",
            "what is not in the removed directory is still recorded"
        );
        assert!(
            !other.join("unlisted").exists(),
            "and its changes still undone"
        );
        assert_eq!(
            fs::read(place.join("file")).unwrap(),
            b"newer and longer",
            "kept whole"
        );

        // A file made in a directory that was renamed, its making never
        // synced: it goes from where the directory is now.
        let moved = dir.join("moved");
        disk::create_dir_all(&moved).unwrap();
        drop(Appender::create_new(&moved.join("unlisted")).unwrap());
        let landed = dir.join("landed");
        disk::rename(&moved, &landed).unwrap();
        disk::sync_dir(&dir).unwrap();
        lose(&dir).unwrap();
        assert!(landed.is_dir(), "the rename was synced");
        assert!(!landed.join("unlisted").exists(), "its file was not");

        write(&new, b"not yet");
        disk::rename(&new, &dir.join("unsynced")).unwrap();
        lose(&dir).unwrap();
        assert_eq!(
            fs::read(new.join("file")).unwrap(),
            b"not yet",
            "renamed back"
        );
        assert!(!dir.join("unsynced").exists());
    }
}
