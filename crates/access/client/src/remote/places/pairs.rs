//! Keys and values, as calls and replies hold them.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_storage::KeyValue;

use crate::remote::{MOST_LATEST, NONE, SOME, put_count};

/// Writes a value that may be absent.
pub(crate) fn put_value(out: &mut Vec<u8>, value: Option<&[u8]>) -> io::Result<()> {
    match value {
        None => out.push(NONE),
        Some(value) => {
            out.push(SOME);
            put_bytes(out, value)?;
        }
    }
    Ok(())
}

/// Writes `tag`, then `keys`, at most [`MOST_LATEST`] of them, as
/// [`read_keys`] reads them.
pub(crate) fn put_keys(out: &mut Vec<u8>, tag: u8, keys: &[Vec<u8>]) -> io::Result<()> {
    out.push(tag);
    put_count(out, keys.len())?;
    keys.iter().try_for_each(|key| put_bytes(out, key))
}

/// Reads keys [`put_keys`] wrote, refusing more than [`MOST_LATEST`].
pub(crate) fn read_keys(reader: &mut Reader<'_>) -> Result<Vec<Vec<u8>>, DecodeError> {
    let count = reader.read::<u32>()?;
    if usize::try_from(count).map_or(true, |count| count > MOST_LATEST) {
        return Err(DecodeError::Invalid);
    }
    let mut keys = Vec::new();
    for _ in 0..count {
        keys.push(reader.bytes()?.to_vec());
    }
    Ok(keys)
}

/// Reads a value that may be absent.
pub(crate) fn read_value(reader: &mut Reader<'_>) -> Result<Option<Vec<u8>>, DecodeError> {
    match reader.read::<u8>()? {
        NONE => Ok(None),
        SOME => Ok(Some(reader.bytes()?.to_vec())),
        other => Err(DecodeError::Tag(other)),
    }
}

/// Appends `entries` as [`read_pairs`] reads them.
pub(crate) fn put_pairs(out: &mut Vec<u8>, entries: &[KeyValue]) -> io::Result<()> {
    put_count(out, entries.len())?;
    entries.iter().try_for_each(|(key, value)| {
        put_bytes(out, key)?;
        put_bytes(out, value)
    })
}

/// Reads entries: `count u32 (bytes(key) bytes(value))*`.
pub(crate) fn read_pairs(reader: &mut Reader<'_>) -> Result<Vec<KeyValue>, DecodeError> {
    let mut entries = Vec::new();
    for _ in 0..reader.read::<u32>()? {
        entries.push((reader.bytes()?.to_vec(), reader.bytes()?.to_vec()));
    }
    Ok(entries)
}
