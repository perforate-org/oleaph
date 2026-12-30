//! The number of a request.

use std::fmt;
use std::str::FromStr;

use crate::Moment;

/// The number of a request, which every node that worked on it writes with
/// what it logs of it: a UUID (RFC 9562).
///
/// One that a node [issued](RequestId::issued) is of version 7 and tells when.
/// One [made of a hash](RequestId::hashed), so that several nodes give the
/// same request the same number without a word between them, is of version 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RequestId([u8; 16]);

/// What is no [`RequestId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a request number is 32 hexadecimal digits, with or without hyphens")]
#[non_exhaustive]
pub struct BadRequestId;

/// The version of a number that tells when it was issued.
const ISSUED: u8 = 7;
/// The version of a number made of a hash.
const HASHED: u8 = 8;

impl RequestId {
    /// The number of a request that came in at `at`, told from others of the
    /// same millisecond by `random`.
    #[must_use]
    pub const fn issued(at: Moment, random: [u8; 10]) -> Self {
        let [_, _, t0, t1, t2, t3, t4, t5] = at.millis().to_be_bytes();
        let [r0, r1, r2, r3, r4, r5, r6, r7, r8, r9] = random;
        Self::versioned(
            [
                t0, t1, t2, t3, t4, t5, r0, r1, r2, r3, r4, r5, r6, r7, r8, r9,
            ],
            ISSUED,
        )
    }

    /// As [`Self::issued`], of what the system has that is random, unless it
    /// has nothing.
    #[must_use]
    pub fn drawn(at: Moment) -> Option<Self> {
        let mut random = [0; 10];
        getrandom::fill(&mut random).ok()?;
        Some(Self::issued(at, random))
    }

    /// The number that `hash`, the beginning of a hash of what is asked,
    /// makes.
    #[must_use]
    pub const fn hashed(hash: [u8; 16]) -> Self {
        Self::versioned(hash, HASHED)
    }

    /// `bytes`, marked as a UUID of `version`.
    const fn versioned(mut bytes: [u8; 16], version: u8) -> Self {
        let [_, _, _, _, _, _, marked, _, variant, ..] = &mut bytes;
        *marked = (*marked & 0x0f) | (version << 4);
        *variant = (*variant & 0x3f) | 0x80;
        Self(bytes)
    }

    /// The number that lies in `bytes`.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Its bytes.
    #[must_use]
    pub const fn bytes(self) -> [u8; 16] {
        self.0
    }

    /// When it was issued, if it tells.
    #[must_use]
    pub const fn at(self) -> Option<Moment> {
        let [t0, t1, t2, t3, t4, t5, marked, ..] = self.0;
        if marked >> 4 == ISSUED {
            let millis = u64::from_be_bytes([0, 0, t0, t1, t2, t3, t4, t5]);
            Some(Moment::from_millis(millis))
        } else {
            None
        }
    }

    /// Where it falls among all numbers, evenly spread: the nodes that keep
    /// some requests of many keep the same ones by it.
    pub(crate) const fn spread(self) -> u64 {
        let [.., variant, s1, s2, s3, s4, s5, s6, s7] = self.0;
        // The two bits that are the same in every UUID go last.
        u64::from_be_bytes([variant, s1, s2, s3, s4, s5, s6, s7]) << 2
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (at, byte) in self.0.iter().enumerate() {
            if matches!(at, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl FromStr for RequestId {
    type Err = BadRequestId;

    fn from_str(text: &str) -> Result<Self, BadRequestId> {
        let digits: String = text.chars().filter(|digit| *digit != '-').collect();
        let hex = digits.len() == 32 && digits.bytes().all(|digit| digit.is_ascii_hexdigit());
        let number = hex
            .then(|| u128::from_str_radix(&digits, 16).ok())
            .flatten();
        number
            .map(|number| Self(number.to_be_bytes()))
            .ok_or(BadRequestId)
    }
}

#[cfg(test)]
mod tests {
    use super::{BadRequestId, RequestId};
    use crate::Moment;

    #[test]
    fn a_number_issued_tells_when() {
        // The example of RFC 9562, appendix A.6.
        let random = [0x0c, 0xc3, 0x18, 0xc4, 0xdc, 0x0c, 0x0c, 0x07, 0x39, 0x8f];
        let at = Moment::from_millis(0x017F_22E2_79B0);
        let id = RequestId::issued(at, random);
        assert_eq!(id.to_string(), "017f22e2-79b0-7cc3-98c4-dc0c0c07398f");
        assert_eq!(id.at(), Some(at));
    }

    #[test]
    fn a_number_made_of_a_hash_tells_no_time() {
        let id = RequestId::hashed([0xff; 16]);
        assert_eq!(id.to_string(), "ffffffff-ffff-8fff-bfff-ffffffffffff");
        assert_eq!(id.at(), None);
    }

    #[test]
    fn a_number_reads_as_it_shows() {
        let id = RequestId::hashed([3; 16]);
        assert_eq!(id.to_string().parse(), Ok(id));
        assert_eq!(id.to_string().replace('-', "").parse(), Ok(id));
        assert_eq!(RequestId::from_bytes(id.bytes()), id);
        let long = format!("{id}0");
        for bad in ["", "3", "+0303030303038303830303030303030", long.as_str()] {
            assert_eq!(bad.parse::<RequestId>(), Err(BadRequestId), "{bad}");
        }
    }

    #[test]
    fn numbers_are_spread_by_what_differs_among_them() {
        let mut bytes = [0; 16];
        assert_eq!(RequestId::hashed(bytes).spread(), 0);
        bytes[8] = 0x3f;
        bytes[9..].fill(0xff);
        assert_eq!(RequestId::hashed(bytes).spread(), u64::MAX - 3);
    }
}
