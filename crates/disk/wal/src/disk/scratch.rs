//! Files that hold for a while what does not fit in memory.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::at::At as _;
use crate::disk::apart::Apart;

/// A file that is only added to, and is gone once dropped or after a crash:
/// nothing in it is ever durable. It has no name, but on Windows, which takes
/// the file with its name away when it closes it.
///
/// Dropping it does not wait for the file system to free what was in it.
#[derive(Debug)]
pub struct Scratch {
    file: Apart,
    /// Where the next bytes go.
    end: AtomicU64,
}

impl Scratch {
    /// An empty one in the directory `dir`.
    ///
    /// # Errors
    ///
    /// When it cannot be made.
    pub fn within(dir: &Path) -> io::Result<Self> {
        Ok(Self {
            file: Apart::new(tempfile::tempfile_in(dir)?),
            end: AtomicU64::new(0),
        })
    }

    /// Adds `bytes`, and says where they start.
    ///
    /// # Errors
    ///
    /// When they cannot be written.
    pub fn add(&self, bytes: &[u8]) -> io::Result<u64> {
        let len = u64::try_from(bytes.len()).map_err(io::Error::other)?;
        let at = self.end.fetch_add(len, Ordering::Relaxed);
        self.file.get()?.write_all_at(bytes, at)?;
        Ok(at)
    }

    /// The `len` bytes that start at `at`.
    ///
    /// # Errors
    ///
    /// When they cannot be read, or it ends before.
    pub fn read(&self, at: u64, len: usize) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; len];
        self.file.get()?.read_exact_at(&mut bytes, at)?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::Scratch;
    use crate::disk::apart::is_soon;

    #[test]
    fn it_gives_back_what_was_added() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = Scratch::within(dir.path()).unwrap();
        assert_eq!(scratch.add(b"one").unwrap(), 0);
        assert_eq!(scratch.add(b"three").unwrap(), 3);
        assert_eq!(scratch.read(3, 5).unwrap(), b"three");
        assert_eq!(scratch.read(0, 3).unwrap(), b"one");
        let error = scratch.read(4, 5).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
        let names = || dir.path().read_dir().unwrap().count();
        if cfg!(not(windows)) {
            assert_eq!(names(), 0, "it has no name");
        }
        drop(scratch);
        assert!(is_soon(|| names() == 0), "it is gone");
    }
}
