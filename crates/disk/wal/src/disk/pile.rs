//! A file that is only added to and that whoever wrote it goes on with after
//! a crash, as far as it is sure to be on the disk.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use crate::at::At as _;
use crate::disk::apart::Apart;
use crate::disk::{Reach, remove_apart, sync, sync_dir};

/// A file that is only added to, and stays until it is [removed](Pile::remove).
///
/// It starts with how far it was on the disk at least when that was last
/// written, `u64`: one that is opened again ends there. It is synced some
/// bytes at a time, on another thread, and never waited for but by what comes
/// that many bytes later.
#[derive(Debug)]
pub struct Pile {
    path: PathBuf,
    file: Arc<Apart>,
    /// Where the next bytes go.
    end: u64,
    /// Up to where someone syncs it or did.
    asked: u64,
    /// Who syncs it up to there.
    syncing: Option<JoinHandle<io::Result<()>>>,
}

/// What a [`Pile`] holds, to read: also once that is gone.
#[derive(Debug, Clone)]
pub struct Piled(Arc<Apart>);

impl Piled {
    /// The `len` bytes that start at `at`.
    ///
    /// # Errors
    ///
    /// When they cannot be read, or it ends before.
    pub fn read(&self, at: u64, len: usize) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; len];
        self.0.get()?.read_exact_at(&mut bytes, at)?;
        Ok(bytes)
    }
}

impl Pile {
    /// Where what is added first goes.
    pub const START: u64 = 8;

    /// How many bytes are synced at a time: few enough that the syncs of other
    /// files hardly wait for them.
    const STEP: u64 = 8 << 20;

    /// The one at `path`, or an empty one there.
    ///
    /// # Errors
    ///
    /// When it cannot be opened, made or read.
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = Apart::make(path)?;
        let len = file.get()?.metadata()?.len();
        let mut until = [0; 8];
        // One just made says nothing yet.
        if let Some(_held) = len.checked_sub(Self::START) {
            file.get()?.read_exact_at(&mut until, 0)?;
        }
        let end = u64::from_le_bytes(until).min(len);
        let end = end.max(Self::START);
        let pile = Self {
            path: path.to_path_buf(),
            file: Arc::new(file),
            end,
            asked: end,
            syncing: None,
        };
        pile.mark(end)?;
        path.parent().map_or(Ok(()), sync_dir)?;
        Ok(pile)
    }

    /// Where it is.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What it holds.
    #[must_use]
    pub fn piled(&self) -> Piled {
        Piled(Arc::clone(&self.file))
    }

    /// Where it ends.
    #[must_use]
    pub const fn end(&self) -> u64 {
        self.end
    }

    /// Has it end at `end`, if it goes on after that.
    ///
    /// # Errors
    ///
    /// When it cannot be written, or some before could not be synced.
    pub fn cut(&mut self, end: u64) -> io::Result<()> {
        let end = end.max(Self::START);
        if end >= self.end {
            return Ok(());
        }
        self.settle()?;
        self.end = end;
        self.asked = self.asked.min(end);
        self.mark(self.asked)
    }

    /// Adds `bytes`, and says where they start.
    ///
    /// # Errors
    ///
    /// When they cannot be written, or some before could not be synced.
    pub fn add(&mut self, bytes: &[u8]) -> io::Result<u64> {
        let at = self.end;
        let len = u64::try_from(bytes.len()).map_err(io::Error::other)?;
        self.file.get()?.write_all_at(bytes, at)?;
        self.end = at.saturating_add(len);
        if self.end.saturating_sub(self.asked) >= Self::STEP {
            self.settle()?;
            let (file, path) = (Arc::clone(&self.file), self.path.clone());
            let thread = thread::Builder::new().name("oleaph-pile".to_owned());
            let syncs = move || sync(file.get()?, &path, Reach::Data);
            self.syncing = Some(thread.spawn(syncs)?);
            self.asked = self.end;
        }
        Ok(at)
    }

    /// Waits until it is on the disk as far as it was last to be, and notes
    /// that.
    fn settle(&mut self) -> io::Result<()> {
        let Some(syncing) = self.syncing.take() else {
            return Ok(());
        };
        let lost = |_| io::Error::other("the thread that syncs a pile panicked");
        syncing.join().map_err(lost)??;
        self.mark(self.asked)
    }

    /// Notes that it is on the disk up to `until`.
    fn mark(&self, until: u64) -> io::Result<()> {
        self.file.get()?.write_all_at(&until.to_le_bytes(), 0)
    }

    /// Removes it: who reads what it holds still can.
    ///
    /// # Errors
    ///
    /// When it cannot be removed.
    pub fn remove(self) -> io::Result<()> {
        remove_apart(&self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::Pile;

    #[test]
    fn it_goes_on_from_where_it_was_sure_to_be_on_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pile");
        let step = usize::try_from(Pile::STEP).unwrap();
        let mut first = Pile::open(&path).unwrap();
        assert_eq!(first.path(), path);
        assert_eq!(first.end(), Pile::START);
        assert_eq!(first.add(b"first").unwrap(), Pile::START);
        let at = first.add(&vec![1; step]).unwrap();
        assert_eq!(at, Pile::START + 5);
        // Nobody waited for that yet.
        drop(first);
        let mut second = Pile::open(&path).unwrap();
        assert_eq!(second.end(), Pile::START);
        let one = second.add(&vec![2; step]).unwrap();
        let sure = second.end();
        let two = second.add(&vec![3; step]).unwrap();
        let _last = second.add(b"last").unwrap();
        let piled = second.piled();
        drop(second);
        let mut third = Pile::open(&path).unwrap();
        assert_eq!(third.end(), sure);
        assert_eq!(third.piled().read(one, 3).unwrap(), [2; 3]);
        third.cut(sure + 1).unwrap();
        assert_eq!(third.end(), sure);
        third.cut(one + 3).unwrap();
        assert_eq!(Pile::open(&path).unwrap().end(), one + 3);
        assert_eq!(third.add(b"next").unwrap(), one + 3);
        assert_eq!(third.piled().read(one, 7).unwrap(), b"\x02\x02\x02next");
        assert_eq!(piled.read(two, 1).unwrap(), [3], "whoever had it has it");
        third.remove().unwrap();
        assert!(!path.exists());
        assert_eq!(piled.read(one, 2).unwrap(), [2; 2]);
        assert!(piled.read(two * 2, 1).is_err());
    }

    #[test]
    fn what_was_cut_off_is_not_there_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pile");
        let step = usize::try_from(Pile::STEP).unwrap();
        let mut pile = Pile::open(&path).unwrap();
        for fill in 0..3 {
            let _at = pile.add(&vec![fill; step]).unwrap();
        }
        // One step is being synced, and is to go.
        pile.cut(0).unwrap();
        assert_eq!(pile.end(), Pile::START);
        drop(pile);
        assert_eq!(Pile::open(&path).unwrap().end(), Pile::START);
    }
}
