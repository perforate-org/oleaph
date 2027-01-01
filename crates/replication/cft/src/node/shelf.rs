//! The way from the core to the replica's shelf, where stretches of its log
//! wait that followers need yet and memory has no room for: a thread of its
//! own, or, for a replica that something else paces, the replica itself, at
//! once.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};

use oleaph_codec::{DecodeError, Reader};
use oleaph_wal::disk::{Room, Scratch};

use crate::core::{Lot, Stow, Unshelved};
use crate::log::{Entry, Log};

use super::Stopped;

/// How many bytes go into a file before the next begins: a file is gone once
/// nothing in it is needed.
const FILE: u64 = 256 << 20;

/// How many hundredths of the disk the shelf leaves free at least: the
/// replica's log and state need them more.
const LEAVES: u64 = 10;

/// How many bytes the shelf takes at least, if the disk has them.
const LEAST: u64 = 1 << 30;

/// What came of a job.
#[derive(Debug)]
pub(super) enum Shelved {
    /// Whether the shelf took the stretch.
    Put(Lot, Result<(), Unshelved>),
    /// The stretch it was asked for, if it could be read.
    Got(Lot, Result<Vec<Entry>, Unshelved>),
}

/// A stretch on the shelf.
#[derive(Debug)]
struct Held {
    file: Arc<Scratch>,
    at: u64,
    len: usize,
    /// Its file says nothing that this does not vouch for: what is read goes
    /// to other replicas as the log.
    hash: blake3::Hash,
}

/// Files in a directory with stretches of a log. They are gone once the
/// replica is.
#[derive(Debug)]
pub(super) struct Shelf {
    /// Where the files go, if there may be any.
    dir: Option<PathBuf>,
    /// The room of the disk that a directory is on.
    room: fn(&Path) -> Option<Room>,
    held: BTreeMap<Lot, Held>,
    /// How many bytes they take.
    bytes: u64,
    /// The file that the next stretch goes into, and what it has.
    file: Option<(Arc<Scratch>, u64)>,
}

/// Whether a disk with so much `room` has none for the shelf.
const fn scarce(room: Room) -> bool {
    room.lacks(LEAVES) > 0
}

/// As many bytes as `len` is.
fn wide(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

impl Shelf {
    /// An empty one in `dir`, or one that takes nothing.
    pub(super) const fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            room: Room::of,
            held: BTreeMap::new(),
            bytes: 0,
            file: None,
        }
    }

    /// Does as `stow` says, and tells what came of it. It takes no more than
    /// `most` bytes in all, or [`LEAST`].
    pub(super) fn serve(&mut self, stow: Stow, most: u64) -> Option<Shelved> {
        match stow {
            Stow::Put(name, log) => {
                let put = self.put(name, &log, most.max(LEAST));
                Some(Shelved::Put(name, put.map_err(|_| Unshelved)))
            }
            Stow::Get(name) => {
                let got = self.get(name);
                Some(Shelved::Got(name, got.map_err(|_| Unshelved)))
            }
            Stow::DropThrough(last) => {
                self.drop_through(last);
                None
            }
        }
    }

    /// Takes `log` as `name`, unless it would hold more than `most` bytes
    /// then, or leave too little of the disk.
    fn put(&mut self, name: Lot, log: &Log, most: u64) -> io::Result<()> {
        let dir = self.dir.as_ref().ok_or(io::ErrorKind::Unsupported)?;
        let mut bytes = Vec::new();
        Entry::encode_all(log.after(log.start()), &mut bytes)?;
        let after = self.bytes.saturating_add(wide(bytes.len()));
        if after > most || (self.room)(dir).is_some_and(scarce) {
            return Err(io::ErrorKind::StorageFull.into());
        }
        let (file, had) = match self.file.take().filter(|(_, had)| *had < FILE) {
            Some(open) => open,
            None => (Arc::new(Scratch::within(dir)?), 0),
        };
        let at = file.add(&bytes)?;
        self.file = Some((Arc::clone(&file), had.saturating_add(wide(bytes.len()))));
        let held = Held {
            file,
            at,
            len: bytes.len(),
            hash: blake3::hash(&bytes),
        };
        self.bytes = after;
        let _new = self.held.insert(name, held);
        Ok(())
    }

    fn get(&self, name: Lot) -> io::Result<Vec<Entry>> {
        let held = self.held.get(&name).ok_or(io::ErrorKind::NotFound)?;
        let bytes = held.file.read(held.at, held.len)?;
        if blake3::hash(&bytes) != held.hash {
            return Err(io::Error::other(DecodeError::Invalid));
        }
        let mut reader = Reader::new(&bytes);
        let mut entries = Vec::new();
        Entry::decode_all(&mut reader, &mut entries).map_err(io::Error::other)?;
        Ok(entries)
    }

    fn drop_through(&mut self, last: Lot) {
        let kept = self.held.split_off(&last);
        for (name, held) in std::mem::replace(&mut self.held, kept) {
            debug_assert!(name < last, "they go in order");
            self.bytes = self.bytes.saturating_sub(wide(held.len));
        }
        if let Some(held) = self.held.remove(&last) {
            self.bytes = self.bytes.saturating_sub(wide(held.len));
        }
        if self.held.is_empty() {
            self.file = None;
        }
    }
}

/// What the shelf is to do, and the most bytes it may hold then.
pub(super) type Job = (Stow, u64);

/// Who keeps a replica's shelf.
pub(super) enum Shelver {
    /// The replica, at once, under its lock.
    AtOnce(Shelf),
    /// The shelf's thread, until the replica closes the way to it.
    Thread(Option<Sender<Job>>),
}

impl Shelver {
    /// Hands it `job`, and tells what came of it if that is known at once.
    pub(super) fn hand(&mut self, job: Job) -> Result<Option<Shelved>, Stopped> {
        match self {
            Self::AtOnce(own) => {
                let (stow, most) = job;
                Ok(own.serve(stow, most))
            }
            Self::Thread(None) => Ok(None),
            Self::Thread(Some(jobs)) => {
                jobs.send(job).map_err(|_| Stopped::Panicked)?;
                Ok(None)
            }
        }
    }

    /// Lets its thread end once it did what it was handed.
    pub(super) fn close(&mut self) {
        if let Self::Thread(jobs) = self {
            drop(jobs.take());
        }
    }
}

/// The shelf's thread: does each job it is handed with `shelf`, and has
/// `shelved` tell the replica what came of it, until the replica closes the
/// way to it.
pub(super) fn serve(mut shelf: Shelf, handed: &Receiver<Job>, shelved: impl Fn(Shelved)) {
    while let Ok((stow, most)) = oleaph_idle::next(handed) {
        if let Some(told) = shelf.serve(stow, most) {
            shelved(told);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};

    use super::{FILE, LEAST, Room, Shelf, Shelved, Shelver, Stopped, scarce, serve};
    use crate::core::{Lot, Stow};
    use crate::log::{Base, Entry, Log, Payload};
    use crate::position::Term;

    /// An entry of `bytes`, each `fill`.
    fn entry(fill: u8, bytes: usize) -> Entry {
        Entry::new(Term::new(1), Payload::Command(vec![fill; bytes].into()))
    }

    /// An empty one in `dir`, on a disk with room, whatever that has here.
    fn roomy(dir: &tempfile::TempDir) -> Shelf {
        Shelf {
            room: |_| None,
            ..Shelf::new(Some(dir.path().to_owned()))
        }
    }

    fn put(shelf: &mut Shelf, name: Lot, entry: Entry, most: u64) -> bool {
        let log = Arc::new(Log::new(Base::default(), vec![entry]));
        match shelf.serve(Stow::Put(name, log), most) {
            Some(Shelved::Put(told, put)) if told == name => put.is_ok(),
            other => panic!("{other:?}"),
        }
    }

    fn got(shelf: &mut Shelf, name: Lot) -> Option<Vec<Entry>> {
        match shelf.serve(Stow::Get(name), 0) {
            Some(Shelved::Got(told, got)) if told == name => got.ok(),
            other => panic!("{other:?}"),
        }
    }

    /// The first names.
    fn names<const N: usize>() -> [Lot; N] {
        std::array::from_fn(|at| Lot::nth(u64::try_from(at).unwrap()))
    }

    #[test]
    fn a_shelf_gives_back_what_it_took_until_that_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut shelf = roomy(&dir);
        let names: [Lot; 4] = names();
        for (name, fill) in names.into_iter().zip(1..) {
            assert!(put(&mut shelf, name, entry(fill, 100), 0));
        }
        assert_eq!(got(&mut shelf, names[2]), Some(vec![entry(3, 100)]));
        let bytes = shelf.bytes;
        assert!(shelf.serve(Stow::DropThrough(names[1]), 0).is_none());
        assert_eq!(shelf.bytes.saturating_mul(2), bytes);
        assert_eq!(got(&mut shelf, names[1]), None);
        assert_eq!(got(&mut shelf, names[2]), Some(vec![entry(3, 100)]));
        assert!(shelf.serve(Stow::DropThrough(names[3]), 0).is_none());
        assert_eq!((shelf.bytes, shelf.file.is_some()), (0, false));
    }

    #[test]
    fn a_shelf_gives_nothing_back_that_its_file_changed() {
        let dir = tempfile::tempdir().unwrap();
        let mut shelf = roomy(&dir);
        let [name, next] = names();
        assert!(put(&mut shelf, name, entry(1, 100), 0));
        assert!(put(&mut shelf, next, entry(2, 100), 0));
        let at = shelf.held[&next].at;
        shelf.held.get_mut(&name).unwrap().at = at;
        assert_eq!(got(&mut shelf, name), None);
        assert_eq!(got(&mut shelf, next), Some(vec![entry(2, 100)]));
    }

    #[test]
    fn a_shelf_takes_no_more_than_it_may() {
        let dir = tempfile::tempdir().unwrap();
        let mut shelf = roomy(&dir);
        let [name, next] = names();
        assert!(put(&mut shelf, name, entry(1, 100), 0));
        let one = std::mem::replace(&mut shelf.bytes, LEAST);
        shelf.bytes = LEAST - one + 1;
        assert!(!put(&mut shelf, next, entry(1, 100), 0));
        shelf.bytes = LEAST - one;
        assert!(put(&mut shelf, next, entry(1, 100), 0), "up to the last");
        assert!(put(&mut shelf, name, entry(1, 100), 2 * LEAST));
        shelf.bytes = 0;
        // A full file is not added to.
        shelf.file.as_mut().unwrap().1 = FILE;
        assert!(put(&mut shelf, next, entry(2, 100), 0));
        assert_eq!(shelf.held[&next].at, 0, "in a file of its own");
        let mut none = Shelf::new(None);
        assert!(!put(&mut none, name, entry(1, 1), u64::MAX));
    }

    #[test]
    fn a_shelf_leaves_a_tenth_of_the_disk() {
        assert!(!scarce(Room::new(100, 1_000)));
        assert!(scarce(Room::new(99, 1_000)));
        let dir = tempfile::tempdir().unwrap();
        let mut shelf = roomy(&dir);
        let [name, next] = names();
        assert!(put(&mut shelf, name, entry(1, 100), 0));
        shelf.room = |_| Some(Room::new(99, 1_000));
        assert!(!put(&mut shelf, next, entry(1, 100), 0));
    }

    #[test]
    fn a_thread_keeps_the_shelf_until_nobody_can_ask_it() {
        let dir = tempfile::tempdir().unwrap();
        let shelf = roomy(&dir);
        let [name, _next] = names();
        let log = Arc::new(Log::new(Base::default(), vec![entry(1, 100)]));
        let (jobs, handed) = mpsc::channel();
        let mut shelver = Shelver::Thread(Some(jobs));
        for stow in [Stow::Put(name, log), Stow::Get(name)] {
            assert!(matches!(shelver.hand((stow, 0)), Ok(None)), "it is told");
        }
        shelver.close();
        assert!(matches!(shelver.hand((Stow::Get(name), 0)), Ok(None)));
        let (tell, told) = mpsc::channel();
        serve(shelf, &handed, |shelved| tell.send(shelved).unwrap());
        assert!(matches!(told.try_recv(), Ok(Shelved::Put(of, Ok(()))) if of == name));
        let got = told.try_recv();
        assert!(matches!(got, Ok(Shelved::Got(_, Ok(entries))) if entries == [entry(1, 100)]));
        assert!(told.try_recv().is_err(), "and nothing else");
        drop(handed);
        let (closed, _) = mpsc::channel();
        let gone = Shelver::Thread(Some(closed)).hand((Stow::Get(name), 0));
        assert!(matches!(gone, Err(Stopped::Panicked)));
    }
}
