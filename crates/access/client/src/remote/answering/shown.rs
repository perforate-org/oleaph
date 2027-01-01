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
use oleaph_storage::{Command, Deadline, MAX_PARTS, MessageId, Window};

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
