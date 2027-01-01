//! Letting go of files without holding up the file system.
//!
//! Whoever closes a file that has no name any more, or removes the name of one
//! that nobody has open, waits until all its space is free: some 75 ms for
//! 256 MiB in the page cache, and longer the larger it is. Meanwhile the syncs
//! of other files wait too, as those of a log do, unless it is freed
//! bit by bit.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::LazyLock;
use std::sync::mpsc::{Sender, channel};
use std::thread;
#[cfg(test)]
use std::time::Duration;

use oleaph_hands::give_way;

/// How much of a file is freed at a time: other syncs wait some milliseconds
/// for this much.
const CUT: u64 = 8 << 20;

/// Leads to the thread that closes, one after another, what is given to it:
/// `None` when that could not be started.
static DROPS: LazyLock<Option<Sender<Closing>>> = LazyLock::new(|| {
    let (gives, given) = channel::<Closing>();
    let thread = thread::Builder::new().name("oleaph-drops".to_owned());
    let started = thread.spawn(move || {
        give_way();
        given.into_iter().for_each(Closing::close);
    });
    started.is_ok().then_some(gives)
});

/// A file to close.
#[derive(Debug)]
pub(crate) enum Closing {
    /// One that others may have open and not say so.
    Whole(File),
    /// One that everybody who has it open keeps a shared lock of.
    Locked(File),
}

impl Closing {
    /// Has it closed on another thread.
    pub(crate) fn hand_over(self) {
        if let Some(drops) = DROPS.as_ref() {
            // Were the thread gone, it would be closed here.
            let _given = drops.send(self);
        }
    }

    fn close(self) {
        match self {
            Self::Whole(file) => drop(file),
            Self::Locked(file) => {
                // What is not freed here is once the file is closed.
                let _freed = free(&file);
            }
        }
    }
}

/// Frees `file` bit by bit if it has no name any more and nobody else has it
/// open, which their shared locks tell: who would open it anew finds no name.
fn free(file: &File) -> io::Result<()> {
    if is_named(file)? || file.try_lock().is_err() {
        return Ok(());
    }
    cuts(file.metadata()?.len()).try_for_each(|len| {
        file.set_len(len)?;
        file.sync_data()
    })
}

/// The lengths to cut a file of `len` bytes to, one after another.
fn cuts(len: u64) -> impl Iterator<Item = u64> {
    let cuts = 0..len.div_ceil(CUT);
    cuts.rev().map(|cut| cut.saturating_mul(CUT))
}

/// Whether `file` has a name still.
#[cfg(unix)]
fn is_named(file: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;

    Ok(file.metadata()?.nlink() > 0)
}

/// Whether `file` has a name still, as each open file has here.
#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the same signature as where files may lose their names"
)]
const fn is_named(_file: &File) -> io::Result<bool> {
    Ok(true)
}

/// A file that is closed on another thread, as that may take long.
///
/// It is there until then. Whoever has it open has it as this, so that the
/// last of them can tell, and frees what has no name any more bit by bit.
#[derive(Debug)]
pub struct Apart(Option<File>);

impl Apart {
    /// `file`, open to read and write, and open nowhere else but as this.
    #[must_use]
    pub fn new(file: File) -> Self {
        // Without the lock the file system does not support, no one frees it
        // bit by bit either.
        let _locked = cfg!(unix).then(|| file.lock_shared());
        Self(Some(file))
    }

    /// The file at `path`.
    ///
    /// # Errors
    ///
    /// When it cannot be opened.
    pub fn open(path: &Path) -> io::Result<Self> {
        // Only a file open to write can be cut.
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        Ok(Self::new(file))
    }

    /// The file at `path`, made if there is none.
    ///
    /// # Errors
    ///
    /// When it cannot be opened or made.
    pub(crate) fn make(path: &Path) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        let options = options.read(true).write(true).create(true).truncate(false);
        options.open(path).map(Self::new)
    }

    /// What it holds.
    ///
    /// # Errors
    ///
    /// When it was closed, which nobody can ask of it.
    pub fn get(&self) -> io::Result<&File> {
        let gone = || io::ErrorKind::NotFound.into();
        self.0.as_ref().ok_or_else(gone)
    }
}

impl Drop for Apart {
    fn drop(&mut self) {
        if let Some(file) = self.0.take() {
            Closing::Locked(file).hand_over();
        }
    }
}

/// Drops `held`, much memory, on a thread of its own, as that may take long. A
/// file is for [`Apart`] to close. Were the thread not to start, it is dropped
/// here.
pub fn drop_apart(held: impl Send + 'static) {
    let thread = thread::Builder::new().name("oleaph-drops".to_owned());
    let _drops = thread.spawn(move || drop(held));
}

/// Whether `is` comes to hold before long, as what the thread that closes
/// files does.
#[cfg(test)]
pub(crate) fn is_soon(is: impl Fn() -> bool) -> bool {
    // Nothing ever comes: it waits as long as is given each time.
    let (_quiet, never) = channel::<()>();
    let mut each = (0..2_000).map(|_| never.recv_timeout(Duration::from_millis(5)));
    each.any(|_late| is())
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs::{self, File};

    use super::{Apart, CUT, Closing, cuts, free, is_soon};
    use crate::At as _;

    #[test]
    fn a_file_is_cut_from_its_end() {
        assert_eq!(cuts(0).count(), 0);
        assert_eq!(cuts(1).collect::<Vec<_>>(), [0]);
        assert_eq!(cuts(CUT).collect::<Vec<_>>(), [0]);
        let more = cuts(2 * CUT + 1).collect::<Vec<_>>();
        assert_eq!(more, [2 * CUT, CUT, 0]);
    }

    /// Whether the file that `watch` has open is empty soon.
    fn is_emptied(watch: &File) -> bool {
        is_soon(|| watch.metadata().is_ok_and(|held| held.len() == 0))
    }

    #[test]
    fn a_file_is_freed_once_the_last_has_let_it_go() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, b"held").unwrap();
        // It has no lock, and so does not count.
        let watch = File::open(&path).unwrap();
        let [first, last] = [(); 2].map(|()| Apart::open(&path).unwrap());
        fs::remove_file(&path).unwrap();
        drop(first);
        // Closed one after another: by now the first is.
        let other = dir.path().join("other");
        fs::write(&other, b"more").unwrap();
        let after = File::open(&other).unwrap();
        let named = Apart::open(&other).unwrap();
        fs::remove_file(&other).unwrap();
        drop(named);
        assert!(is_emptied(&after));
        assert_eq!(watch.metadata().unwrap().len(), 4, "the last has it");
        drop(last);
        assert!(is_emptied(&watch));
    }

    #[test]
    fn what_others_may_have_open_is_closed_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, b"held").unwrap();
        let open = || File::options().read(true).write(true).open(&path);
        let [whole, locked, watch] = [(); 3].map(|()| open().unwrap());
        fs::remove_file(&path).unwrap();
        let len = || watch.metadata().unwrap().len();
        Closing::Whole(whole).close();
        assert_eq!(len(), 4, "they read it still");
        Closing::Locked(locked).close();
        assert_eq!(len(), 0);
    }

    #[test]
    fn only_what_nobody_can_read_any_more_is_freed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        fs::write(&path, b"held").unwrap();
        let open = || File::options().read(true).write(true).open(&path);
        let [file, other] = [(); 2].map(|()| open().unwrap());
        file.lock_shared().unwrap();
        other.lock_shared().unwrap();
        let len = || file.metadata().unwrap().len();
        fs::hard_link(&path, dir.path().join("too")).unwrap();
        fs::remove_file(&path).unwrap();
        free(&file).unwrap();
        assert_eq!(len(), 4, "it has a name still");
        fs::remove_file(dir.path().join("too")).unwrap();
        free(&file).unwrap();
        assert_eq!(len(), 4, "another has it open");
        let mut held = [0; 4];
        other.read_exact_at(&mut held, 0).unwrap();
        assert_eq!(&held, b"held");
        drop(other);
        free(&file).unwrap();
        assert_eq!(len(), 0);
    }
}
