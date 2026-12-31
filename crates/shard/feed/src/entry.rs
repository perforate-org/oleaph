//! What one version changed, as it is kept.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes, put_count};
use oleaph_graph::{Change, GlobalVertexId};
use oleaph_storage::{Deadline, Lifetime, Stored, Version};

/// One change of a version, in the order it made them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Act {
    /// The key holds this value from then on, for so long.
    Put {
        /// The key.
        key: Vec<u8>,
        /// What it holds.
        value: Vec<u8>,
        /// How long it does.
        lifetime: Lifetime,
    },
    /// The key holds nothing from then on.
    Removed(Vec<u8>),
    /// The graph changed so.
    Graph(Change),
    /// The graph changed so, which added this vertex.
    Added(Change, GlobalVertexId),
}

/// The changes of one version of a shard: all that one transaction did there.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entry {
    /// The version that made them.
    pub version: Version,
    /// The moment it committed at: one that spans shards commits at the same
    /// on all of them.
    pub moment: Deadline,
    /// What it changed.
    pub acts: Vec<Act>,
}

impl Entry {
    /// That `version` did `acts`, at `moment`.
    #[must_use]
    pub const fn new(version: Version, moment: Deadline, acts: Vec<Act>) -> Self {
        Self {
            version,
            moment,
            acts,
        }
    }

    /// Appends `version u64 | moment u64 | count u32 | act …`.
    ///
    /// # Errors
    ///
    /// When some of it is too long to be written.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.version.get().to_le_bytes());
        out.extend_from_slice(&self.moment.nanos().to_le_bytes());
        put_count(out, self.acts.len())?;
        self.acts.iter().try_for_each(|act| act.encode(out))
    }

    /// Takes one, as [`Self::encode`] wrote it, off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When it is not one.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let version = Version::new(reader.read()?);
        let moment = Deadline::from_nanos(reader.read()?);
        let count = reader.read::<u32>()?;
        let acts = (0..count).map(|_| Act::decode(reader));
        Ok(Self {
            version,
            moment,
            acts: acts.collect::<Result<_, _>>()?,
        })
    }
}

const PUT: u8 = 0;
const REMOVED: u8 = 1;
const GRAPH: u8 = 2;
const ADDED: u8 = 3;

impl Act {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Put {
                key,
                value,
                lifetime,
            } => {
                out.push(PUT);
                put_bytes(out, key)?;
                put_bytes(out, &Stored::new(value, *lifetime).encode())
            }
            Self::Removed(key) => {
                out.push(REMOVED);
                put_bytes(out, key)
            }
            Self::Graph(change) => {
                out.push(GRAPH);
                change.encode(out).map_err(io::Error::other)
            }
            Self::Added(change, vertex) => {
                out.push(ADDED);
                out.extend_from_slice(&vertex.to_bits().to_le_bytes());
                change.encode(out).map_err(io::Error::other)
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            PUT => {
                let key = reader.bytes()?.to_vec();
                let stored = Stored::read(reader.bytes()?).ok_or(DecodeError::Invalid)?;
                Ok(Self::Put {
                    key,
                    value: stored.value().to_vec(),
                    lifetime: stored.lifetime(),
                })
            }
            REMOVED => Ok(Self::Removed(reader.bytes()?.to_vec())),
            GRAPH => Ok(Self::Graph(Change::decode(reader)?)),
            ADDED => {
                let vertex = GlobalVertexId::decode(reader)?;
                Ok(Self::Added(Change::decode(reader)?, vertex))
            }
            other => Err(DecodeError::Tag(other)),
        }
    }
}
