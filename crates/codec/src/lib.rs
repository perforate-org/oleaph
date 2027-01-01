//! Little-endian, length-prefixed binary encoding shared by Oleaph DB's log
//! records, snapshots and messages.
//!
//! Writers append fixed-width little-endian integers and [`put_bytes`]
//! values; a [`Reader`] takes them back off the front of a buffer and fails
//! with a [`DecodeError`] instead of reading past its end. A [`Format`]
//! frames a whole file or message: magic bytes and a version up front, a
//! CRC-32C at the end.
//!
//! ```
//! use oleaph_codec::{Reader, put_bytes};
//!
//! let mut out = vec![7];
//! put_bytes(&mut out, b"abc")?;
//! let mut reader = Reader::new(&out);
//! assert_eq!(reader.read::<u8>()?, 7);
//! assert_eq!(reader.bytes()?, b"abc");
//! reader.finish()?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod format;
mod level;
pub mod order;
mod reader;
mod walk;

use std::io::{self, Write};
use std::net::SocketAddr;

pub use format::Format;
pub use level::Level;
pub use reader::{Readable, Reader};
pub use walk::{Cursor, Order};

/// Why bytes could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DecodeError {
    /// The input ends in the middle of a value.
    #[error("input ends early")]
    Truncated,
    /// Bytes are left over after the last value.
    #[error("unexpected bytes after the end")]
    Trailing,
    /// The checksum does not match the contents.
    #[error("checksum does not match")]
    Checksum,
    /// The input does not start with the expected magic bytes.
    #[error("not an Oleaph DB file")]
    Magic,
    /// The format version is not one this build reads.
    #[error("unknown format version {0}")]
    Version(u8),
    /// It is of a level that this release does not know.
    #[error("it is of compatibility {0}, which this release does not know")]
    Level(Level),
    /// A tag byte names nothing this build knows.
    #[error("unknown tag {0}")]
    Tag(u8),
    /// A value is well formed but not valid: a key that is not a curve
    /// point, or a set that names a member it does not hold.
    #[error("a value is not valid")]
    Invalid,
}

/// A length that does not fit the `u32` prefix.
#[derive(Debug, thiserror::Error)]
#[error("value of {0} bytes is too long to encode")]
struct TooLong(usize);

/// Writes `count` as a `u32`, before so many things.
///
/// # Errors
///
/// When `count` is more than `u32::MAX`, or when `out` fails.
pub fn put_count(out: &mut (impl Write + ?Sized), count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(io::Error::other)?;
    out.write_all(&count.to_le_bytes())
}

/// Writes `bytes` with a `u32` length prefix.
///
/// # Errors
///
/// When `bytes` is longer than `u32::MAX`, or when `out` fails.
pub fn put_bytes(out: &mut (impl Write + ?Sized), bytes: &[u8]) -> io::Result<()> {
    let len = u32::try_from(bytes.len()).map_err(|_| io::Error::other(TooLong(bytes.len())))?;
    out.write_all(&len.to_le_bytes())?;
    out.write_all(bytes)
}

/// Appends what `write` appends to `out`, with a `u32` length prefix, as
/// [`put_bytes`] would write it.
///
/// # Errors
///
/// When it is longer than `u32::MAX`, or when `write` fails: `out` then ends
/// in part of it.
pub fn put_sized<W>(out: &mut Vec<u8>, write: W) -> io::Result<()>
where
    W: FnOnce(&mut Vec<u8>) -> io::Result<()>,
{
    let at = out.len();
    out.extend_from_slice(&[0; 4]);
    write(out)?;
    if let Some((prefix, bytes)) = out
        .get_mut(at..)
        .and_then(<[u8]>::split_first_chunk_mut::<4>)
    {
        let len = u32::try_from(bytes.len()).map_err(|_| io::Error::other(TooLong(bytes.len())))?;
        *prefix = len.to_le_bytes();
    }
    Ok(())
}

/// The tag of an IPv4 address.
const V4: u8 = 4;
/// The tag of an IPv6 address.
const V6: u8 = 6;

/// Appends `addr` as `4 [4] port u16` or `6 [16] port u16`, which
/// [`Reader::read`] reads back as a [`SocketAddr`].
pub fn put_addr(out: &mut Vec<u8>, addr: SocketAddr) {
    match addr {
        SocketAddr::V4(addr) => {
            out.push(V4);
            out.extend_from_slice(&addr.ip().octets());
        }
        SocketAddr::V6(addr) => {
            out.push(V6);
            out.extend_from_slice(&addr.ip().octets());
        }
    }
    out.extend_from_slice(&addr.port().to_le_bytes());
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::{Reader, put_bytes, put_count, put_sized};

    #[test]
    fn a_count_is_read_as_it_was_written() {
        let mut out = Vec::new();
        put_count(&mut out, 0x0102_0304).unwrap();
        assert_eq!(Reader::new(&out).read::<u32>().unwrap(), 0x0102_0304);
        let _many = put_count(&mut out, usize::MAX).unwrap_err();
        assert_eq!(out.len(), 4, "nothing is written of what does not fit");
    }

    #[test]
    fn what_writes_itself_goes_behind_its_length_as_bytes_do() {
        let (mut sized, mut bytes) = (vec![9], vec![9]);
        for value in [&b"abc"[..], b""] {
            put_sized(&mut sized, |out| {
                out.extend_from_slice(value);
                Ok(())
            })
            .unwrap();
            put_bytes(&mut bytes, value).unwrap();
        }
        assert_eq!(sized, bytes);
        let failed = put_sized(&mut sized, |_| Err(io::Error::other("no encoding")));
        assert_eq!(failed.unwrap_err().to_string(), "no encoding");
    }
}
