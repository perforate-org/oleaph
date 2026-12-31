//! What a courier asks of a Byzantine fault tolerant shard about the mails
//! its apps sent a daemon, as [`Call::Mails`](crate::remote::Call::Mails).
//!
//! ```text
//! asked = bytes(daemon) (0 | 1 at u64 | index u32)
//! ```

use std::io;

use oleaph_codec::{DecodeError, Reader};
use oleaph_storage::{DaemonName, OutcallId, Version};

use crate::remote::procedure::utf8;
use crate::remote::{MAILS, NONE, SOME, put_tagged};

/// Appends the question about the mails to `daemon` past `after`, tagged.
pub(in crate::remote) fn put(
    out: &mut Vec<u8>,
    daemon: &DaemonName,
    after: Option<OutcallId>,
) -> io::Result<()> {
    put_tagged(out, MAILS, daemon.to_string().as_bytes())?;
    let Some((at, index)) = after.map(OutcallId::parts) else {
        out.push(NONE);
        return Ok(());
    };
    out.push(SOME);
    out.extend_from_slice(&at.get().to_le_bytes());
    out.extend_from_slice(&index.to_le_bytes());
    Ok(())
}

/// Reads what [`put`] wrote past its tag.
pub(in crate::remote) fn read(
    reader: &mut Reader<'_>,
) -> Result<(DaemonName, Option<OutcallId>), DecodeError> {
    let daemon = utf8(reader)?;
    let daemon = daemon.parse().map_err(|_| DecodeError::Invalid)?;
    let after = match reader.read::<u8>()? {
        NONE => None,
        SOME => {
            let at = Version::new(reader.read()?);
            Some(OutcallId::new(at, reader.read()?))
        }
        other => return Err(DecodeError::Tag(other)),
    };
    Ok((daemon, after))
}
