//! Reads of a shard's graph and keys as of a moment on the clock the
//! shards share,
//! as [`Call::AsOf`](super::Call::AsOf) asks for them.
//!
//! ```text
//! as-of     = u64(moment) count u32 look*
//! look      = 1 graph-read | 2 roster | 3 bytes(key) | 4 bytes(fragment)
//!           | 5 u16(vgp)
//! found     = count u32 sight*
//! sight     = 1 finding | 2 page | 3 value | 4 bytes(carried)
//!           | 5 shard u64(version)
//! unsettled = 1 open u64(closed) | 2 forgotten
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_graph::{Finding, GlobalVertexId, GraphRead, Roster, Vgp};
use oleaph_shard::Shard;
use oleaph_storage::{Deadline, Unsettled, Version};

use super::{AS_OF, MOST_LATEST, THEN, UNSETTLED, put_bytes, put_count, put_value, read_value};

const VERTEX: u8 = 1;
const VERTICES: u8 = 2;
const VALUE: u8 = 3;
const ROWS: u8 = 4;
const START: u8 = 5;

const OPEN: u8 = 1;
const FORGOTTEN: u8 = 2;

/// One read as of a moment.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Look {
    /// Of a vertex: a [`Sight::Vertex`].
    Vertex(GraphRead),
    /// Of which vertices there are: a [`Sight::Vertices`], a page of them.
    Vertices(Roster),
    /// Of what a key holds: a [`Sight::Value`].
    Value(Vec<u8>),
    /// Of how far the shard takes some rows of a query: a [`Sight::Rows`].
    /// The bytes are of a [`Fragment`](oleaph_gql::Fragment) whose rows all
    /// want partitions that the shard holds.
    Rows(Vec<u8>),
    /// Of where a transaction starts that read the shard, which holds this
    /// partition, as of the moment: a [`Sight::Start`].
    Start(Vgp),
}

/// What a [`Look`] finds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Sight {
    /// What the graph read of the vertex.
    Vertex(Finding),
    /// The vertices, ascending; [`Roster::rest`] tells what is left.
    Vertices(Vec<GlobalVertexId>),
    /// The value, if the key held one.
    Value(Option<Vec<u8>>),
    /// Where the rows came to: the bytes of a
    /// [`Carried`](oleaph_gql::Carried).
    Rows(Vec<u8>),
    /// The shard, and the last version of which all was read: what was
    /// read stands if nothing past that wrote it.
    Start {
        /// The shard as it is now.
        shard: Shard,
        /// The version.
        at: Version,
    },
}

impl Look {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Vertex(read) => {
                out.push(VERTEX);
                read.encode(out);
            }
            Self::Vertices(roster) => {
                out.push(VERTICES);
                roster.encode(out);
            }
            Self::Value(key) => {
                out.push(VALUE);
                put_bytes(out, key)?;
            }
            Self::Rows(fragment) => {
                out.push(ROWS);
                put_bytes(out, fragment)?;
            }
            Self::Start(vgp) => {
                out.push(START);
                out.extend_from_slice(&vgp.get().to_le_bytes());
            }
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            VERTEX => Ok(Self::Vertex(GraphRead::decode(reader)?)),
            VERTICES => Ok(Self::Vertices(Roster::decode(reader)?)),
            VALUE => Ok(Self::Value(reader.bytes()?.to_vec())),
            ROWS => Ok(Self::Rows(reader.bytes()?.to_vec())),
            START => Ok(Self::Start(Vgp::new(reader.read()?))),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl Sight {
    fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        match self {
            Self::Vertex(found) => {
                out.push(VERTEX);
                oleaph_graph::found::encode(found, out).map_err(io::Error::other)
            }
            Self::Vertices(page) => {
                out.push(VERTICES);
                oleaph_graph::found::encode_page(page, out).map_err(io::Error::other)
            }
            Self::Value(value) => {
                out.push(VALUE);
                put_value(out, value.as_deref())
            }
            Self::Rows(carried) => {
                out.push(ROWS);
                put_bytes(out, carried)
            }
            Self::Start { shard, at } => {
                out.push(START);
                shard.encode(out)?;
                out.extend_from_slice(&at.get().to_le_bytes());
                Ok(())
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            VERTEX => Ok(Self::Vertex(oleaph_graph::found::decode(reader)?)),
            VERTICES => Ok(Self::Vertices(oleaph_graph::found::decode_page(reader)?)),
            VALUE => Ok(Self::Value(read_value(reader)?)),
            ROWS => Ok(Self::Rows(reader.bytes()?.to_vec())),
            START => Ok(Self::Start {
                shard: Shard::decode(reader)?,
                at: Version::new(reader.read()?),
            }),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// Reads of a shard, all as of one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsOf {
    moment: Deadline,
    looks: Vec<Look>,
}

impl AsOf {
    /// `looks` as of `moment`; at most [`MOST_LATEST`] of them.
    #[must_use]
    pub const fn new(moment: Deadline, looks: Vec<Look>) -> Self {
        Self { moment, looks }
    }

    /// Appends the reads, tagged.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(AS_OF);
        out.extend_from_slice(&self.moment.micros().to_le_bytes());
        put_count(out, self.looks.len())?;
        self.looks.iter().try_for_each(|look| look.encode(out))
    }

    /// Reads what [`AsOf::encode`] wrote past its tag.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let moment = Deadline::from_micros(reader.read()?);
        let count = reader.read::<u32>()?;
        if usize::try_from(count).map_or(true, |count| count > MOST_LATEST) {
            return Err(DecodeError::Invalid);
        }
        let looks = (0..count)
            .map(|_| Look::decode(reader))
            .collect::<Result<_, _>>()?;
        Ok(Self { moment, looks })
    }

    /// The moment the shard is read as of.
    pub(crate) const fn moment(&self) -> Deadline {
        self.moment
    }

    /// The reads, in their order.
    pub(crate) fn looks(&self) -> &[Look] {
        &self.looks
    }
}

/// Appends what each look found, tagged.
pub(super) fn put_found(out: &mut Vec<u8>, found: &[Sight]) -> io::Result<()> {
    out.push(THEN);
    put_count(out, found.len())?;
    found.iter().try_for_each(|sight| sight.encode(out))
}

/// Reads what [`put_found`] wrote past its tag.
pub(super) fn read_found(reader: &mut Reader<'_>) -> Result<Vec<Sight>, DecodeError> {
    let mut found = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        found.push(Sight::decode(reader)?);
    }
    Ok(found)
}

/// Appends `unsettled`, tagged.
pub(super) fn put_unsettled(out: &mut Vec<u8>, unsettled: Unsettled) {
    out.push(UNSETTLED);
    match unsettled {
        Unsettled::Open { closed } => {
            out.push(OPEN);
            out.extend_from_slice(&closed.micros().to_le_bytes());
        }
        Unsettled::Forgotten | _ => out.push(FORGOTTEN),
    }
}

/// Reads what [`put_unsettled`] wrote past its tag.
pub(super) fn read_unsettled(reader: &mut Reader<'_>) -> Result<Unsettled, DecodeError> {
    match reader.read::<u8>()? {
        OPEN => Ok(Unsettled::Open {
            closed: Deadline::from_micros(reader.read()?),
        }),
        FORGOTTEN => Ok(Unsettled::Forgotten),
        other => Err(DecodeError::Tag(other)),
    }
}
