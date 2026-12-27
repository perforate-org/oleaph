//! A state a shard kept, a part at a time, for whoever keeps a record of
//! the shard.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_crypto::merkle::{Digest, Twig};
use oleaph_storage::{Fielded, Mend, StateLeaves};

use crate::checkpoint::{ChunkHash, Framed, Height, Manifest, Milestone};
use crate::replica::{Haul, Larder, States};
use crate::view::Time;
use crate::wire::{put_count, read_count};

/// What a state is made of, by the names of its parts: the chunks of all
/// but its keys, then the keys, a subtree of the tree over them at a time.
///
/// The name of a part is the hash of what it holds, so that two states
/// share those that are alike.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    manifest: Manifest,
    /// The hash of each subtree, in the order of their keys.
    keys: Vec<ChunkHash>,
}

impl Inventory {
    /// The state it names, kept at `height`.
    pub(super) fn state(&self, height: Height) -> Milestone {
        Milestone::new(height, self.manifest.root())
    }

    /// The name of each part.
    pub fn parts(&self) -> impl Iterator<Item = &ChunkHash> {
        self.manifest.chunks().iter().chain(&self.keys)
    }

    /// Whether `part` is what a part named `name` holds.
    #[must_use]
    pub fn is_named(name: &ChunkHash, part: &[u8]) -> bool {
        let is_subtree = || {
            let twig = Twig::over(&read_leaves(part).ok()?, Fielded::named)?;
            Some(twig.hash() == Digest::new(*name.as_bytes()))
        };
        ChunkHash::of(part) == *name || is_subtree().unwrap_or(false)
    }

    /// Writes its manifest, then the names of the parts of its keys after
    /// their count, `u32`.
    ///
    /// # Errors
    ///
    /// When there are too many parts for the count, or `out` fails.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        self.manifest.encode(out)?;
        put_count(out, self.keys.len())?;
        let mut names = self.keys.iter();
        names.try_for_each(|name| out.write_all(name.as_bytes()))
    }

    /// Reads what [`Inventory::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or do not parse.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let manifest = Manifest::decode(reader)?;
        let keys = (0..read_count(reader)?).map(|_| reader.read().map(ChunkHash::new));
        let keys = keys.collect::<Result<_, _>>()?;
        Ok(Self { manifest, keys })
    }

    /// The state whose parts `part` gives. Whether each is the one named,
    /// the state's own name tells.
    pub(super) fn haul(
        &self,
        mut part: impl FnMut(&ChunkHash) -> io::Result<Vec<u8>>,
    ) -> io::Result<Haul> {
        let chunks = self.manifest.chunks().iter().map(&mut part);
        let framed = Framed::frame(&chunks.collect::<io::Result<Vec<_>>>()?)?;
        let keys = self.keys.iter().map(|name| {
            let leaves = read_leaves(&part(name)?);
            let leaves = leaves.map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error));
            leaves.map(Mend::Are)
        });
        let keys = keys.collect::<io::Result<_>>()?;
        Ok(Haul::new(framed, self.manifest.keys(), keys))
    }
}

/// A state a shard kept, as one of its members holds it.
#[derive(Debug, Clone)]
pub struct Picture {
    height: Height,
    time: Time,
    inventory: Inventory,
    /// Where its chunks are.
    states: States,
    keys: Larder,
}

impl Picture {
    /// The state kept at the height `height` of time `time`, that
    /// `manifest` names, whose chunks `states` holds and whose keys `keys`
    /// does.
    pub(super) fn new(
        (height, time): (Height, Time),
        (manifest, states, keys): (Manifest, States, Larder),
    ) -> Self {
        let twigs = keys.twigs().map(|hash| ChunkHash::new(*hash.as_bytes()));
        let inventory = Inventory {
            manifest,
            keys: twigs.collect(),
        };
        Self {
            height,
            time,
            inventory,
            states,
            keys,
        }
    }

    /// The state as the committee names it.
    #[must_use]
    pub fn state(&self) -> Milestone {
        self.inventory.state(self.height)
    }

    /// The time of its height on the ledger's clock.
    #[must_use]
    pub const fn time(&self) -> Time {
        self.time
    }

    /// Gives `put` each part of it that `lacks` says is missing, with its
    /// name, and says what it is made of: `None` when the member let go of
    /// one since.
    ///
    /// # Errors
    ///
    /// When `lacks` or `put` fails.
    pub fn copy(
        &self,
        mut lacks: impl FnMut(&ChunkHash) -> io::Result<bool>,
        mut put: impl FnMut(&ChunkHash, &[u8]) -> io::Result<()>,
    ) -> io::Result<Option<Inventory>> {
        for name in self.inventory.parts() {
            if !lacks(name)? {
                continue;
            }
            let Some(part) = self.part(name) else {
                return Ok(None);
            };
            put(name, &part)?;
        }
        Ok(Some(self.inventory.clone()))
    }

    /// The part `name` of it, if it is still there.
    fn part(&self, name: &ChunkHash) -> Option<Vec<u8>> {
        let hash = Digest::new(*name.as_bytes());
        let Some(leaves) = self.keys.leaves(hash).ok()? else {
            return self.states.held(name).ok().flatten();
        };
        let held = Twig::over(&leaves, Fielded::named).is_some_and(|twig| twig.hash() == hash);
        held.then(|| write_leaves(&leaves).ok()).flatten()
    }
}

/// `leaves` as a part of a state holds them: each its label, then its
/// content, after their count, `u32`.
fn write_leaves(leaves: &StateLeaves) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    put_count(&mut out, leaves.len())?;
    for (label, content) in leaves {
        put_bytes(&mut out, label)?;
        put_bytes(&mut out, content)?;
    }
    Ok(out)
}

/// What [`write_leaves`] wrote.
fn read_leaves(bytes: &[u8]) -> Result<StateLeaves, DecodeError> {
    let mut reader = Reader::new(bytes);
    let leaves = (0..read_count(&mut reader)?).map(|_| {
        let label = reader.bytes()?.to_vec();
        Ok((label, reader.bytes()?.to_vec()))
    });
    let leaves = leaves.collect::<Result<_, _>>()?;
    reader.finish()?;
    Ok(leaves)
}
