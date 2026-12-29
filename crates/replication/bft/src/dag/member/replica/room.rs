//! How much a node takes in of the commands that are yet to run.
//!
//! A command that clients hand in waits until a block has room for it, and
//! its members until the block commits: longer the more came before, and for
//! as long as too few members are up. Whoever handed it in may leave
//! meanwhile, and hand in the next. So the node takes in no more than it has
//! room for, and says so at once to whoever comes after that: they can hand it
//! to another member, or come back later, which costs both less than to wait
//! for a command that may expire first.
//!
//! All shards of a node share the room. Those whose commands wait in one
//! [`Lane`] of a shard hold as much as they leave to others: so neither the
//! crowd at one space, nor strangers, keep out the writers of another space or
//! the committee.

use std::sync::LazyLock;

use oleaph_consensus::{Error, Result};
use oleaph_shard::{Shard, ShardId, SpaceId};
use oleaph_shares::{Load, Portion, Store};

use crate::dag::Lane;

/// How many bytes the commands take in that are yet to run on a node, 256 MiB:
/// those of one lane alone, half. That is some 13,000 signed writes, of which a shard
/// runs thousands a second: who comes last waits for seconds, not until the
/// command expires.
const MOST: usize = 0x1000_0000;

/// How many bytes a command takes besides its own, 1 KiB: what was read of
/// it, and who waits for it.
const EACH: usize = 0x400;

/// Whose commands share a part of the room.
type Whose = (SpaceId, ShardId, Lane);

/// The room of this process.
static HERE: LazyLock<Store<Whose>> = LazyLock::new(|| Store::of(MOST));

/// The room there is for the commands of one shard.
#[derive(Debug)]
pub(super) struct Room {
    store: Store<Whose>,
    shard: (SpaceId, ShardId),
}

/// What a command takes of a [`Room`], until it ran.
#[derive(Debug)]
pub(super) struct Place(#[expect(dead_code, reason = "held until it is dropped")] Load<Whose>);

impl Room {
    /// The room of this process, for the commands of `shard`.
    pub(super) fn of(shard: &Shard) -> Self {
        Self {
            store: HERE.clone(),
            shard: (shard.space(), shard.id()),
        }
    }

    /// A place for a command of `bytes` bytes that waits in `lane`.
    ///
    /// # Errors
    ///
    /// [`Error::Busy`] when there is none.
    pub(super) fn place(&self, lane: Lane, bytes: usize) -> Result<Place> {
        let (space, shard) = self.shard;
        let mut load = self.store.load((space, shard, lane), Portion::Same);
        // It is held twice: as it goes with a block, and to tell who waits.
        let held = bytes.saturating_mul(2).saturating_add(EACH);
        load.hold(held).map_err(|_full| Error::Busy)?;
        Ok(Place(load))
    }
}
