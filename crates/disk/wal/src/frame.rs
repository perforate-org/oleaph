//! Record frames: `payload len u32 | crc32c u32 | lsn u64 | payload`.
//!
//! [`END`] is no frame's header: read as one, its length is too large.
//! It marks where the records end in a segment written over an old one,
//! whose old frames lie past it. Nor is a [`SyncMark`], which stands
//! between batches: `magic "OLSY" | crc32c u32 | lsn u64`.

use std::io;

use memchr::memmem;

use crate::bytes;
use crate::checksum::crc32c;
use crate::error::{Error, InvalidFrame, Result};
use crate::lsn::Lsn;
use crate::seal::MAX_SEAL_LEN;

/// Size of the frame header in bytes.
pub(crate) const HEADER_LEN: usize = 16;

/// Largest payload a record can hold, in bytes.
pub const MAX_PAYLOAD_LEN: usize = 64 * 1024 * 1024;

/// Largest payload a frame can hold: a record's payload and its seal.
const MAX_FRAME_PAYLOAD_LEN: usize = MAX_PAYLOAD_LEN + MAX_SEAL_LEN;

/// Marks the end of the records, where more bytes follow.
pub(crate) const END: [u8; HEADER_LEN] = *b"OLWL end mark\0\0\0";

/// Starts a [`SyncMark`].
const SYNCED: [u8; 4] = *b"OLSY";

/// A number drawn for each segment, which goes into the checksum of its
/// sync marks: what a record holds, or what the file held before the
/// segment was written over it, never reads as one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Salt(u64);

impl Salt {
    /// Size of its encoding in bytes.
    pub(crate) const LEN: usize = 8;

    /// Draws one.
    pub(crate) fn draw() -> io::Result<Self> {
        let mut drawn = [0; Self::LEN];
        getrandom::fill(&mut drawn).map_err(io::Error::other)?;
        Ok(Self(u64::from_le_bytes(drawn)))
    }

    pub(crate) const fn new(salt: u64) -> Self {
        Self(salt)
    }

    pub(crate) const fn to_bytes(self) -> [u8; Self::LEN] {
        self.0.to_le_bytes()
    }
}

/// Says, between two batches, that the disk held every record before one
/// when the mark was written.
///
/// A crash can only tear what was not synced yet. So where a record does
/// not read, a mark further on that vouches for it tells damage, which may
/// have taken records somebody was told are durable, from the torn end of
/// a log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SyncMark {
    /// The first record it does not vouch for.
    before: Lsn,
}

impl SyncMark {
    /// Size of a mark in bytes: that of a frame's header, so that whoever
    /// reads headers reads a whole mark.
    pub(crate) const LEN: usize = HEADER_LEN;

    /// That the disk holds every record before `before`.
    pub(crate) const fn new(before: Lsn) -> Self {
        Self { before }
    }

    /// The first record it does not vouch for.
    pub(crate) const fn before(self) -> Lsn {
        self.before
    }

    /// Its bytes in the segment salted with `salt`.
    pub(crate) fn encode(self, salt: Salt) -> [u8; Self::LEN] {
        let lsn = self.before.get().to_le_bytes();
        let crc = crc32c(&[&SYNCED, &lsn, &salt.to_bytes()]).to_le_bytes();
        let mut mark = [0; Self::LEN];
        let fields = SYNCED.into_iter().chain(crc).chain(lsn);
        for (byte, field) in mark.iter_mut().zip(fields) {
            *byte = field;
        }
        mark
    }

    /// The mark at the start of `buf`, if there is one, of the segment
    /// salted with `salt`.
    pub(crate) fn decode(buf: &[u8], salt: Salt) -> Option<Self> {
        let mark: [u8; Self::LEN] = bytes::array_at(buf, 0)?;
        let before = Lsn::new(bytes::u64_at(&mark, 8)?);
        let found = Self { before };
        (found.encode(salt) == mark).then_some(found)
    }

    /// Whether `header`, read where a frame or a mark starts, starts a
    /// mark.
    pub(crate) fn starts(header: &[u8; HEADER_LEN]) -> bool {
        header.starts_with(&SYNCED)
    }

    /// The mark in `buf`, wherever it is, that vouches for record `lsn`.
    pub(crate) fn vouching(buf: &[u8], salt: Salt, lsn: Lsn) -> Option<Self> {
        memmem::find_iter(buf, &SYNCED)
            .filter_map(|at| Self::decode(buf.get(at..)?, salt))
            .find(|mark| mark.before > lsn)
    }
}

/// What the start of a buffer holds.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Decoded<'a> {
    /// Nothing: the buffer is empty, or starts with [`END`].
    End,
    /// A valid frame of `len` bytes.
    Record {
        lsn: Lsn,
        payload: &'a [u8],
        len: usize,
    },
    /// Bytes that are not a valid frame.
    Invalid(InvalidFrame),
}

/// What a record holds, as it goes into the log: bytes, or anything that
/// writes itself, which then needs no buffer of its own.
pub trait Payload {
    /// Appends the payload's bytes to `out`.
    ///
    /// # Errors
    ///
    /// When it has no encoding.
    fn put(&self, out: &mut Vec<u8>) -> io::Result<()>;
}

impl<T: AsRef<[u8]>> Payload for T {
    fn put(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(self.as_ref());
        Ok(())
    }
}

/// Appends the frame for `payload` at `lsn` to `out`, and with it the seal
/// `seal` makes of the payload's bytes, if any.
pub(crate) fn encode<S: AsRef<[u8]>>(
    lsn: Lsn,
    payload: &impl Payload,
    seal: impl FnOnce(&[u8]) -> Option<S>,
    out: &mut Vec<u8>,
) -> Result<()> {
    let at = out.len();
    out.extend_from_slice(&[0; HEADER_LEN]);
    let start = out.len();
    payload.put(out).map_err(Error::Unencodable)?;
    let bytes = out.get(start..).unwrap_or_default();
    let too_large = Error::PayloadTooLarge { len: bytes.len() };
    if bytes.len() > MAX_PAYLOAD_LEN {
        return Err(too_large);
    }
    if let Some(seal) = seal(bytes) {
        out.extend_from_slice(seal.as_ref());
    }
    let Some((header, sealed)) = out
        .get_mut(at..)
        .and_then(<[u8]>::split_first_chunk_mut::<HEADER_LEN>)
    else {
        return Err(too_large);
    };
    let len = u32::try_from(sealed.len())
        .map_err(|_| too_large)?
        .to_le_bytes();
    let lsn = lsn.get().to_le_bytes();
    let crc = crc32c(&[&len, &lsn, sealed]).to_le_bytes();
    let fields = len.into_iter().chain(crc).chain(lsn);
    for (byte, field) in header.iter_mut().zip(fields) {
        *byte = field;
    }
    Ok(())
}

/// Which record the frame that starts with `header` is, and how many
/// bytes follow the header in it: `None` for [`END`], or when no frame
/// is that long.
pub(crate) fn peek(header: &[u8; HEADER_LEN]) -> Option<(Lsn, usize)> {
    let len = usize::try_from(bytes::u32_at(header, 0)?).ok()?;
    let lsn = Lsn::new(bytes::u64_at(header, 8)?);
    (len <= MAX_FRAME_PAYLOAD_LEN).then_some((lsn, len))
}

/// Reads the frame at the start of `buf`.
pub(crate) fn decode(buf: &[u8]) -> Decoded<'_> {
    if buf.is_empty() || buf.starts_with(&END) {
        return Decoded::End;
    }
    let (Some(len), Some(crc), Some(lsn)) = (
        bytes::array_at::<4>(buf, 0),
        bytes::u32_at(buf, 4),
        bytes::array_at::<8>(buf, 8),
    ) else {
        return Decoded::Invalid(InvalidFrame::TruncatedHeader);
    };
    let Some(payload_len) = usize::try_from(u32::from_le_bytes(len))
        .ok()
        .filter(|len| *len <= MAX_FRAME_PAYLOAD_LEN)
    else {
        return Decoded::Invalid(InvalidFrame::Oversized);
    };
    let Some(payload) = buf
        .get(HEADER_LEN..)
        .and_then(|rest| rest.get(..payload_len))
    else {
        return Decoded::Invalid(InvalidFrame::TruncatedPayload);
    };
    if crc32c(&[&len, &lsn, payload]) != crc {
        return Decoded::Invalid(InvalidFrame::ChecksumMismatch);
    }
    Decoded::Record {
        lsn: Lsn::new(u64::from_le_bytes(lsn)),
        payload,
        len: HEADER_LEN.saturating_add(payload_len),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Decoded, HEADER_LEN, decode, encode};
    use crate::error::InvalidFrame;
    use crate::lsn::Lsn;

    /// The seal of a record that has none.
    const fn unsealed(_payload: &[u8]) -> Option<[u8; 0]> {
        None
    }

    fn framed(lsn: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        encode(Lsn::new(lsn), &payload, unsealed, &mut out).unwrap();
        out
    }

    #[test]
    fn a_header_says_which_record_it_is_and_how_long() {
        let frame = framed(7, b"abc");
        let peeked = super::peek(frame.first_chunk().unwrap());
        assert_eq!(peeked, Some((Lsn::new(7), 3)));
        assert_eq!(super::peek(&super::END), None, "no frame");
        let mut longest = [0; HEADER_LEN];
        let most = super::MAX_FRAME_PAYLOAD_LEN;
        longest[..4].copy_from_slice(&u32::try_from(most).unwrap().to_le_bytes());
        assert_eq!(super::peek(&longest), Some((Lsn::ZERO, most)));
        longest[..4].copy_from_slice(&u32::try_from(most + 1).unwrap().to_le_bytes());
        assert_eq!(super::peek(&longest), None, "too long");
    }

    #[test]
    fn the_largest_payload_fits() {
        let payload = vec![0; super::MAX_PAYLOAD_LEN];
        assert_eq!(super::MAX_PAYLOAD_LEN, 64 << 20, "64 MiB");
        let frame = framed(1, &payload);
        assert!(matches!(decode(&frame), Decoded::Record { .. }), "decodes");
    }

    #[test]
    fn a_seal_follows_the_payload_and_may_exceed_the_payload_limit() {
        let mut out = Vec::new();
        encode(Lsn::new(1), b"ab", |_| Some(b"cd"), &mut out).unwrap();
        assert!(
            matches!(
                decode(&out),
                Decoded::Record {
                    payload: b"abcd",
                    ..
                }
            ),
            "payload then seal"
        );
        let payload = vec![0; super::MAX_PAYLOAD_LEN];
        let seal = vec![0; crate::seal::MAX_SEAL_LEN];
        out.clear();
        encode(Lsn::new(1), &payload, |_| Some(&seal), &mut out).unwrap();
        assert!(
            matches!(decode(&out), Decoded::Record { .. }),
            "sealed maximum"
        );
        let too_large = vec![0; super::MAX_PAYLOAD_LEN + 1];
        assert!(
            encode(Lsn::new(1), &too_large, unsealed, &mut out).is_err(),
            "payload above the limit"
        );
    }

    #[test]
    fn a_payload_that_does_not_encode_is_refused() {
        struct Unsaid;
        impl super::Payload for Unsaid {
            fn put(&self, _out: &mut Vec<u8>) -> std::io::Result<()> {
                Err(std::io::Error::other("unsaid"))
            }
        }
        let refused = encode(Lsn::new(1), &Unsaid, unsealed, &mut Vec::new());
        assert!(
            matches!(refused, Err(crate::Error::Unencodable(_))),
            "{refused:?}"
        );
    }

    #[test]
    fn empty_buffer_is_the_end() {
        assert_eq!(decode(&[]), Decoded::End, "empty");
    }

    #[test]
    fn the_end_mark_ends_the_records_and_no_frame_starts_with_it() {
        let mut marked = super::END.to_vec();
        marked.extend_from_slice(&framed(1, b"stale"));
        assert_eq!(decode(&marked), Decoded::End, "marked");
        assert_eq!(
            decode(&super::END[..HEADER_LEN - 1]),
            Decoded::Invalid(InvalidFrame::TruncatedHeader),
            "short of a mark"
        );
        let mark: [u8; 4] = super::END[..4].try_into().unwrap();
        assert!(
            usize::try_from(u32::from_le_bytes(mark)).unwrap() > super::MAX_FRAME_PAYLOAD_LEN,
            "no frame is that long"
        );
    }

    #[test]
    fn short_header_is_truncated() {
        let frame = framed(1, b"abc");
        assert_eq!(
            decode(&frame[..HEADER_LEN - 1]),
            Decoded::Invalid(InvalidFrame::TruncatedHeader),
            "one byte short"
        );
    }

    #[test]
    fn short_payload_is_truncated() {
        let frame = framed(1, b"abc");
        assert_eq!(
            decode(&frame[..frame.len() - 1]),
            Decoded::Invalid(InvalidFrame::TruncatedPayload),
            "one byte short"
        );
    }

    #[test]
    fn huge_length_is_oversized() {
        let mut frame = framed(1, b"abc");
        frame[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            decode(&frame),
            Decoded::Invalid(InvalidFrame::Oversized),
            "length u32::MAX"
        );
    }

    #[test]
    fn a_zeroed_header_is_not_a_record() {
        assert_eq!(
            decode(&[0; HEADER_LEN]),
            Decoded::Invalid(InvalidFrame::ChecksumMismatch),
            "preallocated zeros"
        );
    }

    proptest! {
        #[test]
        fn roundtrip(lsn: u64, payload in proptest::collection::vec(any::<u8>(), 0..512), tail in proptest::collection::vec(any::<u8>(), 0..32)) {
            let mut buf = framed(lsn, &payload);
            let len = buf.len();
            buf.extend_from_slice(&tail);
            prop_assert_eq!(decode(&buf), Decoded::Record { lsn: Lsn::new(lsn), payload: &payload, len });
        }

        #[test]
        fn any_single_bit_flip_is_detected(payload in proptest::collection::vec(any::<u8>(), 1..64), byte in any::<prop::sample::Index>(), bit in 0_u32..8) {
            let mut buf = framed(9, &payload);
            let byte = byte.index(buf.len());
            buf[byte] ^= 1_u8.rotate_left(bit);
            prop_assert!(matches!(decode(&buf), Decoded::Invalid(_)), "flipped bit {bit} of byte {byte}");
        }

        #[test]
        fn arbitrary_bytes_never_panic(buf in proptest::collection::vec(any::<u8>(), 0..64)) {
            let _: Decoded<'_> = decode(&buf);
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::{Decoded, HEADER_LEN, decode, encode};
    use crate::lsn::Lsn;

    /// Decoding never panics and never reads past the buffer.
    #[kani::proof]
    #[kani::unwind(21)]
    fn decode_is_total() {
        let buf: [u8; 20] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        if let Decoded::Record {
            payload,
            len: frame,
            ..
        } = decode(&buf[..len])
        {
            assert!(frame <= len, "frame fits the buffer");
            assert_eq!(frame, HEADER_LEN + payload.len(), "frame length");
        }
    }

    /// Whatever is encoded decodes to itself.
    #[kani::proof]
    #[kani::unwind(21)]
    fn encode_then_decode_roundtrips() {
        let payload: [u8; 2] = kani::any();
        let len: usize = kani::any_where(|len| *len <= payload.len());
        let lsn = Lsn::new(kani::any());
        let mut out = Vec::new();
        assert!(
            encode(lsn, &&payload[..len], |_| None::<[u8; 0]>, &mut out).is_ok(),
            "small payload"
        );
        assert_eq!(
            decode(&out),
            Decoded::Record {
                lsn,
                payload: &payload[..len],
                len: out.len()
            },
            "roundtrip"
        );
    }
}
