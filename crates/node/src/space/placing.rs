//! Where the replicas a node holds keep their keys: in memory, as far as the
//! node has room, and in pages on disk.
//!
//! The operator says which spans of a space lie in pages alone. Of all other
//! keys, memory holds as many as the node's [`Allowance`] lets it, together
//! with the ledgers of its BFT shards. Past that, the shard that holds the
//! most lets go of the keys that were not read or written of late, one by one,
//! until all have room again. Its pages keep every key.
//!
//! Where a replica keeps its keys is its own affair: other replicas of the
//! shard may keep them elsewhere, and no entry goes through the log for it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use oleaph_allowance::{Allowance, Share, Standing};
use oleaph_meta::{Moves, Registry};
use oleaph_net::{Replica, Store};
use oleaph_raft::Error;
use oleaph_shard::{ShardId, SpaceId};
use oleaph_storage::{Restrata, Room, Spans, Version};
use parking_lot::Mutex;

use super::{Unkept, held};

/// How often a round comes: often, for the keys written meanwhile take
/// memory past what they may.
pub const EVERY: Duration = Duration::from_secs(1);

/// Rounds of moving the keys of the replicas a node holds between memory and
/// pages, each off the node's loop.
#[derive(Debug)]
pub struct Placing {
    allowance: Allowance,
    orders: Orders,
    /// Where each replica stands, which a round takes along.
    places: Arc<Mutex<BTreeMap<ShardId, Place>>>,
    round: Option<tokio::task::JoinHandle<()>>,
}

impl Placing {
    /// Rounds that keep as many keys in memory as `allowance` allows them,
    /// with all others that have a share of it.
    #[must_use]
    pub fn within(allowance: Allowance) -> Self {
        Self {
            allowance,
            orders: Orders::default(),
            places: Arc::default(),
            round: None,
        }
    }

    /// Starts the next round, unless the last one goes on: it reads where
    /// the keys go, and moves them there a step at a time.
    /// What a round leaves where it was moves in the next.
    pub fn next(&mut self, store: &Store) {
        let goes_on = |round: &tokio::task::JoinHandle<()>| !round.is_finished();
        if self.round.as_ref().is_some_and(goes_on) {
            return;
        }
        if self.orders.follow(store).is_err() {
            return;
        }
        let replicas: Vec<(Arc<Replica>, Spans)> = held(store)
            .map(|replica| {
                let space = replica.read_local(|state| state.shard().space());
                let paged = self.orders.paged(space);
                (replica, paged)
            })
            .collect();
        let (allowance, places) = (self.allowance.clone(), Arc::clone(&self.places));
        self.round = Some(tokio::task::spawn_blocking(move || {
            let mut places = places.lock();
            places.retain(|shard, _| {
                let mut ids = replicas.iter().map(|(replica, _)| replica.shard_id());
                ids.any(|held| held == *shard)
            });
            for (replica, paged) in &replicas {
                let place = places
                    .entry(replica.shard_id())
                    .or_insert_with(|| Place::new(allowance.share()));
                // One whose keys cannot be moved keeps them where they are.
                drop(place.round((replica, paged), allowance.limit()));
            }
        }));
    }
}

/// The spans of each space whose keys the operator wants in pages, as this
/// node's replica of the meta shard last applied its moves.
#[derive(Debug, Default)]
struct Orders {
    /// The version of the meta shard they were read at.
    at: Option<Version>,
    paged: BTreeMap<SpaceId, Spans>,
}

impl Orders {
    /// Reads them again, if the meta shard changed.
    ///
    /// # Errors
    ///
    /// [`Unkept::NoMeta`] and [`Unkept::Unread`].
    fn follow(&mut self, store: &Store) -> Result<(), Unkept> {
        let meta = store.inbox().replica(ShardId::META).ok_or(Unkept::NoMeta)?;
        meta.read_local(|state| {
            let kv = state.kv();
            if self.at == Some(kv.version()) {
                return Ok(());
            }
            let (registry, moves) = (Registry::read(kv)?, Moves::read(kv)?);
            let spaces = registry.spaces();
            self.paged = spaces
                .map(|(name, space)| (space.id(), moves.paged(name)))
                .collect();
            self.at = Some(kv.version());
            Ok(())
        })
    }

    fn paged(&self, space: SpaceId) -> Spans {
        self.paged.get(&space).cloned().unwrap_or_default()
    }
}

/// The most steps a round takes with one replica: what bounds it even if a
/// replica never settled. What is left goes on in the next.
const MOST_STEPS: usize = 1 << 16;

/// One replica among those that share the node's memory.
#[derive(Debug)]
struct Place {
    share: Share,
    room: Room,
}

impl Place {
    const fn new(share: Share) -> Self {
        Self {
            share,
            room: Room::All,
        }
    }

    /// Moves the keys of `replica` a step at a time, until those of `paged`
    /// lie in pages alone and memory holds as many of the others as it has
    /// room for, of the `limit` bytes that all replicas may take: entries
    /// apply between steps. It blocks while it moves them.
    ///
    /// # Errors
    ///
    /// When the replica's pages cannot be made or its keys read or kept.
    fn round(&mut self, (replica, paged): (&Replica, &Spans), limit: u64) -> Result<(), Error> {
        let holds = replica.read_local(|state| {
            let all = state.kv().footprint().map_err(Error::Medium)?;
            Ok::<_, Error>(Holds {
                memory: state.in_memory(),
                all: all.bytes(),
            })
        })?;
        self.room = holds.room(self.share.note(holds.memory), (self.room, limit));
        for _ in 0..MOST_STEPS {
            if replica.restrata(paged, self.room)? != Restrata::Going {
                break;
            }
        }
        let holds = replica.read_local(|state| state.in_memory());
        let _standing = self.share.note(holds);
        Ok(())
    }
}

/// How many bytes of keys a replica holds.
#[derive(Debug, Clone, Copy)]
struct Holds {
    /// In memory.
    memory: u64,
    /// Wherever they lie.
    all: u64,
}

impl Holds {
    /// How much memory they may take from now on where they had `before`, as
    /// they are `standing` among those that share `limit` bytes.
    ///
    /// Between letting keys go and taking all back lies an eighth of the
    /// limit, so that a shard does not go to and fro.
    fn room(self, standing: Standing, (before, limit): (Room, u64)) -> Room {
        let spare = limit.div_euclid(16);
        match standing {
            Standing::Within(left) => {
                let left = left.saturating_sub(spare);
                let away = self.all.saturating_sub(self.memory);
                if away == 0 || away.saturating_add(spare) <= left {
                    return Room::All;
                }
                // Others may take what is left at the same time.
                Room::Bytes(self.memory.saturating_add(left >> 1))
            }
            Standing::Owes(over) => {
                Room::Bytes(self.memory.saturating_sub(over.saturating_add(spare)))
            }
            Standing::Beyond | _ => before,
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_allowance::Standing::{Beyond, Owes, Within};
    use oleaph_storage::Room;

    use super::Holds;

    //= docs/cluster.md#memory
    //# or all together once there is room for all.
    #[test]
    fn keys_leave_memory_until_there_is_some_to_spare_and_come_back_once_all_fit() {
        let holds = |memory, all| Holds { memory, all };
        let room = |holds: Holds, standing| holds.room(standing, (Room::Bytes(7), 1600));
        assert_eq!(room(holds(900, 900), Within(700)), Room::All, "all in it");
        assert_eq!(room(holds(900, 900), Within(0)), Room::All, "still");
        assert_eq!(
            room(holds(900, 900), Owes(50)),
            Room::Bytes(750),
            "a sixteenth more than it owes"
        );
        assert_eq!(
            room(holds(60, 900), Owes(50)),
            Room::Bytes(0),
            "at most all"
        );
        assert_eq!(room(holds(900, 900), Beyond), Room::Bytes(7), "as before");
        assert_eq!(
            room(holds(700, 1000), Within(499)),
            Room::Bytes(899),
            "half of what is left"
        );
        assert_eq!(room(holds(700, 1000), Within(500)), Room::All, "all fit");
        assert_eq!(room(holds(700, 1000), Within(90)), Room::Bytes(700));
    }
}
