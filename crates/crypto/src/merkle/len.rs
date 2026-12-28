//! Lengths as what lies on disk of a tree has them, its pages and the notes
//! of its plots: one byte for a short one.

use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader};

/// The byte that says that the length follows, `u32`.
const WIDE: u8 = u8::MAX;

/// Writes `len`.
///
/// # Errors
///
/// When it is more than a `u32`, or `out` fails.
pub fn put_len(out: &mut impl Write, len: usize) -> io::Result<()> {
    match u8::try_from(len) {
        Ok(short) if short < WIDE => out.write_all(&[short]),
        Ok(_) | Err(_) => {
            let wide = u32::try_from(len).map_err(io::Error::other)?;
            out.write_all(&[WIDE])?;
            out.write_all(&wide.to_le_bytes())
        }
    }
}

/// Reads what [`put_len`] wrote.
///
/// # Errors
///
/// When `reader` ends before it does.
pub fn read_len(reader: &mut Reader<'_>) -> Result<usize, DecodeError> {
    let short = reader.read::<u8>()?;
    if short < WIDE {
        return Ok(usize::from(short));
    }
    usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Invalid)
}

/// How many bytes [`put_len`] writes for `len`.
#[must_use]
pub const fn width(len: usize) -> usize {
    if len < 0xff { 1 } else { 5 }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::Reader;

    use super::{put_len, read_len, width};

    #[test]
    fn a_length_reads_back_in_the_bytes_it_was_to_take() {
        for len in [0, 1, 254, 255, 256, 70_000] {
            let mut bytes = Vec::new();
            put_len(&mut bytes, len).unwrap();
            assert_eq!(bytes.len(), width(len), "{len}");
            assert_eq!(read_len(&mut Reader::new(&bytes)), Ok(len));
        }
    }
}
