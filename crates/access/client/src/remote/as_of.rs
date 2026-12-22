//! Reads of a shard's graph as of a moment on the clock the shards share,
//! as [`Call::NeighborsAsOf`](super::Call::NeighborsAsOf) asks for them.
//!
//! ```text
//! as-of     = u64(moment) count u32 neighbors*
//! found     = count u32 neighboring*
//! unsettled = 1 open u64(closed) | 2 forgotten
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::Replicated;
use oleaph_graph::{Neighboring, Neighbors};
use oleaph_storage::group::holds_partition;
use oleaph_storage::{Command, Deadline, Unsettled, WriteBatch};

use super::{MOST_LATEST, NEIGHBORS_AS_OF, NEIGHBORS_THEN, Reply, UNSETTLED, failed, put_count};

const OPEN: u8 = 1;
const FORGOTTEN: u8 = 2;

/// Reads of vertices' neighbors, all as of one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsOf {
    moment: Deadline,
    reads: Vec<Neighbors>,
}

impl AsOf {
    /// `reads` as of `moment`; at most [`MOST_LATEST`] of them.
    #[must_use]
    pub const fn new(moment: Deadline, reads: Vec<Neighbors>) -> Self {
        Self { moment, reads }
    }

    /// Appends the reads, tagged.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(NEIGHBORS_AS_OF);
        out.extend_from_slice(&self.moment.millis().to_le_bytes());
        put_count(out, self.reads.len())?;
        for read in &self.reads {
            read.encode(out);
        }
        Ok(())
    }

    /// Reads what [`AsOf::encode`] wrote past its tag.
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let moment = Deadline::new(reader.read()?);
        let count = reader.read::<u32>()?;
        if usize::try_from(count).map_or(true, |count| count > MOST_LATEST) {
            return Err(DecodeError::Invalid);
        }
        let reads = (0..count)
            .map(|_| Neighbors::decode(reader))
            .collect::<Result<_, _>>()?;
        Ok(Self { moment, reads })
    }

    /// The answer of `replica`, which leads its shard: when only the
    /// shard's clock is short of the moment, it moves it on with a write
    /// of nothing and reads again, so an idle shard is read in one call.
    pub(super) async fn lead(&self, replica: &impl Replicated) -> Reply {
        let reply = self.answer(replica).await;
        if !matches!(reply, Reply::Unsettled(Unsettled::Open { .. })) {
            return reply;
        }
        match replica.propose(Command::Kv(WriteBatch::new())).await {
            Ok(_) => self.answer(replica).await,
            Err(error) => failed(error),
        }
    }

    /// The answer of `replica` as its state stands.
    pub(crate) async fn answer(&self, replica: &impl Replicated) -> Reply {
        let found = replica
            .read(|state| {
                self.reads
                    .iter()
                    .map(|read| state.neighbors_as_of(self.moment, read))
                    .collect::<Result<_, _>>()
                    .map_err(|unsettled| (unsettled, state.kv().held_before(self.moment)))
            })
            .await;
        match found {
            Ok(Ok(found)) => {
                let shard = replica.shard();
                if self
                    .reads
                    .iter()
                    .all(|read| holds_partition(shard.span(), read.vgp()))
                {
                    Reply::NeighborsAsOf(found)
                } else {
                    Reply::Misrouted(shard)
                }
            }
            Ok(Err((Unsettled::Open { .. }, Some(held)))) => Reply::Refused(held),
            Ok(Err((unsettled, _))) => Reply::Unsettled(unsettled),
            Err(error) => failed(error),
        }
    }
}

/// Appends what each read found, tagged.
pub(super) fn put_found(out: &mut Vec<u8>, found: &[Neighboring]) -> io::Result<()> {
    out.push(NEIGHBORS_THEN);
    put_count(out, found.len())?;
    found
        .iter()
        .try_for_each(|found| oleaph_graph::found::encode(found, out).map_err(io::Error::other))
}

/// Reads what [`put_found`] wrote past its tag.
pub(super) fn read_found(reader: &mut Reader<'_>) -> Result<Vec<Neighboring>, DecodeError> {
    let mut found = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        found.push(oleaph_graph::found::decode(reader)?);
    }
    Ok(found)
}

/// Appends `unsettled`, tagged.
pub(super) fn put_unsettled(out: &mut Vec<u8>, unsettled: Unsettled) {
    out.push(UNSETTLED);
    match unsettled {
        Unsettled::Open { closed } => {
            out.push(OPEN);
            out.extend_from_slice(&closed.millis().to_le_bytes());
        }
        Unsettled::Forgotten | _ => out.push(FORGOTTEN),
    }
}

/// Reads what [`put_unsettled`] wrote past its tag.
pub(super) fn read_unsettled(reader: &mut Reader<'_>) -> Result<Unsettled, DecodeError> {
    match reader.read::<u8>()? {
        OPEN => Ok(Unsettled::Open {
            closed: Deadline::new(reader.read()?),
        }),
        FORGOTTEN => Ok(Unsettled::Forgotten),
        other => Err(DecodeError::Tag(other)),
    }
}
