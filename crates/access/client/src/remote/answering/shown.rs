//! The calls that come with proofs of what another shard did, past their tags.
//!
//! ```text
//! delivered = count u32 | id* | bytes(proof)
//! grounded = bytes(command) | count u32 | bytes(proof)*
//! ```

use std::collections::BTreeSet;
use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{Command, MAX_PARTS, MessageId};

use crate::remote::{ASKED, DELIVER, GROUNDED, put_count};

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
