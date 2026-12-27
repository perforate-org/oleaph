//! The parts of apps' bodies that a shard holds, as a controller asks of
//! them.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::{AppName, Digest, Lacked, Packed};

use super::procedure::utf8;
use super::{LACKED, LACKING, PART, PARTED, put_count};

/// Appends which of `parts` of the next version of `app` are lacking, as a
/// question, tagged.
pub(super) fn put_lacking(out: &mut Vec<u8>, app: &AppName, parts: &[Digest]) -> io::Result<()> {
    out.push(LACKING);
    put_bytes(out, app.as_str().as_bytes())?;
    put_count(out, parts.len())?;
    for part in parts {
        part.encode(out);
    }
    Ok(())
}

/// Reads what [`put_lacking`] wrote past its tag.
pub(super) fn read_lacking(reader: &mut Reader<'_>) -> Result<(AppName, Vec<Digest>), DecodeError> {
    let app = utf8(reader)?;
    let app = app.parse().map_err(|_| DecodeError::Invalid)?;
    let mut parts = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        parts.push(Digest::decode(reader)?);
    }
    Ok((app, parts))
}

/// Appends which parts are lacking, tagged.
pub(super) fn put_lacked(out: &mut Vec<u8>, lacked: &[Lacked]) -> io::Result<()> {
    out.push(LACKED);
    put_count(out, lacked.len())?;
    for part in lacked {
        part.encode(out);
    }
    Ok(())
}

/// Reads what [`put_lacked`] wrote past its tag.
pub(super) fn read_lacked(reader: &mut Reader<'_>) -> Result<Vec<Lacked>, DecodeError> {
    let mut lacked = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        lacked.push(Lacked::decode(reader)?);
    }
    Ok(lacked)
}

/// Appends the question for the part of `digest`, tagged.
pub(super) fn put_asked(out: &mut Vec<u8>, digest: Digest) {
    out.push(PART);
    digest.encode(out);
}

/// Appends a part, if there is one, tagged.
pub(super) fn put_part(out: &mut Vec<u8>, part: Option<&Packed>) -> io::Result<()> {
    out.extend_from_slice(&[PARTED, u8::from(part.is_some())]);
    part.map_or(Ok(()), |part| put_bytes(out, part.bytes()))
}

/// Reads what [`put_part`] wrote past its tag.
pub(super) fn read_part(reader: &mut Reader<'_>) -> Result<Option<Packed>, DecodeError> {
    match reader.read::<u8>()? {
        0 => Ok(None),
        1 => Ok(Some(Packed::kept(reader.bytes()?))),
        other => Err(DecodeError::Tag(other)),
    }
}
