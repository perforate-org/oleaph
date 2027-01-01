//! The first states of the shards a split made on this node, kept in
//! memory beside the seeds sown for them until their replicas open, and
//! the seeds being written meanwhile.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::sync::{Arc, OnceLock};
use std::thread;

use oleaph_cft::{Index, Sprout};
use oleaph_shard::{ShardId, ShardStateOn};
use oleaph_storage::AnyMedium;
use parking_lot::{Condvar, Mutex};

use super::Held;
use crate::config::Drive;
use crate::layout::{Home, Origin, Planted};

/// The machine of a shard whose first state is in pages: its replica opens on
/// it, and until then it is the one that knows where the pages are.
pub(crate) trait InPages: Clone + Send + 'static {
    /// Checkpoints its pages, which a split made, and has them be the seed
    /// of its shard, or the state in its replica's home if that opened
    /// meanwhile. Nothing is left to do once the replica did it itself, or
    /// holds another state.
    fn sow(&self) -> io::Result<()>;

    /// Moves its pages, checkpointed as the seed of its shard, into its home,
    /// unless they are there, or not checkpointed yet.
    fn plant(&self) -> crate::Result<Planted>;

    /// Whether its pages are in its home, where it opens on them.
    fn is_at_home(&self) -> bool;
}

/// The first state of a shard a split made.
#[derive(Debug)]
pub(super) enum Start<P> {
    /// In memory, as of the split: what the seed sown for it decodes to.
    InMemory(Box<(Held, ShardStateOn<AnyMedium>)>),
    /// In pages, which its first checkpoint makes its seed: the machine that
    /// its replica opens on, and takes that checkpoint of meanwhile.
    InPages(P),
}

/// The first states of the shards splits made here whose replicas have
/// not opened yet. A replica that opens on its seed takes its state from
/// here as it is, where decoding the seed would build it again key by
/// key. Clones share them; a restart forgets them, and the seeds stand in.
///
/// It also writes the seeds, on a thread of their
/// own: writing one takes as long as the half is large, and neither the
/// state's lock, which reads wait for, nor the new shard need wait for that.
/// Its replica opens on the state kept here as soon as this node's disk holds
/// the split ([`Nursery::retained`]). Should the node stop
/// before the seed is there, the split applies again and makes it again:
/// the log that holds the split outlives the seed being written
/// ([`Nursery::sown_through`]).
#[derive(Debug, Clone)]
pub(crate) struct Nursery<P> {
    starts: Arc<Mutex<BTreeMap<ShardId, Start<P>>>>,
    /// The new shards whose replicas here stand for election as soon as
    /// they first open: this node led the splits that make them.
    standing: Arc<Mutex<BTreeSet<ShardId>>>,
    sowing: Arc<Sowing>,
    planting: Arc<OnceLock<Planting>>,
    /// The seeds to write that no thread does: see [`Nursery::write_later`].
    later: Arc<Mutex<Vec<Seedling<P>>>>,
    drive: Drive,
}

/// A seed to write, of a shard's first state.
#[derive(Debug)]
enum Seedling<P> {
    /// A copy of the state in memory, and the home of the replica whose split
    /// makes it.
    InMemory(Home, ShardId, Box<(Held, ShardStateOn<AnyMedium>)>),
    /// The state in pages, wherever it went since.
    InPages(ShardId, P),
}

impl<P: InPages> Nursery<P> {
    /// A nursery for replicas driven by `drive`: replicas on threads of
    /// their own write seeds on threads of their own too; those on a
    /// runtime, which owns the time, write them when it says so
    /// ([`Nursery::write_later`]).
    pub(crate) fn driven(drive: Drive) -> Self {
        Self {
            starts: Arc::default(),
            standing: Arc::default(),
            sowing: Arc::default(),
            planting: Arc::default(),
            later: Arc::default(),
            drive,
        }
    }

    /// Has the replica here of `shard`, which a split this node leads
    /// makes, stand for election as soon as it first opens.
    pub(crate) fn stand(&self, shard: ShardId) {
        let _new: bool = self.standing.lock().insert(shard);
    }

    /// Takes back [`Nursery::stand`]: the split did not happen.
    pub(crate) fn sit(&self, shard: ShardId) {
        let _was: bool = self.standing.lock().remove(&shard);
    }

    /// What the replica of `shard` does at once when it first opens on its
    /// seed: it stands if [`Nursery::stand`] said so, and votes anyway.
    pub(crate) fn sprout(&self, shard: ShardId) -> Sprout {
        if self.standing.lock().remove(&shard) {
            Sprout::Stands
        } else {
            Sprout::Votes
        }
    }

    /// Keeps `start` as the first state of `shard`, whose seed is sown.
    pub(super) fn keep(&self, shard: ShardId, start: Start<P>) {
        drop(self.starts.lock().insert(shard, start));
    }

    /// Keeps `start` as the first state of `shard`, which the split
    /// `origin` made, unless its home holds one already, and writes its seed at `home`: beside the shard's other
    /// work when the state can be shared and a store waits to plant it. What
    /// [`Nursery::planting`] set is called once the disk holds the split, for
    /// the replica to open, and again once the seed is written.
    pub(super) fn sow(
        &self,
        home: &Home,
        shard: ShardId,
        origin: Origin,
        start: Start<P>,
    ) -> io::Result<()> {
        let seedling = match &start {
            Start::InMemory(first) => {
                let (held, state) = &**first;
                let copy = Box::new((held.clone(), state.share()));
                Seedling::InMemory(home.clone(), shard, copy)
            }
            Start::InPages(machine) => Seedling::InPages(shard, machine.clone()),
        };
        // A half whose home holds a state goes on from that one: the split
        // applies again, and its log need not go back to here.
        if home.beside(shard).holds_state() {
            self.forget(shard);
        } else {
            self.keep(shard, start);
        }
        self.sowing.begin(shard, origin);
        match self.drive {
            Drive::Threads => {
                let nursery = self.clone();
                let _writing = thread::Builder::new()
                    .name("sow".to_owned())
                    .spawn(move || nursery.write_seed(seedling))?;
            }
            Drive::Runtime if self.planting.get().is_some() => self.later.lock().push(seedling),
            Drive::Runtime => {
                self.write_seed(seedling);
                self.sowing.wait_for(shard)?;
            }
        }
        Ok(())
    }

    /// Writes the seeds left to write, where no thread of their own does, and
    /// again those that could not be written. A
    /// runtime that owns the time calls it some time after the splits;
    /// whoever waits for a seed does so at once.
    pub(crate) fn write_later(&self) {
        let later = std::mem::take(&mut *self.later.lock());
        // One in pages waits for those of the splits of its own shard, which
        // came after it.
        for seedling in later.into_iter().rev() {
            self.write_seed(seedling);
        }
    }

    /// Calls what [`Nursery::planting`] set.
    fn plant(&self) {
        if let Some(planting) = self.planting.get() {
            (planting.0)();
        }
    }

    /// The shards whose first states are here to open on, and whose seeds are
    /// being written, each with the split that makes it.
    pub(crate) fn unseeded(&self) -> Vec<(ShardId, Origin)> {
        let mut unseeded = self.sowing.repeatable();
        let starts = self.starts.lock();
        unseeded.retain(|(shard, _)| starts.contains_key(shard));
        unseeded
    }

    /// Learns that this node's disk holds the log of `by` up to `through`:
    /// the shards that its splits up to there made can open before their
    /// seeds are written, since those splits would make them again.
    pub(super) fn retained(&self, by: ShardId, through: Index) {
        if self.sowing.retained(by, through) {
            self.plant();
        }
    }

    /// Writes a seed, and says how that went. One that cannot be written is
    /// kept, for whoever needs it to be there to try again.
    fn write_seed(&self, seedling: Seedling<P>) {
        let (shard, written) = match &seedling {
            Seedling::InMemory(home, shard, first) => {
                let (held, state) = &**first;
                let sown = home.sow_state(*shard, held, state);
                (*shard, sown.map_err(crate::Error::into_io))
            }
            Seedling::InPages(shard, machine) => (*shard, machine.sow()),
        };
        if written.is_ok() {
            self.sowing.ended(shard, Fate::Written);
        } else {
            self.later.lock().push(seedling);
            self.sowing.ended(shard, Fate::Failed);
        }
        self.plant();
    }

    /// Calls `plant` each time a new shard's first state can be opened on,
    /// for the store to open its replica, and each time a seed written beside the
    /// shards' other work is in place, for the store to plant it. Only the
    /// first call counts.
    pub(crate) fn planting(&self, plant: impl Fn() + Send + Sync + 'static) {
        let _set = self.planting.set(Planting(Box::new(plant)));
    }

    /// Whether the seed of `shard` is not written yet, or could not be.
    pub(crate) fn sowing(&self, shard: ShardId) -> bool {
        self.sowing.is_pending(shard)
    }

    /// Whether the replica of `shard` will open on the state kept for it, and
    /// did not yet: not while its seed cannot be written.
    pub(crate) fn awaits(&self, shard: ShardId) -> bool {
        self.starts.lock().contains_key(&shard) && !self.sowing.failed(shard)
    }

    /// Waits until the seed of `shard` is written, if one is being.
    ///
    /// # Errors
    ///
    /// When writing it failed.
    #[cfg(test)]
    pub(crate) fn sown(&self, shard: ShardId) -> io::Result<()> {
        self.write_later();
        self.sowing.wait_for(shard)
    }

    /// Waits until the seeds of the splits of `by` at or before `at` are
    /// written: an image of the state past a split stands in for the log that
    /// holds it, and so for the split, which sows again when it applies
    /// again.
    ///
    /// # Errors
    ///
    /// When writing one failed.
    pub(super) fn sown_through(&self, by: ShardId, at: Index) -> io::Result<()> {
        self.write_later();
        self.sowing.wait_through(by, at)
    }

    /// Whether the seeds of the splits of `by` at or before `at` are written.
    pub(super) fn is_sown_through(&self, by: ShardId, at: Index) -> bool {
        self.sowing.is_through(by, at)
    }

    /// Whether the replica of `shard` can open, at `home`, on the state kept
    /// for it, whose seed is not planted yet. It waits for the seed where the
    /// home holds a state, or is to keep its keys in pages and the split kept
    /// them in memory.
    pub(crate) fn opens(&self, shard: ShardId, home: &Home) -> bool {
        !home.holds_state()
            && match self.starts.lock().get(&shard) {
                None => false,
                Some(Start::InMemory(_)) => !home.pages().is_dir(),
                Some(Start::InPages(_)) => true,
            }
    }

    /// Moves the pages of the state kept for `shard`, now its seed, into its
    /// home, if there is one: whether they moved.
    pub(crate) fn plant_pages(&self, shard: ShardId) -> crate::Result<Planted> {
        let machine = match self.starts.lock().get(&shard) {
            Some(Start::InPages(machine)) => machine.clone(),
            Some(Start::InMemory(_)) | None => return Ok(Planted::Held),
        };
        machine.plant()
    }

    /// The first state kept for `shard`, taken out.
    pub(super) fn take(&self, shard: ShardId) -> Option<Start<P>> {
        self.starts.lock().remove(&shard)
    }

    /// The first state kept for `shard`, taken out for its replica to open on
    /// at `home`: once its seed is there, or the home says that it is to be.
    /// One in memory is forgotten where the home keeps its keys in pages.
    pub(super) fn take_for(&self, shard: ShardId, home: &Home) -> Option<Start<P>> {
        let start = self.take(shard)?;
        let opens = match &start {
            Start::InMemory(_) if home.pages().is_dir() => return None,
            Start::InMemory(_) => home.holds_snapshot() || home.is_unseeded(),
            Start::InPages(machine) => {
                machine.is_at_home() || (home.is_unseeded() && !home.holds_state())
            }
        };
        if opens {
            return Some(start);
        }
        self.keep(shard, start);
        None
    }

    /// Forgets the first state kept for `shard`: its replica opens on
    /// what its home holds, which is not that state's seed alone.
    pub(crate) fn forget(&self, shard: ShardId) {
        drop(self.take(shard));
    }
}

/// The seeds being written on threads of their own, by shard.
#[derive(Debug, Default)]
struct Sowing {
    pending: Mutex<BTreeMap<ShardId, Pending>>,
    ended: Condvar,
}

/// A seed being written.
#[derive(Debug, Clone, Copy)]
struct Pending {
    /// The split that sows it.
    origin: Origin,
    fate: Fate,
    split: Kept,
}

/// Whether a crash leaves a split in this node's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    InMemory,
    OnDisk,
}

impl Sowing {
    /// Notes that the seed of `shard`, which the split `origin` sows, is
    /// being written.
    fn begin(&self, shard: ShardId, origin: Origin) {
        let pending = Pending {
            origin,
            fate: Fate::Writing,
            split: Kept::InMemory,
        };
        let _before = self.pending.lock().insert(shard, pending);
    }

    /// Notes that the disk holds the log of `by` up to `through`: whether it
    /// did not hold one of the splits that make the shards before.
    fn retained(&self, by: ShardId, through: Index) -> bool {
        let mut new = false;
        for pending in self.pending.lock().values_mut() {
            if pending.split == Kept::InMemory && pending.origin.is_within(by, through) {
                pending.split = Kept::OnDisk;
                new = true;
            }
        }
        new
    }

    /// The shards whose seeds are being written and whose splits the disk
    /// holds, with those.
    fn repeatable(&self) -> Vec<(ShardId, Origin)> {
        let all = self.pending.lock();
        let kept = all.iter().filter(|(_, one)| one.split == Kept::OnDisk);
        let kept = kept.map(|(shard, one)| (*shard, one.origin)).collect();
        drop(all);
        kept
    }

    /// Whether no seed of the splits of `by` at or before `at` is pending.
    fn is_through(&self, by: ShardId, at: Index) -> bool {
        let pending = self.pending.lock();
        !pending.values().any(|seed| seed.origin.is_within(by, at))
    }

    /// Whether the seed of `shard` is being written, or failed to be.
    fn is_pending(&self, shard: ShardId) -> bool {
        self.pending.lock().contains_key(&shard)
    }

    /// Whether the seed of `shard` could not be written.
    fn failed(&self, shard: ShardId) -> bool {
        let pending = self.pending.lock();
        pending.get(&shard).map(|seed| seed.fate) == Some(Fate::Failed)
    }

    /// Waits until the seed of `shard` is written, if one is being.
    fn wait_for(&self, shard: ShardId) -> io::Result<()> {
        self.wait(|pending| pending.get(&shard).map(|seed| seed.fate))
    }

    /// Waits until the seeds of the splits of `by` at or before `at` are
    /// written.
    fn wait_through(&self, by: ShardId, at: Index) -> io::Result<()> {
        self.wait(|pending| {
            let through = pending
                .values()
                .filter(|seed| seed.origin.is_within(by, at));
            // A failed seed fails it at once; one being written waits.
            through.map(|seed| seed.fate).max_by_key(|fate| match fate {
                Fate::Written => 0_u8,
                Fate::Writing => 1,
                Fate::Failed => 2,
            })
        })
    }

    /// Notes that the seed of `shard` came to `fate`: a written one is no
    /// longer pending, a failed one stays, failing what waits for it.
    fn ended(&self, shard: ShardId, fate: Fate) {
        let mut pending = self.pending.lock();
        match fate {
            Fate::Written => drop(pending.remove(&shard)),
            Fate::Writing | Fate::Failed => {
                if let Some(seed) = pending.get_mut(&shard) {
                    seed.fate = fate;
                }
            }
        }
        let _woken = self.ended.notify_all();
    }

    /// Waits while `blocking` finds a seed still being written among the
    /// pending ones.
    fn wait(
        &self,
        blocking: impl Fn(&BTreeMap<ShardId, Pending>) -> Option<Fate>,
    ) -> io::Result<()> {
        let mut pending = self.pending.lock();
        loop {
            match blocking(&pending) {
                None | Some(Fate::Written) => return Ok(()),
                Some(Fate::Failed) => return Err(io::Error::other("a seed could not be written")),
                Some(Fate::Writing) => self.ended.wait(&mut pending),
            }
        }
    }
}

/// What became of a seed being written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Writing,
    Written,
    Failed,
}

/// What a nursery calls once a seed is written on its own thread.
struct Planting(Box<dyn Fn() + Send + Sync>);

impl fmt::Debug for Planting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Planting")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// None is in pages here.
    #[derive(Debug, Clone)]
    struct Nowhere;

    impl InPages for Nowhere {
        fn sow(&self) -> io::Result<()> {
            Ok(())
        }

        fn plant(&self) -> crate::Result<Planted> {
            Ok(Planted::Held)
        }

        fn is_at_home(&self) -> bool {
            true
        }
    }

    /// One whose replicas are on a runtime.
    fn nursery() -> Nursery<Nowhere> {
        Nursery::driven(Drive::Runtime)
    }

    const BY: ShardId = ShardId::new(4);

    /// A split of [`BY`] at `index` of its log.
    fn of(index: u64) -> Origin {
        Origin::new(BY, Index::new(index))
    }

    #[test]
    fn a_new_shard_opens_early_only_once_the_disk_holds_its_split() {
        let nursery = nursery();
        let shard = ShardId::new(5);
        nursery.sowing.begin(shard, of(3));
        assert!(!nursery.sowing.retained(BY, Index::new(2)), "not yet");
        assert!(!nursery.sowing.retained(shard, Index::new(3)), "another's");
        assert_eq!(nursery.sowing.repeatable(), []);
        assert!(nursery.sowing.retained(BY, Index::new(3)));
        assert!(!nursery.sowing.retained(BY, Index::new(3)), "told already");
        assert_eq!(nursery.sowing.repeatable(), [(shard, of(3))]);
        assert_eq!(nursery.unseeded(), [], "it holds no state to open on");
    }

    #[test]
    fn an_image_waits_for_no_seed_of_another_shard() {
        let nursery = nursery();
        nursery.sowing.begin(ShardId::new(5), of(3));
        nursery
            .sown_through(ShardId::new(6), Index::new(9))
            .unwrap();
    }

    #[test]
    fn an_image_waits_only_for_the_seeds_of_splits_it_covers() {
        let nursery = nursery();
        let (early, late) = (ShardId::new(5), ShardId::new(6));
        nursery.sowing.begin(late, of(9));
        nursery.sowing.begin(early, of(4));
        nursery.sowing.ended(early, Fate::Written);
        assert!(!nursery.sowing(early), "nothing to wait for");
        nursery.sown_through(BY, Index::new(8)).unwrap();
        nursery.sown(early).unwrap();
        nursery.sowing.ended(late, Fate::Failed);
        assert!(
            nursery.sown_through(BY, Index::new(9)).is_err(),
            "a failed seed fails it"
        );
        assert!(nursery.sown(late).is_err());
        assert!(nursery.sowing.failed(late) && !nursery.sowing.failed(early));
        nursery.sown_through(BY, Index::new(8)).unwrap();
    }

    #[test]
    fn a_waiter_wakes_once_the_seed_is_written() {
        let nursery = nursery();
        let shard = ShardId::new(5);
        nursery.sowing.begin(shard, of(3));
        let writer = nursery.clone();
        let wrote = thread::spawn(move || writer.sowing.ended(shard, Fate::Written));
        nursery.sown_through(BY, Index::new(3)).unwrap();
        wrote.join().unwrap();
        assert!(!nursery.sowing(shard));
    }

    #[test]
    fn only_the_shard_a_split_here_stands_for_sprouts_to_stand_and_once() {
        let nursery = nursery();
        let (led, other, unsplit) = (ShardId::new(5), ShardId::new(6), ShardId::new(7));
        nursery.stand(led);
        nursery.stand(unsplit);
        nursery.sit(unsplit);
        assert_eq!(nursery.sprout(other), Sprout::Votes, "led elsewhere");
        assert_eq!(nursery.sprout(unsplit), Sprout::Votes, "the split failed");
        assert_eq!(nursery.sprout(led), Sprout::Stands, "led here");
        assert_eq!(
            nursery.sprout(led),
            Sprout::Votes,
            "only when it first opens"
        );
    }

    #[test]
    fn a_nursery_shows_whom_it_tells_of_seeds() {
        let nursery = nursery();
        nursery.planting(|| ());
        assert!(format!("{nursery:?}").contains("Planting"), "{nursery:?}");
    }
}
