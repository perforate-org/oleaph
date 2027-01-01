//! Shards for Oleaph DB: the keys split into spans, each held by its own
//! Raft group, in the manner of `TiKV`'s regions.
//!
//! A [`Shard`] is the [`SpaceId`] of the key space it belongs to, an
//! id, a [`Span`](oleaph_storage::Span) of keys `[start, end)` of that
//! space, and an [`Epoch`] that counts how often the span changed.
//! Each space is a key space of its own: the same key in two
//! spaces is two keys, and a shard and both halves of its splits stay
//! in its space. A [`ShardMap`] tiles every key of one space with
//! shards, so a client finds the shard of any key. A [`ShardState`] is what one shard's replicas
//! hold: the shard and the [`KvState`](oleaph_storage::KvState) of its
//! keys.
//!
//! A shard grows until its state passes its [`Ceiling`] and it
//! [splits](Split) at the key that halves it: the split goes into the shard's
//! own log like any command, and applying it cuts the state at the split
//! key. The shard keeps its id and the keys before the key; the keys from
//! it on become a new shard, at the same version, which a new Raft group
//! takes over with the same members. Both halves move to the next epoch.
//!
//! Every replica checks, as it applies a command, that everything the
//! command touches is in its shard's span. A command routed before a split
//! that applies after it is refused with [`Applied::Misrouted`] on every
//! replica alike, and the refusal tells the sender what the shard is now.
//!
//! ```
//! use oleaph_shard::{Applied, Epoch, ShardId, ShardState, Split};
//! use oleaph_storage::{Command, Memory, Sure as _, Version, WriteBatch};
//!
//! let mut state = ShardState::default();
//! let _ = state.apply(Version::new(1), Command::Kv(WriteBatch::new().put("zebra", "z"))).sure();
//! let split = Split::new("m", ShardId::new(2), Epoch::ZERO);
//! let (halves, right) = state.split(&split, Memory::default()).sure().expect("the shard is at epoch 0");
//! assert_eq!(right.kv().get(b"zebra").sure().as_deref(), Some(b"z".as_slice()));
//! let late = state.apply(Version::new(2), Command::Kv(WriteBatch::new().put("zebra", "y"))).sure();
//! assert_eq!(late, Applied::Misrouted(halves.left().clone()));
//! ```

mod ceiling;
mod glance;
mod id;
mod joined;
mod manifest;
mod map;
mod pass;
mod reading;
mod shard;
mod sketch;
mod state;
mod weight;

pub use ceiling::{BadCeiling, Ceiling};

pub use glance::Glance;
pub use id::{Epoch, ShardId, SpaceId};
pub use joined::{Unjoined, settle};
pub use manifest::{Cutting, Manifest, Missing};
pub use map::{ShardMap, Stale};
pub use oleaph_storage::Uncut;
pub use pass::{LookOn, ReapPass, Reapable};
pub use reading::{Reading, Source};
pub use shard::{Halves, Handover, Shard, Split};
pub use sketch::{Look, Sketch};
pub use state::{
    Admission, Applied, Begun, FieldedShard, Mark, Marked, Opened, ShardCheckpoint, ShardState,
    ShardStateOn, Taken, Unheld, Unopened, Unsplit,
};
