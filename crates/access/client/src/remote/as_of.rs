//! Reads of a shard's graph and keys as of a moment on the clock the
//! shards share,
//! as [`Call::AsOf`](super::Call::AsOf) asks for them.
//!
//! ```text
//! as-of     = u64(moment) count u32 look*
//! look      = 1 graph-read | 2 roster | 3 bytes(key)
//! found     = count u32 sight*
//! sight     = 1 finding | 2 page | 3 value
//! unsettled = 1 open u64(closed) | 2 forgotten
//! ```

use std::borrow::Cow;
use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::Replicated;
use oleaph_graph::{Finding, GlobalVertexId, GraphRead, Roster, roster};
use oleaph_shard::Reading;
use oleaph_storage::group::{holds_partition, holds_partitions};
use oleaph_storage::{Command, Deadline, Keys, Spans, Unsettled};

use super::{
    AS_OF, MOST_LATEST, Reply, THEN, UNSETTLED, failed, put_bytes, put_count, put_value, read_value,
};

const VERTEX: u8 = 1;
const VERTICES: u8 = 2;
const VALUE: u8 = 3;

const OPEN: u8 = 1;
const FORGOTTEN: u8 = 2;

/// The most times a leader moves its shard's clock on for one call: more
/// than a moment, a microsecond, takes to pass.
const MOST_TICKS: usize = 32;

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
}

impl Look {
    /// Whether a shard of `held` holds all it reads.
    fn is_held(&self, held: &Spans) -> bool {
        match self {
            Self::Vertex(read) => holds_partition(held, read.vgp()),
            Self::Vertices(roster) => holds_partitions(held, &roster.partitions()),
            Self::Value(key) => held.contains(key),
        }
    }

    /// What it finds in `state` as of `moment`, or why `state` cannot
    /// tell; the outer error is the medium's.
    fn see<M: Keys>(
        &self,
        state: Reading<'_, M>,
        moment: Deadline,
    ) -> Result<Result<Sight, Unsettled>, M::Error> {
        Ok(match self {
            Self::Vertex(read) => state.graph_as_of(moment, read).map(Sight::Vertex),
            Self::Vertices(roster) => state.vertices_as_of(moment, roster).map(Sight::Vertices),
            Self::Value(key) => match state.as_of(moment) {
                Ok(view) => Ok(Sight::Value(view.get(key)?.map(Cow::into_owned))),
                Err(unsettled) => Err(unsettled),
            },
        })
    }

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
        }
        Ok(())
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            VERTEX => Ok(Self::Vertex(GraphRead::decode(reader)?)),
            VERTICES => Ok(Self::Vertices(Roster::decode(reader)?)),
            VALUE => Ok(Self::Value(reader.bytes()?.to_vec())),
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
                roster::encode_page(page, out).map_err(io::Error::other)
            }
            Self::Value(value) => {
                out.push(VALUE);
                put_value(out, value.as_deref())
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            VERTEX => Ok(Self::Vertex(oleaph_graph::found::decode(reader)?)),
            VERTICES => Ok(Self::Vertices(roster::decode_page(reader)?)),
            VALUE => Ok(Self::Value(read_value(reader)?)),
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

    /// The answer of `replica`, which leads its shard: when only the
    /// shard's clock is short of the moment, it pledges that nothing more
    /// commits by then ([`Replicated::pledge`]) and reads again. A replica
    /// that makes no such pledge moves the clock on with a
    /// [`Command::Tick`] instead, so an idle shard is read in one call
    /// either way. A moment that is the clock's own closes once the next one
    /// begins, sooner than the caller would ask again: it ticks until then.
    pub(super) async fn lead(&self, replica: &impl Replicated) -> Reply {
        let mut reply = self.answer(replica).await;
        if !matches!(reply, Reply::Unsettled(Unsettled::Open { .. })) {
            return reply;
        }
        match replica.pledge(self.moment).await {
            Ok(pledged) if pledged >= self.moment => {
                return self.answer_by(replica, pledged).await;
            }
            Ok(_) => {}
            Err(error) => return failed(error),
        }
        for _ in 0..MOST_TICKS {
            if let Err(error) = replica.propose(Command::Tick).await {
                return failed(error);
            }
            reply = self.answer(replica).await;
            if !self.is_next(&reply) {
                break;
            }
        }
        reply
    }

    /// Whether `reply` says that the moment is the next to close.
    fn is_next(&self, reply: &Reply) -> bool {
        matches!(reply, Reply::Unsettled(Unsettled::Open { closed }) if closed.next() == self.moment)
    }

    /// The answer of `replica` as its state stands.
    pub(crate) async fn answer<R: Replicated>(&self, replica: &R) -> Reply {
        self.answer_by(replica, Deadline::new(0)).await
    }

    /// As [`AsOf::answer`], of a replica that pledged that nothing more
    /// commits by `pledged`.
    async fn answer_by<R: Replicated>(&self, replica: &R, pledged: Deadline) -> Reply {
        let found = replica
            .read(|state| {
                let state = state.pledged(pledged);
                let shard = state.shard();
                if !self.looks.iter().all(|look| look.is_held(shard.keys())) {
                    return Ok(Reply::Misrouted(shard.clone()));
                }
                let looks = self.looks.iter();
                let seen = looks
                    .map(|look| look.see(state, self.moment))
                    .collect::<Result<Result<_, _>, <R::Medium as Keys>::Error>>()?;
                Ok(match seen {
                    Ok(seen) => Reply::AsOf(seen),
                    Err(Unsettled::Open { closed }) => state
                        .kv()
                        .held_before(self.moment)
                        .map_or(Reply::Unsettled(Unsettled::Open { closed }), Reply::Refused),
                    Err(unsettled) => Reply::Unsettled(unsettled),
                })
            })
            .await;
        found
            .and_then(|found: Result<_, <R::Medium as Keys>::Error>| {
                found.map_err(|error| oleaph_consensus::Error::Failed(Box::new(error)))
            })
            .unwrap_or_else(failed)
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
