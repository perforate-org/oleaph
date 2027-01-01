//! Keeping the shards that splits make, behind the replicas that start of them.
//!
//! A replica hands a new shard on in memory, and the node starts its own of
//! that at once: a large shard takes long to write, and serves nobody
//! meanwhile. A thread of the node's writes it, and
//! [tells](oleaph_bft::Parted::tell) the replica that handed it on, which until then
//! keeps what makes the shard again on disk: a node that stops before starts
//! again from before the split, and is handed the shard anew.
//!
//! The thread keeps them in the order they were made, and none that came of
//! one it could not keep: so every shard kept came of a chartered one or of one
//! kept.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;

use oleaph_bft::Fate;
use oleaph_hands::give_way;
use oleaph_net::{Birth, Births};
use oleaph_shard::ShardId;
use parking_lot::Mutex;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::keep;

/// Where a node keeps the shards that splits made or that it adopted, and
/// which are not there yet.
#[derive(Debug, Clone, Default)]
pub struct Cradles {
    dir: PathBuf,
    due: Arc<Mutex<BTreeSet<ShardId>>>,
}

impl From<PathBuf> for Cradles {
    /// Those in the directory `dir`, beside the replicas' journals.
    fn from(dir: PathBuf) -> Self {
        Self {
            dir,
            due: Arc::default(),
        }
    }
}

impl Cradles {
    /// Where they are.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Whether `shard` was handed on and is not on disk yet: it may never be,
    /// until the node starts again.
    #[must_use]
    pub fn owe(&self, shard: ShardId) -> bool {
        self.due.lock().contains(&shard)
    }

    /// Notes that `shard` was handed on, and is yet to be kept.
    pub(super) fn expect(&self, shard: ShardId) {
        let _new = self.due.lock().insert(shard);
    }

    /// Keeps `birth`, and tells what became of it.
    fn keep(&self, birth: &Birth) -> io::Result<()> {
        let kept = if self.owe(birth.from()) {
            Err(io::Error::other("the shard it came of is not kept"))
        } else {
            keep(&self.dir, birth)
        };
        if kept.is_ok() {
            let _due = self.due.lock().remove(&birth.parted().shard());
        }
        let fate = kept.as_ref().map_or(Fate::Lost, |()| Fate::Kept);
        birth.parted().tell(fate);
        kept
    }
}

/// A new shard for the node to start a replica of, or why one could not be
/// kept.
pub type Born = io::Result<Birth>;

/// What takes the new shards of a node's replicas.
#[derive(Debug)]
pub struct Nursery {
    cradles: Cradles,
    /// To the thread that keeps them.
    queue: mpsc::Sender<Birth>,
    /// To the node, which starts replicas of them.
    born: UnboundedSender<Born>,
}

impl Nursery {
    /// One that keeps them in `cradles`, and hands them to who receives.
    ///
    /// Its thread ends once the nursery is dropped and all are kept.
    ///
    /// # Errors
    ///
    /// When the thread cannot start.
    pub fn open(cradles: Cradles) -> io::Result<(Self, UnboundedReceiver<Born>)> {
        let (queue, queued) = mpsc::channel::<Birth>();
        let (born, borne) = unbounded_channel();
        let (within, failed) = (cradles.clone(), born.clone());
        let keeps = move || {
            give_way();
            let kept = queued.into_iter().map(|birth| within.keep(&birth));
            for error in kept.filter_map(Result::err) {
                // Nobody listens any more once the node stops.
                drop(failed.send(Err(error)));
            }
        };
        let name = "oleaph-births".to_owned();
        let _detached = thread::Builder::new().name(name).spawn(keeps)?;
        let nursery = Self {
            cradles,
            queue,
            born,
        };
        Ok((nursery, borne))
    }
}

impl Births for Nursery {
    fn take(&self, birth: Birth) {
        self.cradles.expect(birth.parted().shard());
        // What nobody takes is dropped, which tells that it is lost.
        drop(self.born.send(Ok(birth.clone())));
        drop(self.queue.send(birth));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::time::UNIX_EPOCH;

    use oleaph_bft::Domain;
    use oleaph_net::{Birth, Births as _};
    use oleaph_shard::ShardId;

    use super::super::tests::birth;
    use super::super::{BORN, KEYS, Removed, kept, path};
    use super::{Cradles, Nursery};

    /// The shards kept in `dir`.
    fn shards(dir: &Path) -> Vec<u64> {
        let (kept, unread) = kept(dir).unwrap();
        assert!(unread.is_empty(), "{unread:?}");
        kept.iter().map(|kept| kept.shard().get()).collect()
    }

    /// `birth`, as if shard `from` had handed it on.
    fn of(from: u64, birth: &Birth) -> Birth {
        Birth::new(ShardId::new(from), birth.parted().clone())
    }

    #[test]
    fn a_nursery_hands_each_shard_on_and_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let bft = dir.path().join("bft");
        let cradles = Cradles::from(bft.clone());
        assert_eq!(cradles.dir(), bft);
        let (nursery, mut born) = Nursery::open(cradles.clone()).unwrap();
        for id in [8, 9] {
            nursery.take(birth(id, "1"));
            assert_eq!(born.blocking_recv().unwrap().unwrap(), birth(id, "1"));
        }
        drop(nursery);
        assert!(born.blocking_recv().is_none(), "its thread kept all");
        assert_eq!(shards(&bft), [8, 9]);
        assert!(!cradles.owe(ShardId::new(8)));
    }

    #[test]
    fn a_shard_that_cannot_be_kept_is_told_of_and_so_is_what_comes_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let bft = dir.path().join("bft");
        // Its keys have no place.
        fs::create_dir_all(&bft).unwrap();
        fs::write(path(&bft, ShardId::new(8), KEYS), b"in the way").unwrap();
        let cradles = Cradles::from(bft.clone());
        let (nursery, mut born) = Nursery::open(cradles.clone()).unwrap();
        for birth in [birth(8, "1"), of(8, &birth(9, "1")), birth(10, "1")] {
            nursery.take(birth);
        }
        drop(nursery);
        let mut told = Vec::new();
        while let Some(born) = born.blocking_recv() {
            told.push(born.map(|birth| birth.parted().shard().get()));
        }
        let handed: Vec<_> = told.iter().flatten().copied().collect();
        assert_eq!(handed, [8, 9, 10]);
        assert_eq!(told.len(), 5, "and two failed: {told:?}");
        assert_eq!(shards(&bft), [10]);
        let owed = [8, 9, 10].map(|shard| cradles.owe(ShardId::new(shard)));
        assert_eq!(owed, [true, true, false]);
    }

    #[test]
    fn a_shard_the_node_deleted_is_not_kept_again() {
        let dir = tempfile::tempdir().unwrap();
        let bft = dir.path().join("bft");
        fs::create_dir_all(&bft).unwrap();
        let shard = ShardId::new(8);
        let removed = Removed::new(shard, Domain::new([1; 32]), UNIX_EPOCH);
        removed.note(&bft).unwrap();
        let cradles = Cradles::from(bft.clone());
        cradles.keep(&birth(8, "1")).unwrap();
        assert!(!path(&bft, shard, BORN).exists());
    }
}
