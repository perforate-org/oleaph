//! The keepers of chunks: the nodes that keep pieces of the chunks of
//! crash fault tolerant namespaces, and which piece of which chunk each
//! keeps.
//!
//! A chunk of an object lies outside the shards. Where a cluster has nodes
//! that offer to keep some, its chunks lie with them in pieces of a [`Code`]
//! ([`layout::Layout`]), and with the replicas of their object's shard,
//! whole, where it has none.
//!
//! A node announces that it is a keeper with its heartbeat, as it does that
//! it serves Redis clients: the meta shard records it under
//! `keeper/<node u64 BE>`, as [`Keeper`] says, until it announces that it is
//! none. The node that leads the meta shard then seats the keepers
//! ([`Layouts::next`]) and records that under `layouts`.
//!
//! [`Code`]: oleaph_pieces::Code

mod flow;
pub mod layout;
mod layouts;
mod seating;

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::num::NonZeroU32;
use std::ops::Bound;
use std::str::FromStr;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::NodeId;
use oleaph_storage::{KvStateOn, Medium};

pub(crate) use self::layouts::LAYOUTS;
pub use self::layouts::Layouts;
use crate::Unread;
use crate::nodes::place::Place;

/// The prefix of every keeper's key.
const KEEPERS: &[u8] = b"keeper/";
/// The first key after every keeper's.
const KEEPERS_END: &[u8] = b"keeper0";

/// The key of `node`'s record as a keeper.
pub(crate) fn key(node: NodeId) -> Vec<u8> {
    [KEEPERS, &node.get().to_be_bytes()].concat()
}

/// How much a keeper offers to keep, in GiB: at least one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Room(NonZeroU32);

impl Room {
    /// `gib` GiB, or `None` for none.
    #[must_use]
    pub const fn new(gib: u32) -> Option<Self> {
        match NonZeroU32::new(gib) {
            Some(gib) => Some(Self(gib)),
            None => None,
        }
    }

    /// The GiB.
    #[must_use]
    pub const fn gib(self) -> u32 {
        self.0.get()
    }
}

/// Text that is not a [`Room`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("room is a number of GiB, 1 or more")]
#[non_exhaustive]
pub struct BadRoom;

/// Reads a number of GiB.
impl FromStr for Room {
    type Err = BadRoom;

    fn from_str(text: &str) -> Result<Self, BadRoom> {
        text.parse().map(Self).map_err(|_| BadRoom)
    }
}

impl fmt::Display for Room {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} GiB", self.0)
    }
}

/// A node that keeps pieces of chunks: how much it offers to keep, and where
/// it stands, if its operator says. One that does not say is taken to stand
/// where no other does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keeper {
    node: NodeId,
    room: Room,
    place: Option<Place>,
}

/// The tags of a place that may be absent.
const NOWHERE: u8 = 0;
const SOMEWHERE: u8 = 1;

impl Keeper {
    /// `node` offers `room`, and stands at `place`.
    #[must_use]
    pub const fn new(node: NodeId, room: Room, place: Option<Place>) -> Self {
        Self { node, room, place }
    }

    /// The node.
    #[must_use]
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// How much it offers to keep.
    #[must_use]
    pub const fn room(&self) -> Room {
        self.room
    }

    /// Where it stands, if its operator said.
    #[must_use]
    pub const fn place(&self) -> Option<&Place> {
        self.place.as_ref()
    }

    /// The value of its record: `room u32 | 0`, or `room u32 | 1 place`.
    pub(crate) fn value(&self) -> io::Result<Vec<u8>> {
        let mut out = self.room.gib().to_le_bytes().to_vec();
        match &self.place {
            None => out.push(NOWHERE),
            Some(place) => {
                out.push(SOMEWHERE);
                place.encode(&mut out)?;
            }
        }
        Ok(out)
    }

    /// Reads what [`Keeper::value`] wrote of `node` off the front of
    /// `reader`.
    fn read(node: NodeId, reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let room = Room::new(reader.read()?).ok_or(DecodeError::Invalid)?;
        let place = match reader.read::<u8>()? {
            NOWHERE => None,
            SOMEWHERE => Some(Place::decode(reader)?),
            other => return Err(DecodeError::Tag(other)),
        };
        Ok(Self::new(node, room, place))
    }

    /// The keeper the record `key`, `value` holds.
    fn from_record(key: &[u8], value: &[u8]) -> Result<Self, DecodeError> {
        let id = key.strip_prefix(KEEPERS).ok_or(DecodeError::Invalid)?;
        let id: [u8; 8] = id.try_into().map_err(|_| DecodeError::Invalid)?;
        let mut reader = Reader::new(value);
        let keeper = Self::read(NodeId::new(u64::from_be_bytes(id)), &mut reader)?;
        reader.finish()?;
        Ok(keeper)
    }

    /// Writes it as `node u64 | value`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.node.get().to_le_bytes());
        out.append(&mut self.value()?);
        Ok(())
    }

    /// Reads what [`Keeper::encode`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let node = NodeId::new(reader.read()?);
        Self::read(node, reader)
    }
}

/// Every keeper the meta shard's state `kv` holds, by its node.
pub(crate) fn read<M: Medium>(
    kv: &KvStateOn<M>,
) -> Result<BTreeMap<NodeId, Keeper>, Unread<M::Error>> {
    let mut keepers = BTreeMap::new();
    for entry in kv.range(Bound::Included(KEEPERS), Bound::Excluded(KEEPERS_END)) {
        let (key, value) = entry.map_err(Unread::Medium)?;
        let keeper = Keeper::from_record(&key, &value)?;
        drop(keepers.insert(keeper.node(), keeper));
    }
    Ok(keepers)
}

/// Writes `keepers` as `count u32 | keeper*`.
pub(crate) fn encode(keepers: &BTreeMap<NodeId, Keeper>, out: &mut Vec<u8>) -> io::Result<()> {
    let count = u32::try_from(keepers.len()).map_err(io::Error::other)?;
    out.extend_from_slice(&count.to_le_bytes());
    keepers.values().try_for_each(|keeper| keeper.encode(out))
}

/// Reads what [`encode`] wrote off the front of `reader`.
pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<BTreeMap<NodeId, Keeper>, DecodeError> {
    let mut keepers = BTreeMap::new();
    for _ in 0..reader.read::<u32>()? {
        let keeper = Keeper::decode(reader)?;
        // Above the last, so in order and once.
        if keepers
            .last_key_value()
            .is_some_and(|(last, _)| *last >= keeper.node())
        {
            return Err(DecodeError::Invalid);
        }
        drop(keepers.insert(keeper.node(), keeper));
    }
    Ok(keepers)
}

#[cfg(test)]
pub(crate) mod tests;
