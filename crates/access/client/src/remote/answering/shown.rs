//! The calls that come with proofs of what another shard did, and the one that
//! asks for proofs of a registry's keys, past their tags.
//!
//! ```text
//! delivered = count u32 | id* | bytes(proof)
//! grounded = bytes(command) | count u32 | bytes(proof)*
//! listed = u64(since) | count u32 | window*
//! ```

use std::collections::BTreeSet;
use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{Command, Deadline, MAX_PARTS, MessageId, Stage, Window};

use crate::remote::{ASKED, DELIVER, GROUNDED, LIST, MAX_WINDOWS, put_count};

/// Appends [`Call::Deliver`](crate::remote::Call::Deliver) of the messages `ids`, which `proof` shows.
pub(in crate::remote) fn put_delivered(
    out: &mut Vec<u8>,
    ids: &BTreeSet<MessageId>,
    proof: &[u8],
) -> io::Result<()> {
    out.push(DELIVER);
    put_count(out, ids.len())?;
    for id in ids {
        out.extend_from_slice(id.bytes());
    }
    put_bytes(out, proof)
}

/// A [`Call::Deliver`](crate::remote::Call::Deliver), after its tag.
pub(in crate::remote) fn read_delivered(
    reader: &mut Reader<'_>,
) -> Result<(BTreeSet<MessageId>, Vec<u8>), DecodeError> {
    let count: u32 = reader.read()?;
    let ids = (0..count).map(|_| Ok(MessageId::new(reader.read()?)));
    let ids = ids.collect::<Result<_, DecodeError>>()?;
    Ok((ids, reader.bytes()?.to_vec()))
}

/// Appends [`Call::Grounded`](crate::remote::Call::Grounded) of `command` and `proofs`.
pub(in crate::remote) fn put_grounded(
    out: &mut Vec<u8>,
    command: &Command,
    proofs: &[Vec<u8>],
) -> io::Result<()> {
    out.push(GROUNDED);
    let encoded = command.clone().encode().map_err(io::Error::other)?;
    put_bytes(out, encoded.payload())?;
    put_count(out, proofs.len())?;
    proofs.iter().try_for_each(|proof| put_bytes(out, proof))
}

/// A [`Call::Grounded`](crate::remote::Call::Grounded), after its tag.
pub(in crate::remote) fn read_grounded(
    reader: &mut Reader<'_>,
) -> Result<(Command, Vec<Vec<u8>>), DecodeError> {
    let command = Command::decode(ASKED, reader.bytes()?)?;
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MAX_PARTS) {
        return Err(DecodeError::Invalid);
    }
    let proofs = (0..count).map(|_| Ok(reader.bytes()?.to_vec()));
    let proofs = proofs.collect::<Result<_, DecodeError>>()?;
    Ok((command, proofs))
}

/// Appends [`Call::Listed`](crate::remote::Call::Listed) of `windows`, as of `since` or later.
pub(in crate::remote) fn put_listed(
    out: &mut Vec<u8>,
    windows: &[Window],
    since: Deadline,
) -> io::Result<()> {
    out.push(LIST);
    out.extend_from_slice(&since.nanos().to_le_bytes());
    put_count(out, windows.len())?;
    windows.iter().try_for_each(|window| window.encode(out))
}

/// A [`Call::Listed`](crate::remote::Call::Listed), after its tag.
pub(in crate::remote) fn read_listed(
    reader: &mut Reader<'_>,
) -> Result<(Vec<Window>, Deadline), DecodeError> {
    let since = Deadline::from_nanos(reader.read()?);
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MAX_WINDOWS) {
        return Err(DecodeError::Invalid);
    }
    let mut windows = Vec::new();
    for _ in 0..count {
        windows.push(Window::decode(reader)?);
    }
    Ok((windows, since))
}

/// How far a transaction across shards is to have come on a shard: see
/// [`Call::Txn`](crate::remote::Call::Txn).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Progress {
    /// Its part is prepared there, or decided already.
    Prepared,
    /// Its part for this turn of it, or a later one, is prepared there, or it is
    /// decided already ([`Claim::at_turn`](oleaph_storage::Claim::at_turn)).
    Turn(u32),
    /// It is decided there.
    Decided,
    /// It came as far as it did, if it began there at all: the proof is of
    /// where the shard stands.
    Any,
}

impl Progress {
    /// Whether a transaction at `stage`, or none, came this far.
    #[must_use]
    pub const fn is_reached_at(self, stage: Option<Stage>) -> bool {
        match (self, stage) {
            (Self::Turn(sought), Some(Stage::Prepared { turn, .. })) => turn >= sought,
            (Self::Prepared | Self::Turn(_), stage) => stage.is_some(),
            (Self::Decided, stage) => matches!(stage, Some(Stage::Decided { .. })),
            (Self::Any, _) => true,
        }
    }

    /// Appends `1`, `2` or `3`, or `4 | turn u32`.
    pub(in crate::remote) fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Prepared => out.push(1),
            Self::Decided => out.push(2),
            Self::Any => out.push(3),
            Self::Turn(turn) => {
                out.push(4);
                out.extend_from_slice(&turn.to_le_bytes());
            }
        }
    }

    /// Reads what [`Progress::encode`] wrote.
    pub(in crate::remote) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            1 => Ok(Self::Prepared),
            2 => Ok(Self::Decided),
            3 => Ok(Self::Any),
            4 => Ok(Self::Turn(reader.read()?)),
            _ => Err(DecodeError::Invalid),
        }
    }
}
