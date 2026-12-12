//! How long a value lives, and how a value is stored with its lifetime.
//!
//! A value either lasts until it is overwritten or removed, or lives
//! until a [`Deadline`] on the clock the shard's commands carry. The
//! lifetime is stored with the value, in the same version, so a read at
//! any version, a snapshot, a page, a chunk, a proof and a split all carry
//! it as they carry the value:
//!
//! ```text
//! stored = 0 value | 1 deadline u64 value
//! ```
//!
//! A value whose deadline is at or before the time a read is made at is
//! not there: reads leave it out, and commands that read it find nothing.
//! The leader removes such values later, by a command of its own.

use std::borrow::Cow;

use oleaph_codec::{DecodeError, Reader};

use crate::across::Deadline;

const LASTING: u8 = 0;
const UNTIL: u8 = 1;

/// How long a value lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Lifetime {
    /// Until it is overwritten or removed.
    Lasting,
    /// Until this moment: at it, and after, it is gone.
    Until(Deadline),
}

impl Lifetime {
    /// Whether a value of this lifetime is still there at `now`.
    #[must_use]
    pub fn lives_at(self, now: Deadline) -> bool {
        match self {
            Self::Lasting => true,
            Self::Until(deadline) => deadline > now,
        }
    }

    /// Its deadline, if it has one.
    #[must_use]
    pub const fn deadline(self) -> Option<Deadline> {
        match self {
            Self::Lasting => None,
            Self::Until(deadline) => Some(deadline),
        }
    }

    /// Appends `0` for lasting, `1 | deadline u64` for until.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Lasting => out.push(LASTING),
            Self::Until(deadline) => {
                out.push(UNTIL);
                deadline.encode(out);
            }
        }
    }

    /// Reads what [`Lifetime::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            LASTING => Ok(Self::Lasting),
            UNTIL => Ok(Self::Until(Deadline::decode(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// A value as a state stores it: the value, and its lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stored<'a> {
    lifetime: Lifetime,
    value: &'a [u8],
}

impl<'a> Stored<'a> {
    /// Reads what [`Stored::encode`] wrote: `None` when `stored` is not
    /// one.
    #[must_use]
    pub fn read(stored: &'a [u8]) -> Option<Self> {
        let mut reader = Reader::new(stored);
        let lifetime = Lifetime::decode(&mut reader).ok()?;
        Some(Self {
            lifetime,
            value: reader.rest(),
        })
    }

    /// `value`, living for `lifetime`.
    #[must_use]
    pub const fn new(value: &'a [u8], lifetime: Lifetime) -> Self {
        Self { lifetime, value }
    }

    /// The value, whatever its lifetime.
    #[must_use]
    pub const fn value(self) -> &'a [u8] {
        self.value
    }

    /// How long it lives.
    #[must_use]
    pub const fn lifetime(self) -> Lifetime {
        self.lifetime
    }

    /// The value, if it is still there at `now`.
    #[must_use]
    pub fn at(self, now: Deadline) -> Option<&'a [u8]> {
        self.lifetime.lives_at(now).then_some(self.value)
    }

    /// The bytes the state stores: see the module docs.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.value.len().saturating_add(9));
        self.lifetime.encode(&mut out);
        out.extend_from_slice(self.value);
        out
    }
}

/// The value `stored` holds, if it is there at `moment`, lent when
/// `stored` is. A value that does not read as stored is not there.
pub(crate) fn alive(stored: Cow<'_, [u8]>, moment: Deadline) -> Option<Cow<'_, [u8]>> {
    match stored {
        Cow::Borrowed(stored) => Stored::read(stored)?.at(moment).map(Cow::Borrowed),
        Cow::Owned(stored) => Stored::read(&stored)?
            .at(moment)
            .map(|value| Cow::Owned(value.to_vec())),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Lifetime, Stored};
    use crate::across::Deadline;

    #[test]
    fn stored_values_have_a_fixed_encoding() {
        assert_eq!(
            Stored::new(b"v", Lifetime::Lasting).encode(),
            [0, b'v'],
            "lasting"
        );
        let until = Stored::new(b"v", Lifetime::Until(Deadline::new(2))).encode();
        assert_eq!(until, [1, 2, 0, 0, 0, 0, 0, 0, 0, b'v'], "until");
        for bad in [&[][..], &[2, b'v'], &[1, 2, 0, 0]] {
            assert_eq!(Stored::read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_value_is_gone_at_its_deadline() {
        let stored = Stored::new(b"v", Lifetime::Until(Deadline::new(5)));
        assert_eq!(stored.at(Deadline::new(4)), Some(b"v".as_slice()), "before");
        assert_eq!(stored.at(Deadline::new(5)), None, "at");
        assert_eq!(stored.at(Deadline::new(6)), None, "after");
        let lasting = Stored::new(b"v", Lifetime::Lasting);
        assert_eq!(
            lasting.at(Deadline::new(u64::MAX)),
            Some(b"v".as_slice()),
            "lasting"
        );
    }

    proptest! {
        #[test]
        fn stored_values_roundtrip(value in proptest::collection::vec(any::<u8>(), 0..16), deadline in proptest::option::of(any::<u64>())) {
            let lifetime = deadline.map_or(Lifetime::Lasting, |millis| Lifetime::Until(Deadline::new(millis)));
            let encoded = Stored::new(&value, lifetime).encode();
            prop_assert_eq!(Stored::read(&encoded), Some(Stored::new(&value, lifetime)));
        }

        #[test]
        fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..16)) {
            let _read = Stored::read(&bytes);
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::Stored;

    /// Reading any few bytes never panics, and what reads encodes back to
    /// exactly those bytes: the encoding has one form for each stored
    /// value. Ten bytes hold a deadline and a byte of value; longer values
    /// only lengthen the rest, which is copied as it is.
    #[kani::proof]
    #[kani::unwind(12)]
    fn stored_values_read_totally_and_roundtrip() {
        let bytes: [u8; 10] = kani::any();
        let length: usize = kani::any();
        kani::assume(length <= bytes.len());
        let Some(input) = bytes.get(..length) else {
            return;
        };
        if let Some(stored) = Stored::read(input) {
            assert!(stored.encode() == input);
        }
    }
}
