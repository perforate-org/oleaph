//! How long a value lives, and how a value is stored with its lifetime,
//! and a [`Parcel`] of such values.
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
use std::fmt;
use std::io::{self, Write};
use std::time::Duration;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::across::Deadline;
use crate::span::Prefix;

const LASTING: u8 = 0;
const UNTIL: u8 = 1;

/// The tags of [`Ends`].
const ENDS_NEVER: u8 = 0;
const ENDS_AT: u8 = 1;
const ENDS_AFTER: u8 = 2;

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
    pub fn encode(self, out: &mut Vec<u8>) {
        match self {
            Self::Lasting => out.push(LASTING),
            Self::Until(deadline) => {
                out.push(UNTIL);
                deadline.encode(out);
            }
        }
    }

    /// Reads what [`Lifetime::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When it is not that.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            LASTING => Ok(Self::Lasting),
            UNTIL => Ok(Self::Until(Deadline::decode(reader)?)),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

/// When a value that a command writes ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Ends {
    /// Never: it lasts.
    Never,
    /// At this moment.
    At(Deadline),
    /// So long after the moment it is written at, which the shard tells:
    /// the clock of whoever asks for the write does not matter.
    After(Duration),
}

impl Ends {
    /// The lifetime it gives a value written at `now`.
    #[must_use]
    pub fn counted_from(self, now: Deadline) -> Lifetime {
        match self {
            Self::Never => Lifetime::Lasting,
            Self::At(deadline) => Lifetime::Until(deadline),
            Self::After(length) => Lifetime::Until(now.after(length)),
        }
    }

    /// Appends `0` for never, `1 | deadline u64` for at, `2 | nanos u64`
    /// for after.
    pub(crate) fn encode(self, out: &mut Vec<u8>) {
        let (tag, nanos) = match self {
            Self::Never => (ENDS_NEVER, None),
            Self::At(deadline) => (ENDS_AT, Some(deadline.nanos())),
            Self::After(length) => {
                let nanos = u64::try_from(length.as_nanos()).unwrap_or(u64::MAX);
                (ENDS_AFTER, Some(nanos))
            }
        };
        out.push(tag);
        if let Some(nanos) = nanos {
            out.extend_from_slice(&nanos.to_le_bytes());
        }
    }

    /// Reads what [`Ends::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            ENDS_NEVER => Ok(Self::Never),
            ENDS_AT => Ok(Self::At(Deadline::from_nanos(reader.read()?))),
            ENDS_AFTER => Ok(Self::After(Duration::from_nanos(reader.read()?))),
            other => Err(DecodeError::Tag(other)),
        }
    }
}

impl From<Lifetime> for Ends {
    fn from(lifetime: Lifetime) -> Self {
        lifetime.deadline().map_or(Self::Never, Self::At)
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

/// What a parcel's digest hashes its encoding under.
const DIGEST_CONTEXT: &str = "oleaph 2026-12 parcel";

/// The values of keys next to each other in a span at one version, as an
/// [`Export`](crate::Export) cuts them, written as `entries u64 | (key | value)*`.
///
/// It holds only values, each as the state stores it, with its lifetime:
/// no older versions, no removals and no locks, for versions number the
/// commands of one shard and mean nothing in another. Its keys ascend
/// strictly and it is never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parcel {
    /// Never empty, keys strictly ascending, values as [`Stored`] reads
    /// them.
    entries: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Parcel {
    /// The same, with the keys of `area` as the area knows them; `None` when
    /// it holds a key of another.
    #[must_use]
    pub fn known_in(self, area: &Prefix) -> Option<Self> {
        let entries = self
            .into_stored()
            .map(|(key, stored)| Some((area.strip(&key)?.to_vec(), stored)));
        Self::of(entries.collect::<Option<_>>()?)
    }

    /// Its first key.
    #[must_use]
    pub fn first(&self) -> &[u8] {
        self.entries.first().map_or(&[], |(key, _)| key.as_slice())
    }

    /// Its last key.
    #[must_use]
    pub fn last(&self) -> &[u8] {
        self.entries.last().map_or(&[], |(key, _)| key.as_slice())
    }

    /// Its keys and values, with their lifetimes, in key order.
    #[must_use = "iterators do nothing unless consumed"]
    pub fn entries(&self) -> impl ExactSizeIterator<Item = (&[u8], Stored<'_>)> {
        self.entries.iter().map(|(key, stored)| {
            // Every value read as stored when it entered the parcel.
            let stored = Stored::read(stored).unwrap_or(Stored::new(&[], Lifetime::Lasting));
            (key.as_slice(), stored)
        })
    }

    /// Its keys and values as the state stores them, in key order.
    pub(crate) fn into_stored(self) -> impl Iterator<Item = (Vec<u8>, Vec<u8>)> {
        self.entries.into_iter()
    }

    /// The parcel of `entries`, stored values by key in key order; `None`
    /// when there are none.
    pub(crate) fn of(entries: Vec<(Vec<u8>, Vec<u8>)>) -> Option<Self> {
        (!entries.is_empty()).then_some(Self { entries })
    }

    /// The bytes of its keys and values.
    #[must_use]
    pub fn weight(&self) -> u64 {
        self.entries
            .iter()
            .map(|(key, value)| {
                let bytes = key.len().saturating_add(value.len());
                u64::try_from(bytes).unwrap_or(u64::MAX)
            })
            .fold(0, u64::saturating_add)
    }

    /// Writes the parcel as `entries u64 | (key | value)*`.
    ///
    /// # Errors
    ///
    /// When `out` fails or a key or value is too long for its prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let count = u64::try_from(self.entries.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        self.entries.iter().try_for_each(|(key, value)| {
            put_bytes(out, key)?;
            put_bytes(out, value)
        })
    }

    /// Reads a parcel [`Parcel::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the input is cut short, and [`DecodeError::Invalid`] when the
    /// parcel is empty, its keys do not ascend strictly or a value does
    /// not read as stored.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = reader.read::<u64>()?;
        if count == 0 {
            return Err(DecodeError::Invalid);
        }
        // Each entry takes at least its two length prefixes, so a count
        // past what is left is cut short before anything is allocated.
        let fits = usize::try_from(count)
            .ok()
            .filter(|count| count.saturating_mul(8) <= reader.remaining())
            .ok_or(DecodeError::Truncated)?;
        let mut entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(fits);
        // The previous key, borrowed from the input rather than from the
        // entries, which keeps the order check cheap for Kani too.
        let mut previous: Option<&[u8]> = None;
        for _ in 0..count {
            let key = reader.bytes()?;
            let value = reader.bytes()?;
            if previous.is_some_and(|previous| previous >= key) || Stored::read(value).is_none() {
                return Err(DecodeError::Invalid);
            }
            previous = Some(key);
            entries.push((key.to_vec(), value.to_vec()));
        }
        Ok(Self { entries })
    }

    /// The parcel's digest: the hash of its encoding.
    ///
    /// # Errors
    ///
    /// When a key or value is too long for its prefix.
    pub fn digest(&self) -> io::Result<ParcelDigest> {
        let mut hasher = blake3::Hasher::new_derive_key(DIGEST_CONTEXT);
        self.encode(&mut hasher)?;
        Ok(ParcelDigest(*hasher.finalize().as_bytes()))
    }
}

/// Names a [`Parcel`] by the hash of its encoding.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ParcelDigest([u8; 32]);

impl ParcelDigest {
    /// Wraps the 32 bytes of a digest.
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The 32 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for ParcelDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ParcelDigest(")?;
        self.0
            .iter()
            .take(4)
            .try_for_each(|byte| write!(f, "{byte:02x}"))?;
        f.write_str(")")
    }
}

/// What [`KvState::expired`](crate::KvState::expired) found among the keys it looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Expired {
    /// Those whose values have expired.
    pub keys: Vec<Vec<u8>>,
    /// The key to look on from; `None` past the last.
    pub next: Option<Vec<u8>>,
    /// When the first value of the others expires, if any does.
    pub soonest: Option<Deadline>,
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
        let until = Stored::new(b"v", Lifetime::Until(Deadline::from_nanos(2))).encode();
        assert_eq!(until, [1, 2, 0, 0, 0, 0, 0, 0, 0, b'v'], "until");
        for bad in [&[][..], &[2, b'v'], &[1, 2, 0, 0]] {
            assert_eq!(Stored::read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_value_is_gone_at_its_deadline() {
        let stored = Stored::new(b"v", Lifetime::Until(Deadline::from_millis(5)));
        assert_eq!(
            stored.at(Deadline::from_millis(4)),
            Some(b"v".as_slice()),
            "before"
        );
        assert_eq!(stored.at(Deadline::from_millis(5)), None, "at");
        assert_eq!(stored.at(Deadline::from_millis(6)), None, "after");
        let lasting = Stored::new(b"v", Lifetime::Lasting);
        assert_eq!(lasting.at(Deadline::MAX), Some(b"v".as_slice()), "lasting");
    }

    proptest! {
        #[test]
        fn stored_values_roundtrip(value in proptest::collection::vec(any::<u8>(), 0..16), deadline in proptest::option::of(any::<u64>())) {
            let lifetime = deadline.map_or(Lifetime::Lasting, |millis| Lifetime::Until(Deadline::from_millis(millis)));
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
