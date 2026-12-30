//! How long a write to a node's disk takes, tried again and again.

use std::fs::File;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use tokio::task::JoinSet;
use tokio::time::Instant;

/// How often it is tried.
const EVERY: Duration = Duration::from_secs(10);
/// The file it is tried with, within the directory of the node.
const PROBE: &str = "logs/probe";
/// How much is written: a block of a disk.
const BLOCK: [u8; 4096] = [0; 4096];

/// Tries how fast a disk writes, until this is dropped.
#[derive(Debug)]
pub(super) struct Probing {
    last: Arc<Mutex<Write>>,
    _task: JoinSet<()>,
}

/// A write.
#[derive(Debug, Clone, Copy)]
enum Write {
    /// It goes on since then.
    Going(Instant),
    /// It took so long.
    Done(Duration),
}

impl Probing {
    /// Of the disk that `dir` is on.
    pub(super) fn of(dir: &Path) -> Self {
        let last = Arc::new(Mutex::new(Write::Done(Duration::ZERO)));
        let mut task = JoinSet::new();
        let _started = task.spawn(probe(dir.to_owned(), Arc::clone(&last)));
        Self { last, _task: task }
    }

    /// How long the last write took, or takes already.
    pub(super) fn took(&self) -> Duration {
        let last = *self.last.lock();
        match last {
            Write::Going(since) => since.elapsed(),
            Write::Done(took) => took,
        }
    }
}

async fn probe(dir: PathBuf, last: Arc<Mutex<Write>>) {
    let mut rounds = tokio::time::interval(EVERY);
    loop {
        let _now = rounds.tick().await;
        let (path, noted) = (dir.join(PROBE), Arc::clone(&last));
        // One that fails tells how long it took all the same: why shows where
        // the node writes what matters.
        let tried = tokio::task::spawn_blocking(move || drop(overwrite(&path, &noted)));
        let _tried = tried.await;
    }
}

/// Writes a block over the one before in the file at `path`, and has `noted`
/// tell how long that takes.
fn overwrite(path: &Path, noted: &Mutex<Write>) -> io::Result<()> {
    let mut file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    let began = Instant::now();
    *noted.lock() = Write::Going(began);
    let written = file.write_all(&BLOCK).and_then(|()| file.sync_data());
    *noted.lock() = Write::Done(began.elapsed());
    written
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::{BLOCK, EVERY, Mutex, PROBE, Probing, Write, overwrite};

    #[tokio::test(start_paused = true)]
    async fn a_write_that_goes_on_counts_for_as_long_as_it_does() {
        let probing = Probing {
            last: Mutex::new(Write::Going(Instant::now())).into(),
            _task: tokio::task::JoinSet::new(),
        };
        assert_eq!(probing.took(), Duration::ZERO);
        let long = Duration::from_secs(5);
        tokio::time::advance(long).await;
        assert_eq!(probing.took(), long);
        *probing.last.lock() = Write::Done(long * 2);
        assert_eq!(probing.took(), long * 2);
    }

    #[tokio::test(start_paused = true)]
    async fn the_disk_is_written_to_as_long_as_somebody_wants_to_know() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("logs")).unwrap();
        let _probing = Probing::of(dir.path());
        // The clock stands still while the write goes on.
        tokio::time::sleep(EVERY / 2).await;
        assert_eq!(std::fs::read(dir.path().join(PROBE)).unwrap(), BLOCK);
        std::fs::remove_file(dir.path().join(PROBE)).unwrap();
        tokio::time::sleep(EVERY).await;
        assert_eq!(std::fs::read(dir.path().join(PROBE)).unwrap(), BLOCK);
    }

    #[test]
    fn each_write_goes_over_the_one_before() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("logs")).unwrap();
        let noted = Mutex::new(Write::Done(Duration::MAX));
        for _ in 0..2 {
            overwrite(&dir.path().join(PROBE), &noted).unwrap();
            assert!(matches!(*noted.lock(), Write::Done(took) if took < Duration::MAX));
        }
        assert_eq!(std::fs::read(dir.path().join(PROBE)).unwrap(), BLOCK);
        assert!(overwrite(dir.path(), &noted).is_err(), "no file");
    }
}
