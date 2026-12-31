//! Files that hold for a while what does not fit in memory.

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use crate::at::At as _;

/// A file that is only added to, and is gone once dropped or after a crash:
/// nothing in it is ever durable. It has no name, but on Windows, which takes
/// the file with its name away when it closes it.
///
/// Dropping it does not wait for the file system to free what was in it.
#[derive(Debug)]
pub struct Scratch {
    file: Apart<File>,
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
            file: Apart(Some(tempfile::tempfile_in(dir)?)),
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

/// What is dropped on a thread of its own, as that may take long: closing a
/// file without a name frees all its space, which takes seconds for a large
/// one. It is there until then.
#[derive(Debug)]
struct Apart<T: Send + 'static>(Option<T>);

impl<T: Send + 'static> Apart<T> {
    fn get(&self) -> io::Result<&T> {
        let gone = || io::ErrorKind::NotFound.into();
        self.0.as_ref().ok_or_else(gone)
    }
}

impl<T: Send + 'static> Drop for Apart<T> {
    fn drop(&mut self) {
        drop_apart(self.0.take());
    }
}

/// Drops `held` on a thread of its own, as that may take long. Were the
/// thread not to start, it is dropped here.
pub fn drop_apart(held: impl Send + 'static) {
    let thread = thread::Builder::new().name("oleaph-drops".to_owned());
    let _drops = thread.spawn(move || drop(held));
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Sender, channel};
    use std::thread::{self, ThreadId};

    use super::{Apart, Scratch};

    #[test]
    fn it_gives_back_what_was_added() {
        let dir = tempfile::tempdir().unwrap();
        let mut scratch = Scratch::within(dir.path()).unwrap();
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
        drop(scratch.file.0.take());
        assert_eq!(names(), 0, "it is gone");
    }

    /// Says on which thread it is dropped.
    struct Tells(Sender<ThreadId>);

    impl Drop for Tells {
        fn drop(&mut self) {
            self.0.send(thread::current().id()).unwrap();
        }
    }

    #[test]
    fn what_is_apart_is_dropped_on_another_thread() {
        let (tells, told) = channel();
        drop(Apart(Some(Tells(tells))));
        assert_ne!(told.recv().unwrap(), thread::current().id());
    }
}
