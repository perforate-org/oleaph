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
use super::herald::Heralds;
use crate::config::Drive;
use crate::layout::Home;

/// The first state of a shard a split made, as of the split: what the
/// seed sown for it decodes to.
pub(super) type Start = (Held, ShardStateOn<AnyMedium>);

/// The first states of the shards splits made here whose replicas have
/// not opened yet. A replica that opens on its seed takes its state from
/// here as it is, where decoding the seed would build it again key by
/// key. Clones share them; a restart forgets them, and the seeds stand in.
///
/// It also writes the seeds of states in memory, on a thread of their
/// own: encoding one takes as long as the half is large, and the state's
/// lock, which reads wait for, need not be held meanwhile.
#[derive(Debug, Clone)]
pub(crate) struct Nursery {
    starts: Arc<Mutex<BTreeMap<ShardId, Start>>>,
    /// The new shards whose replicas here stand for election as soon as
    /// they first open: this node led the splits that make them.
    standing: Arc<Mutex<BTreeSet<ShardId>>>,
    sowing: Arc<Sowing>,
    planting: Arc<OnceLock<Planting>>,
    drive: Drive,
}

/// Writes every seed before the split that sows it applies, as on a
/// deterministic simulation's runtime.
impl Default for Nursery {
    fn default() -> Self {
        Self::driven(Drive::Runtime)
    }
}

impl Nursery {
    /// A nursery for replicas driven by `drive`: replicas on threads of
    /// their own write seeds on threads of their own too; those on a
    /// runtime, which owns the time, write them before the split applies.
    pub(crate) fn driven(drive: Drive) -> Self {
        Self {
            starts: Arc::default(),
            standing: Arc::default(),
            sowing: Arc::default(),
            planting: Arc::default(),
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
    pub(super) fn keep(&self, shard: ShardId, start: Start) {
        drop(self.starts.lock().insert(shard, start));
    }

    /// Keeps `start` as the first state of `shard`, which the split at
    /// `index` made, and writes its seed at `home`, on a thread of its own
    /// when the state can be shared. Once the seed is written, what
    /// [`Nursery::planting`] set is called.
    pub(super) fn sow(
        &self,
        home: &Home,
        shard: ShardId,
        index: Index,
        start: Start,
    ) -> io::Result<()> {
        let (held, state) = &start;
        let aside = match self.drive {
            Drive::Threads => state.share_in_memory(),
            Drive::Runtime => None,
        };
        let Some(copy) = aside else {
            home.sow_state(shard, held, state)
                .map_err(crate::Error::into_io)?;
            self.keep(shard, start);
            return Ok(());
        };
        let held = held.clone();
        self.keep(shard, start);
        self.sowing.begin(shard, index);
        let nursery = self.clone();
        let home = home.clone();
        let spawned = thread::Builder::new()
            .name("sow".to_owned())
            .spawn(move || nursery.write_seed(&home, shard, &(held, copy)));
        if let Err(error) = spawned {
            self.sowing.ended(shard, Fate::Failed);
            return Err(error);
        }
        Ok(())
    }

    /// Writes the seed of `start` for `shard` at `home`, and says how that
    /// went.
    fn write_seed(&self, home: &Home, shard: ShardId, start: &Start) {
        let (held, state) = start;
        let written = home.sow_state(shard, held, state);
        match written {
            Ok(()) => {
                self.sowing.ended(shard, Fate::Written);
                if let Some(planting) = self.planting.get() {
                    (planting.0)();
                }
            }
            Err(_) => self.sowing.ended(shard, Fate::Failed),
        }
    }

    /// Calls `plant` each time a seed written on its own thread is in
    /// place, for the store to plant it. Only the first call counts.
    pub(crate) fn planting(&self, plant: impl Fn() + Send + Sync + 'static) {
        let _set = self.planting.set(Planting(Box::new(plant)));
    }

    /// Whether the seed of `shard` is being written on its own thread.
    pub(crate) fn sowing(&self, shard: ShardId) -> bool {
        self.sowing.is_pending(shard)
    }

    /// Waits until the seed of `shard` is written, if one is being.
    ///
    /// # Errors
    ///
    /// When writing it failed.
    pub(crate) fn sown(&self, shard: ShardId) -> io::Result<()> {
        self.sowing.wait_for(shard)
    }

    /// Waits until the seeds of the splits at or before `at` are written:
    /// an image of the state past a split stands in for the log that
    /// holds it, and so for the split, which sows again when it applies
    /// again.
    ///
    /// # Errors
    ///
    /// When writing one failed.
    pub(super) fn sown_through(&self, at: Index) -> io::Result<()> {
        self.sowing.wait_through(at)
    }

    /// The first state kept for `shard`, taken out.
    pub(super) fn take(&self, shard: ShardId) -> Option<Start> {
        self.starts.lock().remove(&shard)
    }

    /// Forgets the first state kept for `shard`: its replica opens on
    /// what its home holds, which is not that state's seed alone.
    pub(crate) fn forget(&self, shard: ShardId) {
        drop(self.take(shard));
    }
}

/// The seeds being written on threads of their own, by shard, each with
/// the entry of the split that sows it.
#[derive(Debug, Default)]
struct Sowing {
    pending: Mutex<BTreeMap<ShardId, (Index, Fate)>>,
    ended: Condvar,
}

impl Sowing {
    /// Notes that the seed of `shard`, which the split at `index` sows,
    /// is being written.
    fn begin(&self, shard: ShardId, index: Index) {
        let _before = self.pending.lock().insert(shard, (index, Fate::Writing));
    }

    /// Whether the seed of `shard` is being written, or failed to be.
    fn is_pending(&self, shard: ShardId) -> bool {
        self.pending.lock().contains_key(&shard)
    }

    /// Waits until the seed of `shard` is written, if one is being.
    fn wait_for(&self, shard: ShardId) -> io::Result<()> {
        self.wait(|pending| pending.get(&shard).map(|(_, fate)| *fate))
    }

    /// Waits until the seeds of the splits at or before `at` are written.
    fn wait_through(&self, at: Index) -> io::Result<()> {
        self.wait(|pending| {
            let through = pending.values().filter(|(index, _)| *index <= at);
            // A failed seed fails it at once; one being written waits.
            through
                .map(|(_, fate)| *fate)
                .max_by_key(|fate| match fate {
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
                if let Some((_, was)) = pending.get_mut(&shard) {
                    *was = fate;
                }
            }
        }
        let _woken = self.ended.notify_all();
    }

    /// Waits while `blocking` finds a seed still being written among the
    /// pending ones.
    fn wait(
        &self,
        blocking: impl Fn(&BTreeMap<ShardId, (Index, Fate)>) -> Option<Fate>,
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

/// Where a replica's state opens: its home, the nursery where its splits
/// keep the first states of the shards they make, and the heralds that
/// pass on what its apps publish.
#[derive(Debug, Clone)]
pub(crate) struct Ground {
    home: Home,
    nursery: Nursery,
    heralds: Heralds,
}

impl Ground {
    /// The ground of a replica at `home`, whose splits keep their new
    /// shards' first states in `nursery`, and whose apps publish through
    /// `heralds`.
    pub(crate) const fn new(home: Home, nursery: Nursery, heralds: Heralds) -> Self {
        Self {
            home,
            nursery,
            heralds,
        }
    }

    /// Where the replica lives.
    pub(crate) const fn home(&self) -> &Home {
        &self.home
    }

    /// What the replica of `shard` does at once when it first opens on its
    /// seed (see [`Nursery::sprout`]).
    pub(crate) fn sprout(&self, shard: ShardId) -> Sprout {
        self.nursery.sprout(shard)
    }

    /// Its home, nursery and heralds.
    pub(super) fn into_parts(self) -> (Home, Nursery, Heralds) {
        (self.home, self.nursery, self.heralds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_waits_only_for_the_seeds_of_splits_it_covers() {
        let nursery = Nursery::default();
        let (early, late) = (ShardId::new(5), ShardId::new(6));
        nursery.sowing.begin(late, Index::new(9));
        nursery.sowing.begin(early, Index::new(4));
        nursery.sowing.ended(early, Fate::Written);
        assert!(!nursery.sowing(early), "nothing to wait for");
        nursery.sown_through(Index::new(8)).unwrap();
        nursery.sown(early).unwrap();
        nursery.sowing.ended(late, Fate::Failed);
        assert!(
            nursery.sown_through(Index::new(9)).is_err(),
            "a failed seed fails it"
        );
        assert!(nursery.sown(late).is_err());
        nursery.sown_through(Index::new(8)).unwrap();
    }

    #[test]
    fn a_waiter_wakes_once_the_seed_is_written() {
        let nursery = Nursery::default();
        let shard = ShardId::new(5);
        nursery.sowing.begin(shard, Index::new(3));
        let writer = nursery.clone();
        let wrote = thread::spawn(move || writer.sowing.ended(shard, Fate::Written));
        nursery.sown_through(Index::new(3)).unwrap();
        wrote.join().unwrap();
        assert!(!nursery.sowing(shard));
    }

    #[test]
    fn only_the_shard_a_split_here_stands_for_sprouts_to_stand_and_once() {
        let nursery = Nursery::default();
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
        let nursery = Nursery::default();
        nursery.planting(|| ());
        assert!(format!("{nursery:?}").contains("Planting"), "{nursery:?}");
    }
}
