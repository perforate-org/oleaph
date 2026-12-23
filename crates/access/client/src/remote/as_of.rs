//! Reads of a shard's graph as of a moment on the clock the shards share,
//! as [`Call::GraphAsOf`](super::Call::GraphAsOf) asks for them.
//!
//! ```text
//! as-of     = u64(moment) count u32 read*
//! found     = count u32 finding*
//! unsettled = 1 open u64(closed) | 2 forgotten
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_consensus::Replicated;
use oleaph_graph::{Finding, GraphRead};
use oleaph_storage::group::holds_partition;
use oleaph_storage::{Command, Deadline, Unsettled};

use super::{GRAPH_AS_OF, GRAPH_THEN, MOST_LATEST, Reply, UNSETTLED, failed, put_count};

const OPEN: u8 = 1;
const FORGOTTEN: u8 = 2;

/// The most times a leader moves its shard's clock on for one call: more
/// than it can within a moment, a millisecond, where each reaches a disk.
const MOST_TICKS: usize = 32;

/// Reads of vertices, all as of one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsOf {
    moment: Deadline,
    reads: Vec<GraphRead>,
}

impl AsOf {
    /// `reads` as of `moment`; at most [`MOST_LATEST`] of them.
    #[must_use]
    pub const fn new(moment: Deadline, reads: Vec<GraphRead>) -> Self {
        Self { moment, reads }
    }

    /// Appends the reads, tagged.
    pub(super) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.push(GRAPH_AS_OF);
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
            .map(|_| GraphRead::decode(reader))
            .collect::<Result<_, _>>()?;
        Ok(Self { moment, reads })
    }

    /// The answer of `replica`, which leads its shard: when only the
    /// shard's clock is short of the moment, it moves it on with a
    /// [`Command::Tick`] and reads again, so an idle shard is read in one
    /// call. A moment that is the clock's own closes once the next one
    /// begins, sooner than the caller would ask again: it ticks until then.
    pub(super) async fn lead(&self, replica: &impl Replicated) -> Reply {
        let mut reply = self.answer(replica).await;
        if !matches!(reply, Reply::Unsettled(Unsettled::Open { .. })) {
            return reply;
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
    pub(crate) async fn answer(&self, replica: &impl Replicated) -> Reply {
        let found = replica
            .read(|state| {
                let shard = state.shard();
                let mut asked = self.reads.iter();
                if !asked.all(|read| holds_partition(shard.keys(), read.vgp())) {
                    return Ok(Reply::Misrouted(shard.clone()));
                }
                self.reads
                    .iter()
                    .map(|read| state.graph_as_of(self.moment, read))
                    .collect::<Result<_, _>>()
                    .map(Reply::GraphAsOf)
                    .map_err(|unsettled| (unsettled, state.kv().held_before(self.moment)))
            })
            .await;
        match found {
            Ok(Ok(reply)) => reply,
            Ok(Err((Unsettled::Open { .. }, Some(held)))) => Reply::Refused(held),
            Ok(Err((unsettled, _))) => Reply::Unsettled(unsettled),
            Err(error) => failed(error),
        }
    }
}

/// Appends what each read found, tagged.
pub(super) fn put_found(out: &mut Vec<u8>, found: &[Finding]) -> io::Result<()> {
    out.push(GRAPH_THEN);
    put_count(out, found.len())?;
    found
        .iter()
        .try_for_each(|found| oleaph_graph::found::encode(found, out).map_err(io::Error::other))
}

/// Reads what [`put_found`] wrote past its tag.
pub(super) fn read_found(reader: &mut Reader<'_>) -> Result<Vec<Finding>, DecodeError> {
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
