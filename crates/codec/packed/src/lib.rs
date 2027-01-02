//! Bytes as they are kept and sent where many are alike: packed.
//!
//! Packed bytes are a tag, then for 0 the bytes as they are, for 1 their
//! count, `u32`, and one LZ4 block, and for 2 their count and one Zstandard
//! frame. Whoever packs takes the shorter, so packed bytes are one more than
//! the plain ones at most.

use lz4_flex::block::{compress, decompress};
use oleaph_codec::{DecodeError, Reader};

/// The tag of bytes as they are.
const PLAIN: u8 = 0;

/// The tag of an LZ4 block.
const LZ4: u8 = 1;

/// The tag of a Zstandard frame.
const ZSTD: u8 = 2;

/// `bytes`, packed in little time: for those sent, or soon written anew.
#[must_use]
pub fn pack(bytes: &[u8]) -> Vec<u8> {
    shorter(LZ4, &compress(bytes), bytes)
}

/// `bytes`, packed into about a third less than by [`pack`], in three times
/// the time: for those that stay. Who unpacks them takes some microseconds
/// longer for each page of a few kilobytes.
#[cfg(feature = "close")]
#[must_use]
pub fn pack_close(bytes: &[u8]) -> Vec<u8> {
    close::compress(bytes).map_or_else(|| pack(bytes), |frame| shorter(ZSTD, &frame, bytes))
}

/// `block`, which `tag` says how to read, or `bytes` as they are if it is no
/// shorter.
fn shorter(tag: u8, block: &[u8], bytes: &[u8]) -> Vec<u8> {
    let len = u32::try_from(bytes.len()).map(u32::to_le_bytes);
    match len {
        Ok(len) if block.len().saturating_add(len.len()) < bytes.len() => {
            [&[tag], &len[..], block].concat()
        }
        _ => [&[PLAIN], bytes].concat(),
    }
}

/// The bytes that `packed` holds, `most` at most.
///
/// # Errors
///
/// When it holds more, or none.
pub fn unpack(packed: &[u8], most: usize) -> Result<Vec<u8>, DecodeError> {
    let mut reader = Reader::new(packed);
    match reader.read()? {
        PLAIN if reader.remaining() <= most => Ok(reader.rest().to_vec()),
        PLAIN => Err(DecodeError::Invalid),
        LZ4 => {
            let len = count(&mut reader, most)?;
            exactly(len, decompress(reader.rest(), len).ok())
        }
        #[cfg(feature = "close")]
        ZSTD => {
            let len = count(&mut reader, most)?;
            exactly(len, close::decompress(reader.rest(), len))
        }
        other => Err(DecodeError::Tag(other)),
    }
}

/// How many bytes a block says it holds, `most` at most: unpacking it takes
/// this much memory before it reads any, and no more.
fn count(reader: &mut Reader<'_>, most: usize) -> Result<usize, DecodeError> {
    let len: u32 = reader.read()?;
    let len = usize::try_from(len).ok().filter(|len| *len <= most);
    len.ok_or(DecodeError::Invalid)
}

/// `bytes`, if they are `len`.
fn exactly(len: usize, bytes: Option<Vec<u8>>) -> Result<Vec<u8>, DecodeError> {
    bytes
        .filter(|bytes| bytes.len() == len)
        .ok_or(DecodeError::Invalid)
}

/// Zstandard. What packs and unpacks is kept by each thread: to make one
/// takes longer than a page does.
#[cfg(feature = "close")]
mod close {
    use std::cell::RefCell;
    use std::io;

    use zstd::bulk::{Compressor, Decompressor};

    /// How hard it tries. More makes pages hardly shorter.
    const LEVEL: i32 = 1;

    thread_local! {
        static PACKING: RefCell<Option<Compressor<'static>>> = const { RefCell::new(None) };
        static UNPACKING: RefCell<Option<Decompressor<'static>>> = const { RefCell::new(None) };
    }

    pub(super) fn compress(bytes: &[u8]) -> Option<Vec<u8>> {
        PACKING.with_borrow_mut(|kept| made(kept, || Compressor::new(LEVEL))?.compress(bytes).ok())
    }

    pub(super) fn decompress(frame: &[u8], len: usize) -> Option<Vec<u8>> {
        UNPACKING.with_borrow_mut(|kept| made(kept, Decompressor::new)?.decompress(frame, len).ok())
    }

    /// What is `kept`, which `make` makes the first time.
    fn made<T>(kept: &mut Option<T>, make: impl FnOnce() -> io::Result<T>) -> Option<&mut T> {
        if kept.is_none() {
            *kept = make().ok();
        }
        kept.as_mut()
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::DecodeError;
    use proptest::prelude::*;

    use super::{LZ4, PLAIN, ZSTD, compress, pack, unpack};

    /// Each way to pack, with its tag.
    type Way = (u8, fn(&[u8]) -> Vec<u8>);

    const WAYS: &[Way] = &[
        (LZ4, pack),
        #[cfg(feature = "close")]
        (ZSTD, super::pack_close),
    ];

    #[test]
    fn bytes_that_repeat_pack_short_and_others_stay_as_they_are() {
        for (tag, pack) in WAYS {
            let alike = pack(&[7; 1_000]);
            assert_eq!(alike.first(), Some(tag));
            assert!(alike.len() < 40, "{}", alike.len());
            let few = pack(&[1, 2, 3]);
            assert_eq!(few, [PLAIN, 1, 2, 3]);
            assert_eq!(pack(&[]), [PLAIN]);
        }
    }

    #[test]
    fn bytes_that_pack_no_shorter_stay_as_they_are() {
        let mut runs = (0..64).map(|len| vec![7; len]);
        let even = runs.find(|run| compress(run).len() + 4 == run.len());
        assert_eq!(pack(&even.unwrap()).first(), Some(&PLAIN));
    }

    #[test]
    fn no_more_is_unpacked_than_is_asked_for() {
        let both = [vec![7; 1_000], (0..100).collect()];
        for (bytes, (_, pack)) in both
            .iter()
            .flat_map(|one| WAYS.iter().map(move |way| (one, way)))
        {
            let packed = pack(bytes);
            assert_eq!(unpack(&packed, bytes.len()), Ok(bytes.clone()));
            let short = bytes.len() - 1;
            assert_eq!(unpack(&packed, short), Err(DecodeError::Invalid));
        }
    }

    #[test]
    fn bytes_nobody_packed_are_refused() {
        assert!(unpack(&[], 9).is_err());
        assert_eq!(unpack(&[ZSTD + 1, 0], 9), Err(DecodeError::Tag(ZSTD + 1)));
        for (_, pack) in WAYS {
            let mut packed = pack(&[7; 100]);
            // The count says more or fewer than the block holds.
            packed[1] = 101;
            assert_eq!(unpack(&packed, 1_000), Err(DecodeError::Invalid), "more");
            packed[1] = 99;
            assert_eq!(unpack(&packed, 1_000), Err(DecodeError::Invalid), "fewer");
        }
    }

    proptest! {
        #[test]
        fn bytes_come_back_as_they_were(
            bytes in prop::collection::vec(0_u8..4, 0..300),
        ) {
            for (_, pack) in WAYS {
                let packed = pack(&bytes);
                prop_assert!(packed.len().saturating_sub(1) <= bytes.len());
                prop_assert_eq!(unpack(&packed, bytes.len()), Ok(bytes.clone()));
            }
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
