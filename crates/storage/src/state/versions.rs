//! The history of a key, and how much a state's keys take: what decides
//! when a shard splits, and where.

use std::borrow::Cow;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
use oleaph_tree::Tally;
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;
#[cfg(feature = "verify")]
use vstd::view::View as _;

use crate::version::Version;

verus! {

/// A version and what it wrote: a value, or none for a removal.
pub(super) type Entry = (Version, Option<Box<[u8]>>);

/// The versions of one key's value that are still readable, oldest
/// first, each a value or a removal, each newer than the one before.
///
/// It encodes as the count of versions, `u32`, then each version, `u64`,
/// with tag `1` and a length prefixed value, or tag `0` for a removal.
///
/// Verus proves the reads and forgetting for histories of every length
/// (`verus/README.md`).
/// Next to them it keeps the bytes they encode to, as [`Footprint`] counts
/// them: a key written often keeps thousands, weighed on every write.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Versions(Vec<Entry>, u64);

/// The entries of `history` at or before version `at`, in proofs: a read
/// at `at` sees the last of them.
pub open spec fn seen(history: Seq<Entry>, at: int) -> int
    decreases history.len(),
{
    if history.len() == 0 || history[0].0.raw() > at {
        0
    } else {
        1 + seen(history.drop_first(), at)
    }
}

impl Versions {
    /// The entries, in proofs.
    pub closed spec fn entries(self) -> Seq<Entry> {
        self.0@
    }

    /// Each version is newer than the one before: what `decode` checks
    /// and `write` and `forget` keep.
    pub closed spec fn ordered(self) -> bool {
        forall|i: int, j: int|
            0 <= i < j < self.0.len() ==> #[trigger] self.0[i].0.raw() < #[trigger] self.0[j].0.raw()
    }

    /// The entry a read at `at` sees, in proofs: the last one written at or
    /// before it.
    pub closed spec fn visible(self, at: int) -> Option<Entry> {
        let k = seen(self.0@, at);
        if k == 0 {
            None
        } else {
            Some(self.0@[k - 1])
        }
    }

    /// How many entries are at or before `at`: by bisection, as the
    /// versions are ordered.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::integer_division,
        clippy::indexing_slicing,
        reason = "Verus proves every index in bounds and every step without overflow"
    )]
    fn written(&self, at: Version) -> (count: usize)
        requires
            self.ordered(),
        ensures
            count <= self.0.len(),
            forall|i: int| 0 <= i < count ==> #[trigger] self.0@[i].0.raw() <= at.raw(),
            forall|i: int| count <= i < self.0.len() ==> #[trigger] self.0@[i].0.raw() > at.raw(),
    {
        let (mut low, mut high) = (0_usize, self.0.len());
        while low < high
            invariant
                low <= high <= self.0.len(),
                forall|i: int| 0 <= i < low ==> #[trigger] self.0@[i].0.raw() <= at.raw(),
                forall|i: int| high <= i < self.0.len() ==> #[trigger] self.0@[i].0.raw() > at.raw(),
                forall|i: int, j: int|
                    0 <= i < j < self.0.len() ==> #[trigger] self.0[i].0.raw() < #[trigger] self.0[j].0.raw(),
            decreases high - low,
        {
            let middle = low + (high - low) / 2;
            if self.0[middle].0.get() <= at.get() {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low
    }

    /// The entry a read at `at` sees: the last one written at or before it.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "Verus proves the index in bounds"
    )]
    fn entry(&self, at: Version) -> (entry: Option<&Entry>)
        requires
            self.ordered(),
        ensures
            entry matches Some(e) ==> self.visible(at.raw()) == Some(*e),
            entry is None ==> self.visible(at.raw()) is None,
    {
        let count = self.written(at);
        proof { seen_is_counted(self.0@, at.raw(), count as int); }
        if count == 0 {
            None
        } else {
            Some(&self.0[count - 1])
        }
    }

    /// The value at version `at`: the one written last at or before it.
    #[must_use]
    #[verifier::external_body]
    pub fn at(&self, at: Version) -> Option<&[u8]> {
        self.entry(at).and_then(|(_, value)| value.as_deref())
    }

    /// The version that wrote the key last.
    #[expect(
        clippy::option_if_let_else,
        reason = "Verus has no specification of `map_or`"
    )]
    #[must_use]
    pub fn newest(&self) -> (newest: Version)
        ensures
            self.entries().len() == 0 ==> newest.raw() == 0,
            self.entries().len() > 0 ==> newest == self.entries().last().0,
    {
        match self.0.last() {
            Some(last) => last.0,
            None => Version::new(0),
        }
    }

    /// How many versions there are.
    #[verifier::external]
    #[must_use]
    pub const fn count(&self) -> usize {
        self.0.len()
    }

    /// The entries written at or before `at`, oldest first.
    #[verifier::external]
    pub(super) fn until(&self, at: Version) -> &[Entry] {
        let count = self.written(at);
        self.0.get(..count).unwrap_or_default()
    }

    /// The entries [`Versions::forget`] drops at `horizon`, oldest first.
    #[verifier::external]
    pub(super) fn behind(&self, horizon: Version) -> &[Entry] {
        let seen = self.until(horizon).split_last();
        seen.map_or(&[], |(_, dropped)| dropped)
    }

    /// The only version and its value, if it is one.
    #[verifier::external]
    pub(super) fn lone(&self) -> Option<(Version, &[u8])> {
        match self.0.as_slice() {
            [(version, Some(value))] => Some((*version, value)),
            _ => None,
        }
    }

    /// Whether the key was written at `version`.
    #[verifier::external]
    pub(super) fn wrote_at(&self, version: Version) -> bool {
        self.0
            .binary_search_by_key(&version, |&(written, _)| written)
            .is_ok()
    }

    /// The versions as they were at `at`: those written at or before it,
    /// borrowed when that is all of them. `None` when all were written
    /// later.
    #[verifier::external]
    #[must_use]
    pub fn as_of(&self, at: Version) -> Option<Cow<'_, Self>> {
        if self.newest() <= at {
            return Some(Cow::Borrowed(self));
        }
        let written = self.0.iter().take_while(|(version, _)| *version <= at);
        let kept: Vec<_> = written.cloned().collect();
        (!kept.is_empty()).then_some(Cow::Owned(Self::holding(kept)))
    }

    /// The history of `entries`, oldest first, each newer than the one
    /// before.
    #[verifier::external]
    pub(super) fn holding(mut entries: Vec<Entry>) -> Self {
        entries.shrink_to_fit();
        let load = Footprint::of_versions(&entries);
        Self(entries, load)
    }

    /// The history of a key written once, at `version`, with `value`.
    #[verifier::external]
    pub(super) fn once(version: Version, value: &[u8]) -> Self {
        Self::holding(vec![(version, Some(value.into()))])
    }

    /// Records `value` at `version`, the newest. A batch that writes a
    /// key twice keeps the last write. Every read before `version` sees
    /// what it saw before.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "Verus proves the index in bounds"
    )]
    pub(super) fn write(&mut self, version: Version, value: Option<Box<[u8]>>)
        requires
            old(self).ordered(),
            old(self).entries().len() > 0 ==> old(self).entries().last().0.raw() <= version.raw(),
        ensures
            final(self).ordered(),
            final(self).entries().len() > 0,
            final(self).entries().last() == (version, value),
            forall|at: int| at < version.raw() ==> #[trigger] final(self).visible(at) == old(self).visible(at),
    {
        let ghost before = self.0@;
        let len = self.0.len();
        if len > 0 && self.0[len - 1].0.get() == version.get() {
            let rewritten = self.0.pop();
            lighten(&mut self.1, rewritten.as_ref());
        }
        let ghost after = self.0@.push((version, value));
        proof {
            assert forall|at: int| at < version.raw() implies #[trigger] seen(after, at) == seen(before, at)
                && 0 <= seen(before, at) && (seen(before, at) > 0 ==> after[seen(before, at) - 1] == before[seen(before, at) - 1]) by {
                let k = seen(before, at);
                seen_partitions(before, at);
                assert forall|i: int| 0 <= i < k implies #[trigger] after[i].0.raw() <= at by {
                    assert(after[i] == before[i]);
                }
                assert forall|i: int| k <= i < after.len() implies #[trigger] after[i].0.raw() > at by {
                    if i < after.len() - 1 {
                        assert(after[i] == before[i]);
                    }
                }
                seen_is_counted(after, at, k);
            }
        }
        append(&mut self.0, (version, value), &mut self.1);
    }

    /// Drops the versions no read at `horizon` or later can see: all but
    /// the newest at or before it. Says whether it dropped any. Every read
    /// at `horizon` or later sees what it saw before, the version that
    /// wrote the key last stays, and a history that was not empty stays so.
    /// Nothing more than that is kept.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "Verus proves it cannot underflow"
    )]
    pub(super) fn forget(&mut self, horizon: Version) -> (forgot: Forgot)
        requires
            old(self).ordered(),
        ensures
            final(self).ordered(),
            forall|at: int| at >= horizon.raw() ==> #[trigger] final(self).visible(at) == old(self).visible(at),
            final(self).entries().len() == 0 <==> old(self).entries().len() == 0,
            old(self).entries().len() > 0 ==> final(self).entries().last() == old(self).entries().last(),
            forall|i: int| 0 < i < final(self).entries().len()
                ==> (#[trigger] final(self).entries()[i]).0.raw() > horizon.raw(),
            forgot is Nothing <==> final(self).entries().len() == old(self).entries().len(),
            forgot is Nothing ==> final(self).entries() == old(self).entries(),
    {
        let ghost before = self.0@;
        let kept = self.written(horizon);
        let dropped = if kept == 0 { 0 } else { kept - 1 };
        drop_front(&mut self.0, dropped, &mut self.1);
        proof {
            let after = self.0@;
            assert forall|at: int| at >= horizon.raw() implies #[trigger] self.visible(at) == old(self).visible(at) by {
                seen_partitions(before, at);
                let k = seen(before, at);
                if k < kept {
                    assert(before[k as int].0.raw() <= horizon.raw());
                }
                assert forall|i: int| 0 <= i < k - dropped implies #[trigger] after[i].0.raw() <= at by {
                    assert(after[i] == before[i + dropped]);
                }
                assert forall|i: int| k - dropped <= i < after.len() implies #[trigger] after[i].0.raw() > at by {
                    assert(after[i] == before[i + dropped]);
                }
                seen_is_counted(after, at, k - dropped);
            }
            assert forall|i: int| 0 < i < after.len() implies (#[trigger] after[i]).0.raw() > horizon.raw() by {
                assert(after[i] == before[i + dropped]);
            }
            if dropped == 0 {
                assert(after =~= before);
            }
        }
        if dropped == 0 {
            Forgot::Nothing
        } else {
            Forgot::Some
        }
    }

    /// The oldest horizon at which forgetting changes these versions:
    /// where the second one was written, behind which the first is
    /// forgotten, or where a lone removal was, behind which the key goes.
    /// `None` when no horizon changes them: a lone value.
    #[verifier::external_body]
    pub(super) fn due(&self) -> Option<Version> {
        match self.0.as_slice() {
            [(_, _), (second, _), ..] => Some(*second),
            [(removed, None)] => Some(*removed),
            [] | [(_, Some(_))] => None,
        }
    }

    /// Whether every readable version sees the key removed, so the key can
    /// go. A transaction that read it at a readable version cannot
    /// conflict with the removal either: the removal is not after it.
    #[expect(
        clippy::indexing_slicing,
        reason = "Verus proves the index in bounds"
    )]
    pub(super) fn is_gone(&self, horizon: Version) -> (gone: bool)
        requires
            self.ordered(),
        ensures
            gone ==> forall|at: int| at >= horizon.raw() ==> #[trigger] self.visible(at) matches Some((_, None)),
            gone <==> self.entries().len() == 1 && self.entries()[0].1 is None
                && self.entries()[0].0.raw() <= horizon.raw(),
    {
        if self.0.len() != 1 {
            return false;
        }
        let (version, value) = &self.0[0];
        let gone = value.is_none() && version.get() <= horizon.get();
        proof {
            if gone {
                assert forall|at: int| at >= horizon.raw() implies #[trigger] self.visible(at) matches Some((_, None)) by {
                    seen_is_counted(self.0@, at, 1);
                }
            }
        }
        gone
    }

    /// Writes the versions.
    ///
    /// # Errors
    ///
    /// When `out` fails or there are too many versions, or a value is too
    /// long, for its prefix.
    #[verifier::external]
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let count = u32::try_from(self.0.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        for (version, value) in &self.0 {
            out.write_all(&version.get().to_le_bytes())?;
            match value {
                Some(value) => {
                    out.write_all(&[1])?;
                    put_bytes(out, value)?;
                }
                None => out.write_all(&[0])?,
            }
        }
        Ok(())
    }

    /// Reads versions [`Versions::encode`] wrote, none newer than
    /// `newest`.
    ///
    /// # Errors
    ///
    /// When the input ends early, a tag is unknown, or the versions are
    /// none, out of order or newer than `newest`.
    #[verifier::external]
    pub fn decode(reader: &mut Reader<'_>, newest: Version) -> Result<Self, DecodeError> {
        let versions = Self::read(reader, |version, value| (version, value.map(Box::from)))?;
        if versions.last().is_some_and(|(last, _): &Entry| *last > newest) {
            return Err(DecodeError::Invalid);
        }
        Ok(Self::holding(versions))
    }

    /// Reads the versions [`Versions::encode`] wrote, oldest first, each as
    /// `row` makes it of the version and what it wrote.
    ///
    /// # Errors
    ///
    /// When the input ends early, a tag is unknown, or the versions are none
    /// or out of order.
    #[verifier::external]
    pub(super) fn read<'a, T>(
        reader: &mut Reader<'a>,
        row: impl Fn(Version, Option<&'a [u8]>) -> T,
    ) -> Result<Vec<T>, DecodeError> {
        let mut rows = Vec::new();
        let mut last = None;
        for _ in 0..reader.read::<u32>()? {
            let version = Version::new(reader.read()?);
            let value = match reader.read::<u8>()? {
                0 => None,
                1 => Some(reader.bytes()?),
                other => return Err(DecodeError::Tag(other)),
            };
            if last.is_some_and(|last| last >= version) {
                return Err(DecodeError::Invalid);
            }
            last = Some(version);
            rows.push(row(version, value));
        }
        if rows.is_empty() {
            return Err(DecodeError::Invalid);
        }
        Ok(rows)
    }
}

/// A version of a key and what it wrote: a value, or none for a removal.
pub(super) type Row<'a> = (Version, Option<&'a [u8]>);

/// `entry` as a row.
#[verifier::external]
pub(super) fn row((version, value): &Entry) -> Row<'_> {
    (*version, value.as_deref())
}

/// `seen` counts the entries at or before `at` when they come first.
proof fn seen_is_counted(history: Seq<Entry>, at: int, count: int)
    requires
        0 <= count <= history.len(),
        forall|i: int| 0 <= i < count ==> #[trigger] history[i].0.raw() <= at,
        forall|i: int| count <= i < history.len() ==> #[trigger] history[i].0.raw() > at,
    ensures
        seen(history, at) == count,
    decreases history.len(),
{
    if history.len() > 0 && count > 0 {
        let rest = history.drop_first();
        assert forall|i: int| 0 <= i < count - 1 implies #[trigger] rest[i].0.raw() <= at by {
            assert(rest[i] == history[i + 1]);
        }
        assert forall|i: int| count - 1 <= i < rest.len() implies #[trigger] rest[i].0.raw() > at by {
            assert(rest[i] == history[i + 1]);
        }
        seen_is_counted(rest, at, count - 1);
    }
}

/// In an ordered history, the entries `seen` counts come first.
proof fn seen_partitions(history: Seq<Entry>, at: int)
    requires
        forall|i: int, j: int|
            0 <= i < j < history.len() ==> #[trigger] history[i].0.raw() < #[trigger] history[j].0.raw(),
    ensures
        0 <= seen(history, at) <= history.len(),
        forall|i: int| 0 <= i < seen(history, at) ==> #[trigger] history[i].0.raw() <= at,
        forall|i: int| seen(history, at) <= i < history.len() ==> #[trigger] history[i].0.raw() > at,
    decreases history.len(),
{
    if history.len() > 0 && history[0].0.raw() <= at {
        let rest = history.drop_first();
        assert forall|i: int, j: int| 0 <= i < j < rest.len() implies #[trigger] rest[i].0.raw() < #[trigger] rest[j].0.raw() by {
            assert(rest[i] == history[i + 1] && rest[j] == history[j + 1]);
        }
        seen_partitions(rest, at);
        assert forall|i: int| 0 <= i < seen(history, at) implies #[trigger] history[i].0.raw() <= at by {
            if i > 0 {
                assert(history[i] == rest[i - 1]);
            }
        }
        assert forall|i: int| seen(history, at) <= i < history.len() implies #[trigger] history[i].0.raw() > at by {
            assert(history[i] == rest[i - 1]);
        }
    } else if history.len() > 0 {
        assert forall|i: int| 0 <= i < history.len() implies #[trigger] history[i].0.raw() > at by {
            if i > 0 {
                assert(history[0].0.raw() < history[i].0.raw());
            }
        }
    }
}

/// Puts `entry` last, and adds what it encodes to to `load`. The first two
/// get room for themselves alone: most keys hold one version, or two for a
/// while, and `Vec::push` makes room for four. Trusted: Verus has no
/// specification of `Vec::reserve_exact`.
#[verifier::external_body]
fn append(entries: &mut Vec<Entry>, entry: Entry, load: &mut u64)
    ensures
        final(entries)@ == old(entries)@.push(entry),
{
    *load = load.saturating_add(Footprint::of_version(entry.1.as_deref()));
    if entries.len() < 2 {
        entries.reserve_exact(1);
    }
    entries.push(entry);
}

/// Drops the first `count` entries of `entries`, keeping the rest in
/// order, and takes what they encode to off `load`. The last two keep no
/// room beside them, as [`append`] made none. Trusted: it is `Vec::drain`,
/// which Verus has no specification of.
#[verifier::external_body]
fn drop_front(entries: &mut Vec<Entry>, count: usize, load: &mut u64)
    requires
        count <= old(entries).len(),
    ensures
        final(entries)@ == old(entries)@.subrange(count as int, old(entries).len() as int),
{
    let dropped = Footprint::of_versions(entries.drain(..count).as_slice());
    *load = load.saturating_sub(dropped);
    if entries.len() < 3 {
        entries.shrink_to_fit();
    }
}

/// Takes what the version `entry` encodes to off `load`, if there is one.
/// Trusted: the load is outside what Verus proves of a history.
#[verifier::external_body]
fn lighten(load: &mut u64, entry: Option<&Entry>) {
    if let Some((_, value)) = entry {
        *load = load.saturating_sub(Footprint::of_version(value.as_deref()));
    }
}

/// Whether forgetting dropped any version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Forgot {
    Nothing,
    Some,
}

} // verus!

/// The bytes a state's keys take as [`KvState::encode`] writes them.
///
/// It counts each key with every version of its value the state still
/// keeps, removals included. The snapshot of a shard is about this large,
/// and so is the shard in memory.
///
/// [`KvState::encode`]: super::KvState::encode
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Footprint(u64);

impl Footprint {
    /// Nothing at all.
    pub const ZERO: Self = Self(0);

    /// A footprint of `bytes`.
    #[must_use]
    pub const fn new(bytes: u64) -> Self {
        Self(bytes)
    }

    /// The bytes.
    #[must_use]
    pub const fn bytes(self) -> u64 {
        self.0
    }

    /// The footprint of one key and its history, as it is encoded: the
    /// length prefixed key, the count of versions, and each version with
    /// its tag and, unless it is a removal, its length prefixed value.
    ///
    /// The history keeps what its versions take as they change, so this
    /// does not walk them: a key written often keeps thousands.
    pub(super) fn of(key: &[u8], history: &Versions) -> Self {
        Self(
            prefixed(key.len())
                .saturating_add(history.1)
                .saturating_add(COUNT),
        )
    }

    /// The footprint of one key written once, with `value`.
    pub(super) fn of_lone(key: &[u8], value: &[u8]) -> Self {
        Self(
            prefixed(key.len())
                .saturating_add(Self::of_version(Some(value)))
                .saturating_add(COUNT),
        )
    }

    /// The bytes of one version holding `value`, or a removal: the
    /// version, its tag and the length prefixed value.
    pub(super) fn of_version(value: Option<&[u8]>) -> u64 {
        let value = value.map_or(0, |value| prefixed(value.len()));
        VERSION.saturating_add(TAG).saturating_add(value)
    }

    /// The bytes of `versions`, as [`Footprint::of_version`] counts each.
    pub(super) fn of_versions<'a>(versions: impl IntoIterator<Item = &'a Entry>) -> u64 {
        versions
            .into_iter()
            .map(|(_, value)| Self::of_version(value.as_deref()))
            .fold(0, u64::saturating_add)
    }

    /// The footprint of one key and its value as a parcel holds them: the
    /// length prefixed key and the length prefixed value.
    pub(super) fn of_entry(key: &[u8], value: &[u8]) -> Self {
        Self(prefixed(key.len()).saturating_add(prefixed(value.len())))
    }

    /// The footprint of keys whose bytes and encoded versions `tally`
    /// counts: each key adds its length prefix.
    pub(super) const fn of_tally(tally: Tally) -> Self {
        Self(
            tally
                .bytes()
                .saturating_add(tally.count().saturating_mul(COUNT)),
        )
    }

    /// Both together.
    #[must_use]
    pub const fn saturating_add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }

    pub(super) const fn saturating_sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }
}

/// The bytes of a length prefix, and of the count of a key's versions.
const COUNT: u64 = 4;
/// The bytes of a version.
const VERSION: u64 = 8;
/// The bytes of the tag that tells a value from a removal.
const TAG: u64 = 1;

/// `len` bytes after their length prefix.
fn prefixed(len: usize) -> u64 {
    u64::try_from(len).map_or(u64::MAX, |len| len.saturating_add(COUNT))
}

#[cfg(test)]
mod tests {
    use crate::Sure;
    use std::borrow::Cow;

    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{Footprint, Forgot, Versions};
    use crate::command::Command;
    use crate::command::txn::WriteBatch;
    use crate::group;
    use crate::state::KvState;
    use crate::version::Version;

    fn encoded(state: &KvState) -> u64 {
        let mut out = Vec::new();
        state.encode(&mut out).unwrap();
        u64::try_from(out.len()).unwrap()
    }

    fn written(writes: &[(u8, Option<usize>)]) -> KvState {
        let mut state = KvState::default();
        for (step, (key, value)) in (1..).zip(writes) {
            let batch = value.map_or_else(
                || WriteBatch::new().delete([*key]),
                |len| WriteBatch::new().put([*key], vec![0; len]),
            );
            let _outcome = state.apply(Version::new(step), Command::Kv(batch)).sure();
        }
        state
    }

    #[test]
    fn versions_are_counted_removals_included() {
        let state = written(&[(1, Some(3)), (1, None), (1, Some(2))]);
        let versions = state.versions(&[1]).sure().unwrap();
        assert_eq!(versions.count(), 3);
    }

    #[test]
    fn one_or_two_versions_take_no_room_beside_them() {
        let write = |history: &mut Versions, version| {
            history.write(Version::new(version), Some([7].into()));
        };
        let room = |history: &Versions| (history.count(), history.0.capacity());
        let mut history = Versions::default();
        write(&mut history, 1);
        assert_eq!(room(&history), (1, 1), "written once");
        write(&mut history, 2);
        assert_eq!(room(&history), (2, 2), "and again");
        write(&mut history, 3);
        assert!(history.0.capacity() > 3, "one written often grows by more");
        let mut encoded = Vec::new();
        history.encode(&mut encoded).unwrap();
        let read = Versions::decode(&mut Reader::new(&encoded), Version::new(3)).unwrap();
        assert_eq!(room(&read), (3, 3), "read back");
        assert_eq!(history.forget(Version::new(2)), Forgot::Some);
        assert_eq!(room(&history), (2, 2), "all but two forgotten");
        assert_eq!(history.forget(Version::new(3)), Forgot::Some);
        assert_eq!(room(&history), (1, 1), "all but one");
    }

    #[test]
    fn a_footprint_counts_every_kept_version() {
        assert_eq!(
            KvState::default().footprint().sure(),
            Footprint::ZERO,
            "empty"
        );
        // Key: 4 + 1, count 4, then 8 + 1 + 4 + 1 + 3, the value stored
        // lasting, and 8 + 1 for the removal.
        let state = written(&[(1, Some(3)), (1, None)]);
        assert_eq!(
            state.footprint().sure(),
            Footprint::new(5 + 4 + 17 + 9),
            "a key"
        );
        assert_eq!(Footprint::new(7).bytes(), 7, "bytes");
    }

    #[test]
    fn the_middle_cuts_the_footprint_in_halves() {
        assert_eq!(KvState::default().middle().sure(), None, "empty");
        assert_eq!(written(&[(1, Some(9))]).middle().sure(), None, "one key");
        let even = written(&[(1, Some(9)), (2, Some(9)), (3, Some(9)), (4, Some(9))]);
        assert_eq!(
            even.middle().sure().as_deref(),
            Some([3].as_slice()),
            "even"
        );
        let heavy_last = written(&[(1, Some(1)), (2, Some(1)), (3, Some(90))]);
        assert_eq!(
            heavy_last.middle().sure().as_deref(),
            Some([3].as_slice()),
            "the last key"
        );
        let heavy_first = written(&[(1, Some(90)), (2, Some(1)), (3, Some(1))]);
        assert_eq!(
            heavy_first.middle().sure().as_deref(),
            Some([2].as_slice()),
            "the first key"
        );
    }

    #[test]
    fn the_middle_keeps_a_slot_whole() {
        let put = |state: &mut KvState, step, key: Vec<u8>, len| {
            let batch = WriteBatch::new().put(key, vec![0; len]);
            let _outcome = state.apply(Version::new(step), Command::Kv(batch)).sure();
        };
        // "b" falls in slot 3300 and "a" in 15495. The middle falls among
        // the fields of "a": the split moves to where its slot begins.
        let mut state = KvState::default();
        put(&mut state, 1, group::key(b"b", b"s"), 10);
        put(&mut state, 2, group::key(b"a", b"h"), 1);
        put(&mut state, 3, group::key(b"a", b"f1"), 10);
        put(&mut state, 4, group::key(b"a", b"f2"), 10);
        put(&mut state, 5, group::key(b"a", b"f3"), 10);
        assert_eq!(
            state.middle().sure().as_deref(),
            Some(group::Slot::of(b"a").start().as_slice()),
            "where the slot of a begins"
        );
        // A slot alone does not split, whatever names it holds.
        let mut alone = KvState::default();
        put(&mut alone, 1, group::key(b"{a}1", b"f1"), 10);
        put(&mut alone, 2, group::key(b"{a}2", b"f2"), 10);
        put(&mut alone, 3, group::key(b"{a}3", b"f3"), 10);
        assert_eq!(alone.middle().sure(), None, "nothing before the slot");
    }

    #[test]
    fn the_middle_keeps_an_apps_plot_whole() {
        let put = |state: &mut KvState, step, key: Vec<u8>, len| {
            let batch = WriteBatch::new().put(key, vec![0; len]);
            let _outcome = state.apply(Version::new(step), Command::Kv(batch)).sure();
        };
        let plotted =
            |plot: &[u8], rest: &[u8]| [b"app/shop/".as_slice(), &group::plot(plot), rest].concat();
        // The middle falls among the keys of the plot "b": the split moves
        // to where the plot begins.
        let mut state = KvState::default();
        put(&mut state, 1, plotted(b"a", b"x"), 10);
        put(&mut state, 2, plotted(b"b", b"h"), 1);
        put(&mut state, 3, plotted(b"b", b"f1"), 10);
        put(&mut state, 4, plotted(b"b", b"f2"), 10);
        put(&mut state, 5, plotted(b"b", b"f3"), 10);
        assert_eq!(
            state.middle().sure().as_deref(),
            Some(plotted(b"b", b"").as_slice()),
            "where the plot b begins"
        );
        // A plot alone does not split, whatever keys it holds.
        let mut alone = KvState::default();
        put(&mut alone, 1, plotted(b"a", b"1"), 10);
        put(&mut alone, 2, plotted(b"a", b"2"), 10);
        put(&mut alone, 3, plotted(b"a", b"3"), 10);
        assert_eq!(alone.middle().sure(), None, "nothing before the plot");
        // Keys of the space outside its plots split as any key does.
        let mut loose = KvState::default();
        put(&mut loose, 1, b"app/shop/1".to_vec(), 10);
        put(&mut loose, 2, b"app/shop/2".to_vec(), 10);
        put(&mut loose, 3, b"app/shop/3".to_vec(), 10);
        assert_eq!(
            loose.middle().sure().as_deref(),
            Some(b"app/shop/3".as_slice())
        );
    }

    fn writes() -> impl Strategy<Value = Vec<(u8, Option<usize>)>> {
        proptest::collection::vec((0_u8..8, proptest::option::of(0_usize..40)), 0..24)
    }

    proptest! {
        #[test]
        fn a_footprint_is_the_encoded_keys(writes in writes()) {
            let state = written(&writes);
            let empty = KvState::new(state.retention());
            let header = encoded(&empty);
            prop_assert_eq!(state.footprint().sure().bytes(), encoded(&state).checked_sub(header).unwrap());
        }

        #[test]
        fn the_tallies_match_a_walk_of_every_key(writes in writes(), share in 1_u64..=100) {
            use crate::state::medium::{Keys as _, reaching_of_all};
            let state = written(&writes);
            let keys = &state.keys;
            let newest = state.version;
            let mut walked = Footprint::ZERO;
            for record in keys.range(std::ops::Bound::Unbounded, std::ops::Bound::Unbounded, newest) {
                let (key, versions) = record.sure();
                walked = walked.saturating_add(versions.footprint(&key));
            }
            prop_assert_eq!(keys.footprint(newest).sure(), walked);
            // Up to all it takes, and one byte past that.
            let bytes = walked.bytes().saturating_mul(share).div_euclid(99).max(1);
            prop_assert_eq!(
                keys.reaching(bytes, newest).sure(),
                reaching_of_all(keys, bytes, newest).sure()
            );
        }

        #[test]
        fn the_middle_leaves_keys_on_both_sides(writes in writes()) {
            let state = written(&writes);
            let keys: Vec<Cow<'_, [u8]>> = state.keys().map(Sure::sure).collect();
            match state.middle().sure() {
                None => prop_assert!(keys.len() < 2),
                Some(middle) => {
                    prop_assert!(keys.first().is_some_and(|first| *first < middle));
                    prop_assert!(keys.contains(&middle));
                }
            }
        }

        #[test]
        fn no_other_key_cuts_more_evenly_on_the_heavy_side(writes in writes()) {
            let state = written(&writes);
            let Some(middle) = state.middle().sure() else { return Ok(()) };
            let total = state.footprint().sure().bytes();
            let left = |at: &[u8]| -> u64 {
                let mut left = state.clone();
                let _right = left.split_off(at, crate::Memory::default()).sure();
                left.footprint().sure().bytes()
            };
            let cut = left(&middle);
            // The left side holds at least half, unless the last key
            // alone holds more; and the key before holds less than half.
            let last = state.keys().map(Sure::sure).last();
            prop_assert!(cut.saturating_mul(2) >= total || Some(&middle) == last.as_ref());
            let before = state.keys().map(Sure::sure).take_while(|key| *key < middle).last();
            if let Some(before) = before.filter(|key| Some(key) != state.keys().map(Sure::sure).next().as_ref()) {
                prop_assert!(left(&before).saturating_mul(2) < total);
            }
        }
    }

    proptest! {
        /// A history's load is what its versions encode to, however it was
        /// written and forgotten.
        #[test]
        fn a_history_keeps_what_its_versions_take(
            steps in proptest::collection::vec(
                (0_u64..3, proptest::option::of(proptest::collection::vec(any::<u8>(), 0..40)), 0_u64..4),
                1..60,
            ),
        ) {
            let mut history = Versions::default();
            let mut version = 1_u64;
            for (gap, value, behind) in steps {
                version = version.saturating_add(gap);
                history.write(Version::new(version), value.map(Vec::into_boxed_slice));
                let _forgot = history.forget(Version::new(version.saturating_sub(behind)));
                prop_assert_eq!(history.1, Footprint::of_versions(&history.0));
            }
            let mut encoded = Vec::new();
            history.encode(&mut encoded).unwrap();
            let encoded = u64::try_from(encoded.len()).unwrap();
            prop_assert_eq!(history.1.checked_add(4), Some(encoded), "the count, then the versions");
            prop_assert_eq!(Footprint::of(b"", &history).bytes().checked_sub(history.1), Some(8));
        }
    }
}
