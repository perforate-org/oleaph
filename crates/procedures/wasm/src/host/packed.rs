//! Lists of keys and values as one list of bytes, which an app written in JS
//! takes in, and hands over, in a fraction of the time that a list of lists
//! takes.
//!
//! `crates/procedures/js/src/db.ts` lays out and reads the same.

use std::io;

use oleaph_codec::{DecodeError, Reader, put_bytes};

/// A key and its value.
pub(super) type Entry = (Vec<u8>, Vec<u8>);

/// `entries`, packed.
pub(super) fn entries(entries: &[Entry]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    for (key, value) in entries {
        put_bytes(&mut out, key)?;
        put_bytes(&mut out, value)?;
    }
    Ok(out)
}

/// What keys hold, packed: a one and the value, or a zero.
pub(super) fn values(values: &[Option<Vec<u8>>]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    for value in values {
        out.push(u8::from(value.is_some()));
        if let Some(value) = value {
            put_bytes(&mut out, value)?;
        }
    }
    Ok(out)
}

/// The entries that `packed` holds.
pub(super) fn read_entries(packed: &[u8]) -> Result<Vec<Entry>, DecodeError> {
    read(packed, |reader| {
        Ok((reader.bytes()?.to_vec(), reader.bytes()?.to_vec()))
    })
}

/// The keys that `packed` holds.
pub(super) fn read_keys(packed: &[u8]) -> Result<Vec<Vec<u8>>, DecodeError> {
    read(packed, |reader| Ok(reader.bytes()?.to_vec()))
}

/// What `one` reads of `packed`, over and over until nothing is left.
fn read<T>(
    packed: &[u8],
    one: impl Fn(&mut Reader<'_>) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    let mut reader = Reader::new(packed);
    let mut all = Vec::new();
    while reader.remaining() > 0 {
        all.push(one(&mut reader)?);
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::{entries, read_entries, read_keys, values};

    #[test]
    fn entries_read_back_as_they_were_packed() {
        let held = vec![
            (b"a".to_vec(), b"one".to_vec()),
            (Vec::new(), Vec::new()),
            (b"b".to_vec(), vec![0; 300]),
        ];
        let packed = entries(&held).unwrap();
        assert_eq!(&packed[..12], b"\x01\0\0\0a\x03\0\0\0one");
        assert_eq!(read_entries(&packed).unwrap(), held);
        assert_eq!(read_entries(b"").unwrap(), Vec::new());
        assert_eq!(read_keys(&packed).unwrap().len(), 6);
    }

    #[test]
    fn a_value_that_is_not_there_is_a_zero() {
        let packed = values(&[None, Some(b"x".to_vec()), Some(Vec::new())]).unwrap();
        assert_eq!(packed, b"\0\x01\x01\0\0\0x\x01\0\0\0\0");
    }

    #[test]
    fn what_is_cut_short_is_no_list() {
        let packed = entries(&[(b"a".to_vec(), b"one".to_vec())]).unwrap();
        for end in 1..packed.len() {
            assert!(read_entries(&packed[..end]).is_err(), "{end}");
        }
        assert!(read_keys(b"\x02\0\0\0a").is_err());
    }
}
