//! Numbers in as few bytes as they take: unsigned LEB128.

use leb128fmt::{decode_uint_slice, encode_uint_slice, max_len};
use oleaph_codec::{DecodeError, Reader};

/// Appends `number`.
pub(super) fn put(out: &mut Vec<u8>, number: u64) {
    let mut end = out.len();
    out.resize(end.saturating_add(max_len::<64>()), 0);
    let _len: Option<usize> = encode_uint_slice::<_, 64>(number, out, &mut end);
    out.truncate(end);
}

/// Takes a number off the front of `reader`.
pub(super) fn take(reader: &mut Reader<'_>) -> Result<u64, DecodeError> {
    let mut len = 0;
    let number = decode_uint_slice::<u64, 64>(reader.clone().rest(), &mut len);
    let _taken = reader.take(len)?;
    number.map_err(|error| {
        if error.is_more_bytes_needed() {
            DecodeError::Truncated
        } else {
            DecodeError::Invalid
        }
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_number_that_does_not_end_is_none() {
        assert_eq!(take(&mut Reader::new(&[])), Err(DecodeError::Truncated));
        assert_eq!(take(&mut Reader::new(&[0x80])), Err(DecodeError::Truncated));
        let long = take(&mut Reader::new(&[0xff; 11]));
        assert_eq!(long, Err(DecodeError::Invalid));
    }

    proptest! {
        #[test]
        fn numbers_come_back(number: u64, bits in 0_u32..64) {
            let number = number >> bits;
            let mut out = vec![7];
            put(&mut out, number);
            prop_assert!(out.len() <= 11);
            prop_assert!(number >= 128 || out.len() == 2, "a small one takes a byte");
            let mut reader = Reader::new(&out);
            prop_assert_eq!(reader.read::<u8>(), Ok(7), "what was there");
            prop_assert_eq!(take(&mut reader), Ok(number));
            prop_assert_eq!(reader.finish(), Ok(()));
        }
    }
}
