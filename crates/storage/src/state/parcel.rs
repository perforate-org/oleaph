//! Parcels: the values a span of keys held at one version, cut by what
//! the keys are, to carry them into another namespace.
//!
//! ```text
//! parcel  entries u64 | (key | value)*
//! ```
//!
//! A parcel holds only values that are there, as the state stores them,
//! with their lifetimes: no older versions, no removals, no values whose
//! deadline passed and no locks, for versions number the commands of one
//! shard and mean nothing in another. Its keys ascend strictly and it is
//! never empty.
//!
//! An [`Export`] cuts a span into parcels as [`Cut`] cuts a state into
//! chunks: a parcel ends after a key when that key's draw says so, with a
//! chance in proportion to the bytes its entry takes. Whether it ends
//! there depends on the key and its value alone, so the same values cut
//! into the same parcels. Writing one key changes the parcel that holds
//! it and, when the write moves a cut, the one next to it, unless a run
//! of keys the draws never cut fills parcels to [`Cut::most`]: carrying a
//! span again carries only the parcels whose [`ParcelDigest`] changed.

use std::fmt;
use std::io::{self, Write};
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use super::{Cut, Footprint, KvStateOn, Medium};
use crate::lifetime::{Lifetime, Stored};
use crate::span::Span;
use crate::version::{Unreadable, Version};

/// What a parcel's digest hashes its encoding under.
const DIGEST_CONTEXT: &str = "oleaph 2026-12 parcel";

/// The values of keys next to each other in a span at one version, as an
/// [`Export`] cuts them, written as `entries u64 | (key | value)*`.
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
    pub(super) fn into_stored(self) -> impl Iterator<Item = (Vec<u8>, Vec<u8>)> {
        self.entries.into_iter()
    }

    /// The parcel of `entries`, stored values by key in key order; `None`
    /// when there are none.
    pub(super) fn of(entries: Vec<(Vec<u8>, Vec<u8>)>) -> Option<Self> {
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

/// A span of a state being cut into parcels at one version, a parcel at
/// a time, while writes go on.
///
/// It holds nothing in the state: it reads the version as any read does,
/// so it works for as long as the state keeps that version readable, and
/// past its retention each next parcel is [`Unreadable::Forgotten`].
#[derive(Debug, Clone)]
pub struct Export {
    span: Span,
    at: Version,
    cut: Cut,
    /// The keys the next parcel starts after; `None` once every parcel is
    /// cut.
    after: Option<Bound<Vec<u8>>>,
}

impl Export {
    /// The keys of `span` as they were at `at`, cut by `cut`.
    #[must_use]
    pub const fn new(span: Span, at: Version, cut: Cut) -> Self {
        Self {
            span,
            at,
            cut,
            after: Some(Bound::Unbounded),
        }
    }

    /// The span it cuts.
    #[must_use]
    pub const fn span(&self) -> &Span {
        &self.span
    }

    /// The version it reads.
    #[must_use]
    pub const fn at(&self) -> Version {
        self.at
    }

    /// The next parcel, or `None` past the last. Cutting the parcels one
    /// call at a time cuts them as one pass would.
    ///
    /// # Errors
    ///
    /// When the medium of `state` fails; inside, when `state` cannot read
    /// the version: it forgot it, or has not applied it yet.
    pub fn next_parcel<M: Medium>(
        &mut self,
        state: &KvStateOn<M>,
    ) -> Result<Result<Option<Parcel>, Unreadable>, M::Error> {
        let Some(after) = &self.after else {
            return Ok(Ok(None));
        };
        let view = match state.view(self.at) {
            Ok(view) => view,
            Err(unreadable) => return Ok(Err(unreadable)),
        };
        let (start, end) = self
            .span
            .clip(after.as_ref().map(Vec::as_slice), Bound::Unbounded);
        let mut entries = Vec::new();
        let mut held = Footprint::ZERO;
        let alive = |stored: &[u8]| {
            Stored::read(stored).is_some_and(|stored| stored.at(view.moment()).is_some())
        };
        for record in view.stored_range(start, end) {
            let (key, value) = record?;
            if !alive(&value) {
                continue;
            }
            let entry = Footprint::of_entry(&key, &value);
            held = held.saturating_add(entry);
            let ends = self.cut.ends_after(&key, entry, held.bytes());
            entries.push((key.into_owned(), value.into_owned()));
            if ends {
                break;
            }
        }
        let Some((last, _)) = entries.last() else {
            self.after = None;
            return Ok(Ok(None));
        };
        self.after = Some(Bound::Excluded(last.clone()));
        Ok(Ok(Some(Parcel { entries })))
    }
}

#[cfg(test)]
mod tests {
    use crate::Sure as _;
    use std::collections::BTreeMap;
    use std::num::NonZeroU64;

    use oleaph_codec::{DecodeError, Reader};
    use proptest::prelude::*;

    use super::{Export, Parcel};
    use crate::command::Command;
    use crate::command::batch::WriteBatch;
    use crate::span::{End, Span};
    use crate::state::{Cut, KvState};
    use crate::version::{Retention, Unreadable, Version};

    type Entries = BTreeMap<Vec<u8>, Vec<u8>>;

    fn cut(target: u64) -> Cut {
        Cut::new(
            NonZeroU64::new(target).unwrap(),
            NonZeroU64::new(target.saturating_mul(4)).unwrap(),
        )
    }

    /// A state that holds `entries`, written in one batch at version 1.
    fn state(entries: &Entries) -> KvState {
        let mut state = KvState::default();
        let batch = entries
            .iter()
            .fold(WriteBatch::new(), |batch, (key, value)| {
                batch.put(key.clone(), value.clone())
            });
        let _written = state.apply(Version::new(1), Command::Kv(batch)).sure();
        state
    }

    /// More parcels than any test here cuts: a cutter that does not move
    /// on stops there instead of filling memory.
    const MOST: usize = 10_000;

    fn parcels(state: &KvState, span: &Span, at: Version, cut: Cut) -> Vec<Parcel> {
        let mut export = Export::new(span.clone(), at, cut);
        std::iter::from_fn(|| export.next_parcel(state).sure().unwrap())
            .take(MOST)
            .collect()
    }

    fn joined(parcels: &[Parcel]) -> Entries {
        parcels
            .iter()
            .flat_map(Parcel::entries)
            .map(|(key, stored)| (key.to_vec(), stored.value().to_vec()))
            .collect()
    }

    fn encoded(parcel: &Parcel) -> Vec<u8> {
        let mut out = Vec::new();
        parcel.encode(&mut out).unwrap();
        out
    }

    #[test]
    fn a_parcel_weighs_its_keys_and_values() {
        let entries = Entries::from([
            (b"a".to_vec(), b"1".to_vec()),
            (b"bb".to_vec(), b"222".to_vec()),
        ]);
        let all = parcels(&state(&entries), &Span::FULL, Version::new(1), Cut::DEFAULT);
        let weights: Vec<u64> = all.iter().map(Parcel::weight).collect();
        assert_eq!(
            weights,
            [9],
            "one parcel of 1 + 1 + 2 + 3 bytes, the values stored lasting"
        );
    }

    fn decoded(bytes: &[u8]) -> Result<Parcel, DecodeError> {
        let mut reader = Reader::new(bytes);
        let parcel = Parcel::decode(&mut reader)?;
        reader.finish()?;
        Ok(parcel)
    }

    fn entries() -> impl Strategy<Value = Entries> {
        prop::collection::btree_map(
            prop::collection::vec(any::<u8>(), 0..6),
            prop::collection::vec(any::<u8>(), 0..24),
            0..64,
        )
    }

    fn span() -> impl Strategy<Value = Span> {
        (
            prop::collection::vec(any::<u8>(), 0..3),
            prop::option::of(prop::collection::vec(any::<u8>(), 0..3)),
        )
            .prop_filter_map("an empty span", |(start, end)| {
                Span::new(start, end.map_or(End::Unbounded, End::Before))
            })
    }

    proptest! {
        /// The parcels of a span hold exactly the span's values at the
        /// version, each in key order, the parcels one after another.
        #[test]
        fn parcels_hold_the_span(entries in entries(), span in span(), target in 1_u64..256) {
            let state = state(&entries);
            let parcels = parcels(&state, &span, Version::new(1), cut(target));
            let inside: Entries = entries
                .into_iter()
                .filter(|(key, _)| span.contains(key))
                .collect();
            prop_assert_eq!(joined(&parcels), inside);
            for pair in parcels.windows(2) {
                prop_assert!(pair[0].last() < pair[1].first(), "in order");
            }
            for parcel in &parcels {
                let keys: Vec<&[u8]> = parcel.entries().map(|(key, _)| key).collect();
                prop_assert_eq!(Some(parcel.first()), keys.first().copied(), "its first key");
                prop_assert_eq!(Some(parcel.last()), keys.last().copied(), "its last key");
                prop_assert_eq!(decoded(&encoded(parcel)), Ok(parcel.clone()));
            }
        }

        /// Writing one key changes at most the parcel that held it and the
        /// one after, when only draws cut; every other parcel keeps its
        /// digest.
        #[test]
        fn one_write_changes_at_most_two_parcels(
            entries in entries(),
            key in prop::collection::vec(any::<u8>(), 0..6),
            value in prop::collection::vec(any::<u8>(), 0..24),
            target in 1_u64..256,
        ) {
            let mut state = state(&entries);
            let cut = Cut::new(NonZeroU64::new(target).unwrap(), NonZeroU64::MAX);
            let before = parcels(&state, &Span::FULL, Version::new(1), cut);
            let _written = state.apply(Version::new(2), Command::Kv(WriteBatch::new().put(key, value))).sure();
            let after = parcels(&state, &Span::FULL, Version::new(2), cut);
            let digests = |parcels: &[Parcel]| -> Vec<_> {
                parcels.iter().map(|parcel| parcel.digest().unwrap()).collect()
            };
            let (before, after) = (digests(&before), digests(&after));
            let changed = after.iter().filter(|digest| !before.contains(digest)).count();
            prop_assert!(changed <= 2, "{} of {} changed", changed, after.len());
        }
    }

    #[test]
    fn a_parcel_ends_by_the_bytes_it_holds() {
        // Each entry takes 19 bytes with its prefixes: a parcel ends by
        // the fourth, past the most a parcel of target 16 holds.
        let entries: Entries = (0..10_u8).map(|key| (vec![key], vec![key; 10])).collect();
        let state = state(&entries);
        let cut = parcels(&state, &Span::FULL, Version::new(1), cut(16));
        assert!(cut.len() >= 3, "{} parcels", cut.len());
        assert!(cut.iter().all(|parcel| parcel.entries().len() <= 4));
    }

    #[test]
    fn an_empty_span_has_no_parcels() {
        let state = state(&Entries::new());
        assert!(parcels(&state, &Span::FULL, Version::new(1), Cut::DEFAULT).is_empty());
    }

    #[test]
    fn a_parcel_holds_no_removed_key() {
        let mut state = state(&Entries::from([(vec![1], vec![2]), (vec![3], vec![4])]));
        let removal = WriteBatch::new().delete(vec![1]);
        let _removed = state.apply(Version::new(2), Command::Kv(removal)).sure();
        let now = joined(&parcels(&state, &Span::FULL, Version::new(2), Cut::DEFAULT));
        assert_eq!(
            now,
            Entries::from([(vec![3], vec![4])]),
            "after the removal"
        );
        let then = joined(&parcels(&state, &Span::FULL, Version::new(1), Cut::DEFAULT));
        assert_eq!(then.len(), 2, "as it was before");
    }

    #[test]
    fn an_export_past_the_retention_is_unreadable() {
        let mut state = KvState::new(Retention::new(NonZeroU64::new(1).unwrap()));
        for version in 1..=3 {
            let batch = WriteBatch::new().put(vec![1], vec![u8::try_from(version).unwrap()]);
            let _written = state
                .apply(Version::new(version), Command::Kv(batch))
                .sure();
        }
        let mut export = Export::new(Span::FULL, Version::new(1), Cut::DEFAULT);
        assert!(
            matches!(
                export.next_parcel(&state).sure(),
                Err(Unreadable::Forgotten { .. })
            ),
            "forgotten"
        );
        let mut ahead = Export::new(Span::FULL, Version::new(9), Cut::DEFAULT);
        assert!(
            matches!(
                ahead.next_parcel(&state).sure(),
                Err(Unreadable::Ahead { .. })
            ),
            "ahead"
        );
    }

    #[test]
    fn decoding_refuses_empty_unordered_or_short_parcels() {
        assert_eq!(
            decoded(&0_u64.to_le_bytes()),
            Err(DecodeError::Invalid),
            "empty"
        );
        let pair = |key: u8| Parcel {
            entries: vec![(vec![key], vec![0])],
        };
        let mut two = encoded(&pair(2));
        two[0] = 2;
        two.extend_from_slice(&encoded(&pair(1))[8..]);
        assert_eq!(decoded(&two), Err(DecodeError::Invalid), "descending");
        let mut repeated = encoded(&pair(1));
        repeated[0] = 2;
        repeated.extend_from_slice(&encoded(&pair(1))[8..]);
        assert_eq!(decoded(&repeated), Err(DecodeError::Invalid), "repeated");
        let mut huge = u64::MAX.to_le_bytes().to_vec();
        huge.extend_from_slice(&encoded(&pair(1))[8..]);
        assert_eq!(
            decoded(&huge),
            Err(DecodeError::Truncated),
            "a count past the input"
        );
    }

    #[test]
    fn digests_differ_by_content_and_never_change() {
        let parcel = |value: u8| Parcel {
            entries: vec![(b"key".to_vec(), vec![value])],
        };
        assert_ne!(
            parcel(1).digest().unwrap(),
            parcel(2).digest().unwrap(),
            "by content"
        );
        let digest = parcel(1).digest().unwrap();
        assert_eq!(
            format!("{digest:?}").len(),
            "ParcelDigest(".len() + 8 + 1,
            "short form"
        );
        assert_eq!(
            digest.as_bytes(),
            super::ParcelDigest::new(*digest.as_bytes()).as_bytes()
        );
    }
}

#[cfg(kani)]
mod proofs {
    use oleaph_codec::Reader;

    use super::Parcel;

    /// The bytes of a parcel of one-byte keys and values, the count first,
    /// each value stored to last.
    fn encoded<const N: usize>(pairs: [(u8, u8); N]) -> Vec<u8> {
        let mut buf = (N as u64).to_le_bytes().to_vec();
        for (key, value) in pairs {
            buf.extend_from_slice(&1_u32.to_le_bytes());
            buf.push(key);
            buf.extend_from_slice(&2_u32.to_le_bytes());
            buf.extend_from_slice(&[0, value]);
        }
        buf
    }

    /// A decoded parcel encodes back to exactly the bytes it was read
    /// from, and leaves the bytes after it unread: here one entry whose key
    /// and value are a byte each, which keeps the lengths concrete so that
    /// the proof fits in the job's memory. Other lengths, more entries and
    /// arbitrary or cut-short input decode alike, which proptest covers,
    /// and [`Reader::bytes`] has proofs of its own.
    #[kani::proof]
    #[kani::unwind(20)]
    fn parcels_decode_and_roundtrip() {
        let pair: (u8, u8) = kani::any();
        let after: u8 = kani::any();
        let mut buf = encoded([pair]);
        let whole = buf.len();
        buf.push(after);
        let mut reader = Reader::new(&buf);
        let decoded = Parcel::decode(&mut reader).unwrap();
        assert_eq!(reader.rest(), [after], "the bytes after");
        let mut out = Vec::new();
        decoded.encode(&mut out).unwrap();
        assert_eq!(out.as_slice(), &buf[..whole], "roundtrip");
    }

    /// A parcel decodes only when its keys strictly ascend.
    #[kani::proof]
    #[kani::unwind(20)]
    fn parcels_decode_only_ascending_keys() {
        let pairs: [(u8, u8); 2] = kani::any();
        let buf = encoded(pairs);
        let decoded = Parcel::decode(&mut Reader::new(&buf));
        assert_eq!(decoded.is_ok(), pairs[0].0 < pairs[1].0);
    }
}
