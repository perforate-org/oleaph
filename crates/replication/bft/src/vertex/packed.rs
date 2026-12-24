//! Commands as they travel: packed once, by the member that offers them.
//!
//! The commands of a block name the same keys again and again. So their
//! author packs them, its header names the packed bytes by their hash, and
//! every other member keeps and sends on the very bytes it was given:
//! nobody packs them again.
//!
//! Packed bytes are a tag, then for 0 the bytes as they are, and for 1
//! their count, `u32`, and one LZ4 block. An author takes the shorter, so
//! packed bytes are one more than the plain ones at most.

use lz4_flex::block::{compress, decompress};
use oleaph_codec::{DecodeError, Reader};

/// The tag of bytes as they are.
const PLAIN: u8 = 0;

/// The tag of an LZ4 block.
const LZ4: u8 = 1;

/// `bytes`, packed.
pub(super) fn pack(bytes: &[u8]) -> Vec<u8> {
    let block = compress(bytes);
    // No commands are longer than a `u32` holds.
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_le_bytes();
    if block.len().saturating_add(len.len()) < bytes.len() {
        [&[LZ4], &len[..], &block].concat()
    } else {
        [&[PLAIN], bytes].concat()
    }
}

/// The bytes that `packed` holds, `most` at most.
///
/// # Errors
///
/// When it holds more, or none.
pub(super) fn unpack(packed: &[u8], most: usize) -> Result<Vec<u8>, DecodeError> {
    let mut reader = Reader::new(packed);
    match reader.read()? {
        PLAIN if reader.remaining() <= most => Ok(reader.rest().to_vec()),
        LZ4 => {
            let len: u32 = reader.read()?;
            let len = usize::try_from(len).ok().filter(|len| *len <= most);
            // It takes this much memory before it reads any, and no more.
            let len = len.ok_or(DecodeError::Invalid)?;
            let bytes = decompress(reader.rest(), len).map_err(|_| DecodeError::Invalid)?;
            (bytes.len() == len)
                .then_some(bytes)
                .ok_or(DecodeError::Invalid)
        }
        PLAIN => Err(DecodeError::Invalid),
        other => Err(DecodeError::Tag(other)),
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use proptest::prelude::*;

    use super::{LZ4, PLAIN, compress, pack, unpack};

    #[test]
    fn bytes_that_repeat_pack_short_and_others_stay_as_they_are() {
        let alike = pack(&[7; 1_000]);
        assert_eq!(alike.first(), Some(&LZ4));
        assert!(alike.len() < 40, "{}", alike.len());
        let few = pack(&[1, 2, 3]);
        assert_eq!(few, [PLAIN, 1, 2, 3]);
        assert_eq!(pack(&[]), [PLAIN]);
    }

    #[test]
    fn bytes_that_pack_no_shorter_stay_as_they_are() {
        let mut runs = (0..64).map(|len| vec![7; len]);
        let even = runs.find(|run| compress(run).len() + 4 == run.len());
        assert_eq!(pack(&even.unwrap()).first(), Some(&PLAIN));
    }

    #[test]
    fn no_more_is_unpacked_than_is_asked_for() {
        for bytes in [vec![7; 1_000], (0..100).collect()] {
            let packed = pack(&bytes);
            assert_eq!(unpack(&packed, bytes.len()), Ok(bytes.clone()));
            let short = bytes.len() - 1;
            assert_eq!(unpack(&packed, short), Err(DecodeError::Invalid));
        }
    }

    #[test]
    fn bytes_nobody_packed_are_refused() {
        assert!(unpack(&[], 9).is_err());
        assert_eq!(unpack(&[2, 0], 9), Err(DecodeError::Tag(2)));
        let mut packed = pack(&[7; 100]);
        // The count says more or fewer than the block holds.
        packed[1] = 101;
        assert_eq!(unpack(&packed, 1_000), Err(DecodeError::Invalid), "more");
        packed[1] = 99;
        assert_eq!(unpack(&packed, 1_000), Err(DecodeError::Invalid), "fewer");
    }

    proptest! {
        #[test]
        fn bytes_come_back_as_they_were(
            bytes in prop::collection::vec(0_u8..4, 0..300),
        ) {
            let packed = pack(&bytes);
            prop_assert!(packed.len().saturating_sub(1) <= bytes.len());
            prop_assert_eq!(unpack(&packed, bytes.len()), Ok(bytes));
        }

        #[test]
        fn unpacking_any_bytes_is_total(
            bytes in prop::collection::vec(any::<u8>(), 0..64),
            most in 0_usize..512,
        ) {
            if let Ok(held) = unpack(&bytes, most) {
                prop_assert!(held.len() <= most);
            }
        }
    }
}
