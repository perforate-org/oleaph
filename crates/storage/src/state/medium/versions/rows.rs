//! What a key's versions wrote, kept small.
//!
//! The newest value is kept whole, for almost every read is of it. One that
//! was written over is kept as the [patch](super::patch) that makes it out of
//! the value written over it, if that is small: a large value of which each
//! write changes a little takes little for each of its versions. A read of an
//! older version starts at the nearest whole value after it and applies the
//! patches back to it, so some are kept whole for it to start at.
//!
//! How a version is kept depends on what it and the next one wrote and on
//! nothing else. So histories of the same versions are kept, weighed and
//! encoded the same, whatever was forgotten before them and when.

use std::borrow::Cow;
use std::io::{self, Write};

use oleaph_codec::{DecodeError, Reader, put_bytes};
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

use super::patch::{apply, between};
use super::{Entry, Footprint, Row};
use crate::version::Version;

/// One in how many versions is kept whole whatever it takes: the most
/// patches a read applies, by and large, of a key written at every version.
const WHOLE: u32 = 64;

/// How what a version wrote is kept, as it is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tag {
    Removed,
    Whole,
    Patched,
}

impl Tag {
    const fn byte(self) -> u8 {
        match self {
            Self::Removed => 0,
            Self::Whole => 1,
            Self::Patched => 2,
        }
    }

    pub(super) fn read(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match reader.read::<u8>()? {
            0 => Ok(Self::Removed),
            1 => Ok(Self::Whole),
            2 => Ok(Self::Patched),
            other => Err(DecodeError::Tag(other)),
        }
    }

    /// Writes it, and `bytes` after it.
    pub(super) fn encode(
        self,
        bytes: Option<&[u8]>,
        out: &mut (impl Write + ?Sized),
    ) -> io::Result<()> {
        out.write_all(&[self.byte()])?;
        bytes.map_or(Ok(()), |bytes| put_bytes(out, bytes))
    }
}

/// What a version wrote, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kept {
    /// Nothing: it removed the key.
    Removed,
    /// This value.
    Whole(Box<[u8]>),
    /// The value this patch makes out of the one the next version wrote.
    Patched(Box<[u8]>),
}

impl Kept {
    fn whole(value: Option<Box<[u8]>>) -> Self {
        value.map_or(Self::Removed, Self::Whole)
    }

    /// Its tag, and the bytes after it.
    const fn parts(&self) -> (Tag, Option<&[u8]>) {
        match self {
            Self::Removed => (Tag::Removed, None),
            Self::Whole(value) => (Tag::Whole, Some(value)),
            Self::Patched(patch) => (Tag::Patched, Some(patch)),
        }
    }

    /// The bytes it takes, encoded with its version.
    fn footprint(&self) -> u64 {
        Footprint::of_version(self.parts().1)
    }

    fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let (tag, bytes) = self.parts();
        tag.encode(bytes, out)
    }

    fn of(tag: Tag, bytes: &[u8]) -> Self {
        match tag {
            Tag::Removed => Self::Removed,
            Tag::Whole => Self::Whole(bytes.into()),
            Tag::Patched => Self::Patched(bytes.into()),
        }
    }

    /// The value, where the next version wrote `next`.
    fn value(&self, next: Option<&[u8]>) -> Option<Cow<'_, [u8]>> {
        match self {
            Self::Removed => None,
            Self::Whole(value) => Some(Cow::Borrowed(value)),
            Self::Patched(patch) => {
                let mut value = next?.to_vec();
                apply(patch, &mut value).ok()?;
                Some(Cow::Owned(value))
            }
        }
    }

    /// The last row's, which `version` wrote, once `next` is written over it.
    fn written_over(self, version: Version, next: Option<&[u8]>) -> Self {
        let Self::Whole(value) = self else {
            return self;
        };
        patched(version, &value, next).map_or(Self::Whole(value), Self::Patched)
    }

    /// The same as the last row's, where the one after it wrote `next`.
    fn into_whole(self, next: Option<&[u8]>) -> Self {
        match self {
            Self::Patched(_) => {
                Self::whole(self.value(next).map(|value| value.into_owned().into()))
            }
            Self::Removed | Self::Whole(_) => self,
        }
    }
}

/// The patch that `value`, which `version` wrote, is kept as once `next` is
/// written over it: `None` when it stays whole.
pub(super) fn patched(version: Version, value: &[u8], next: Option<&[u8]>) -> Option<Box<[u8]>> {
    let next = next.filter(|_| !stays_whole(version));
    next.and_then(|next| between(next, value))
}

/// Whether the value `version` wrote is kept whole. The multiplier is 2^64
/// over the golden ratio, which spreads versions in a row evenly.
const fn stays_whole(version: Version) -> bool {
    let spread = version.get().wrapping_mul(0x9E37_79B9_7F4A_7C15);
    spread.leading_zeros() >= WHOLE.ilog2()
}

/// A version, and what it wrote as it is kept.
type KeptRow = (Version, Kept);

/// What the row at `index` of `rows` wrote: `None` past the last, and for a
/// removal.
fn value(rows: &[KeptRow], index: usize) -> Option<Cow<'_, [u8]>> {
    let ((_, wrote), later) = rows.get(index..)?.split_first()?;
    let Kept::Patched(patch) = wrote else {
        return wrote.value(None);
    };
    let mut patches = vec![patch];
    let nearest = later.iter().find_map(|(_, kept)| {
        if let Kept::Patched(further) = kept {
            patches.push(further);
        }
        kept.value(None)
    });
    let mut value = nearest?.into_owned();
    for each in patches.iter().rev() {
        apply(each, &mut value).ok()?;
    }
    Some(Cow::Owned(value))
}

/// The bytes `rows` encode to.
fn loaded(rows: &[KeptRow]) -> u64 {
    let each = rows.iter().map(|(_, kept)| kept.footprint());
    each.fold(0, u64::saturating_add)
}

/// The first rows of a key's versions, oldest first: those up to some
/// version.
#[derive(Debug, Clone, Copy, Default)]
pub(in crate::state) struct Before<'a> {
    rows: &'a [KeptRow],
    /// How many of `rows` these are. Those after them say what they wrote.
    count: usize,
}

impl<'a> Before<'a> {
    fn versions(self) -> impl DoubleEndedIterator<Item = Version> + 'a {
        let own = self.rows.get(..self.count).unwrap_or_default();
        own.iter().map(|(version, _)| *version)
    }

    /// The first version and the last, if there are any.
    pub(in crate::state) fn ends(self) -> Option<(Version, Version)> {
        self.versions().next().zip(self.versions().next_back())
    }

    /// The last row, and those before it.
    pub(in crate::state) fn split_last(self) -> Option<(Row<'a>, Self)> {
        let last = self.count.checked_sub(1)?;
        let (version, _) = self.rows.get(last)?;
        let rest = Self {
            rows: self.rows,
            count: last,
        };
        Some(((*version, value(self.rows, last)), rest))
    }

    /// Those later than `known`, or all of them, oldest first.
    pub(in crate::state) fn after(self, known: Option<Version>) -> Vec<Row<'a>> {
        let mut later: Vec<Row<'a>> = Vec::new();
        let own = self.rows.iter().enumerate().take(self.count);
        for (index, (version, kept)) in own
            .rev()
            .take_while(|(_, (version, _))| Some(*version) > known)
        {
            // What a patched row is made out of, the next, is at hand, but for
            // the last.
            let wrote = match later.last() {
                Some((_, next)) => kept.value(next.as_deref()),
                None => value(self.rows, index),
            };
            later.push((*version, wrote));
        }
        later.reverse();
        later
    }
}

verus! {

/// The versions of a key and what each wrote, oldest first, with the bytes
/// they encode to: a key written often keeps thousands, weighed on every
/// write.
///
/// The newest is never [patched](Kept::Patched), and one that is, is made
/// out of a value: the next version removed nothing.
///
/// Verus takes it for the list of its entries, as it was given them. That
/// it is, whatever it keeps them as, is held by tests.
#[verifier::external_body]
#[verifier::external_derive]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Rows {
    rows: Vec<KeptRow>,
    load: u64,
}

impl Rows {
    /// The entries, in proofs.
    pub uninterp spec fn entries(&self) -> Seq<Entry>;

    /// How many there are.
    #[verifier::external_body]
    pub(super) const fn len(&self) -> (len: usize)
        ensures
            len == self.entries().len(),
    {
        self.rows.len()
    }

    /// The version at `index`: the first there is, past the last.
    #[verifier::external_body]
    pub(super) fn version(&self, index: usize) -> (version: Version)
        requires
            index < self.entries().len(),
        ensures
            version == self.entries()[index as int].0,
    {
        self.rows.get(index).map_or(Version::ZERO, |(version, _)| *version)
    }

    /// Whether the version at `index` removed the key.
    #[verifier::external_body]
    pub(super) fn removed(&self, index: usize) -> (removed: bool)
        requires
            index < self.entries().len(),
        ensures
            removed == (self.entries()[index as int].1 is None),
    {
        matches!(self.rows.get(index), Some((_, Kept::Removed)))
    }

    /// Puts `entry` last. The first two get room for themselves alone: most
    /// keys hold one version, or two for a while, and `Vec::push` makes room
    /// for four.
    #[verifier::external_body]
    pub(super) fn push(&mut self, entry: Entry)
        ensures
            final(self).entries() == old(self).entries().push(entry),
    {
        let (version, value) = entry;
        if let Some((last, kept)) = self.unplace() {
            self.place(last, kept.written_over(last, value.as_deref()));
        }
        if self.rows.len() < 2 {
            self.rows.reserve_exact(1);
        }
        self.place(version, Kept::whole(value));
    }

    /// Takes the last one off.
    #[verifier::external_body]
    pub(super) fn pop(&mut self)
        requires
            old(self).entries().len() > 0,
        ensures
            final(self).entries() == old(self).entries().drop_last(),
    {
        let Some((_, taken)) = self.unplace() else { return };
        if let Some((last, kept)) = self.unplace() {
            self.place(last, kept.into_whole(taken.value(None).as_deref()));
        }
    }

    /// Drops the first `count`, keeping the rest in order. The last two keep
    /// no room beside them, as [`Rows::push`] made none.
    #[verifier::external_body]
    pub(super) fn drop_front(&mut self, count: usize)
        requires
            count <= old(self).entries().len(),
        ensures
            final(self).entries() == old(self).entries().subrange(count as int, old(self).entries().len() as int),
    {
        let dropped = loaded(self.rows.drain(..count.min(self.rows.len())).as_slice());
        self.load = self.load.saturating_sub(dropped);
        if self.rows.len() < 3 {
            self.rows.shrink_to_fit();
        }
    }

    /// Puts a row last as it is kept.
    #[verifier::external]
    fn place(&mut self, version: Version, kept: Kept) {
        self.load = self.load.saturating_add(kept.footprint());
        self.rows.push((version, kept));
    }

    /// Takes the last row off as it is kept.
    #[verifier::external]
    fn unplace(&mut self) -> Option<KeptRow> {
        let row = self.rows.pop()?;
        self.load = self.load.saturating_sub(row.1.footprint());
        Some(row)
    }

    /// The bytes they encode to, but for their count.
    #[verifier::external]
    pub(super) const fn load(&self) -> u64 {
        self.load
    }

    /// The value the version at `index` wrote, if it wrote one.
    #[verifier::external]
    pub(super) fn value(&self, index: usize) -> Option<Cow<'_, [u8]>> {
        value(&self.rows, index)
    }

    /// The last version and the value it wrote, if there is one.
    #[verifier::external]
    pub(super) fn last(&self) -> Option<(Version, Option<&[u8]>)> {
        let (version, kept) = self.rows.last()?;
        Some((*version, kept.parts().1))
    }

    /// The first `count`.
    #[verifier::external]
    pub(super) fn before(&self, count: usize) -> Before<'_> {
        Before {
            rows: &self.rows,
            count: count.min(self.rows.len()),
        }
    }

    /// The first `count` alone.
    #[verifier::external]
    pub(super) fn first(&self, count: usize) -> Self {
        let mut rows = self.rows.get(..count).unwrap_or(&self.rows).to_vec();
        if let Some((_, last)) = rows.last_mut() {
            let wrote = value(&self.rows, count.saturating_sub(1));
            *last = Kept::whole(wrote.map(|value| value.into_owned().into()));
        }
        Self {
            load: loaded(&rows),
            rows,
        }
    }

    /// Writes the count of rows, `u32`, then each, the newest first: its
    /// version, `u64`, and tag `0` for a removal, or `1` with the length
    /// prefixed value, or `2` with a patch.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are too many rows, or a value is too long,
    /// for its prefix.
    #[verifier::external]
    pub(super) fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let count = u32::try_from(self.rows.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        for (version, kept) in self.rows.iter().rev() {
            out.write_all(&version.get().to_le_bytes())?;
            kept.encode(out)?;
        }
        Ok(())
    }

    /// Reads the rows [`Rows::encode`] wrote, wherever they come from.
    ///
    /// # Errors
    ///
    /// When the input ends early, a tag is unknown, or the rows are none, out
    /// of order, or kept otherwise than these would be.
    #[verifier::external]
    pub(super) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let rows = Self::reopen(reader)?;
        let mut next: Option<Cow<'_, [u8]>> = None;
        for (index, (version, kept)) in rows.rows.iter().enumerate().rev() {
            let value = kept.value(next.as_deref());
            let is_last = index.saturating_add(1) == rows.len();
            let whole = Kept::whole(value.as_deref().map(Box::from));
            if !is_last && whole.written_over(*version, next.as_deref()) != *kept {
                return Err(DecodeError::Invalid);
            }
            next = value;
        }
        Ok(rows)
    }

    /// Reads the rows [`Rows::encode`] wrote where only this program writes:
    /// it takes it for granted that patches are of the values after them.
    ///
    /// # Errors
    ///
    /// As [`Outline::read`].
    #[verifier::external]
    pub(super) fn reopen(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut rows = Vec::new();
        let _outline = Outline::walk(reader, |row| {
            let (version, tag, bytes) = row;
            rows.push((version, Kept::of(tag, bytes)));
        })?;
        rows.reverse();
        rows.shrink_to_fit();
        Ok(Self {
            load: loaded(&rows),
            rows,
        })
    }
}

} // verus!

/// What tells most reads all they ask of encoded rows, without decoding the
/// rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Outline<'a> {
    /// How many rows there are.
    count: usize,
    /// The last one's version, and the value it wrote, if it wrote one.
    last: (Version, Option<&'a [u8]>),
    /// As [`Versions::due`](super::Versions::due) says.
    due: Option<Version>,
}

impl<'a> Outline<'a> {
    pub(super) const fn count(self) -> usize {
        self.count
    }

    pub(super) const fn last(self) -> (Version, Option<&'a [u8]>) {
        self.last
    }

    pub(super) const fn due(self) -> Option<Version> {
        self.due
    }

    /// That of the rows [`Rows::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the input ends early, a tag is unknown, or the rows are none, out
    /// of order, or patched where no value follows.
    pub(super) fn read(reader: &mut Reader<'a>) -> Result<Self, DecodeError> {
        Self::walk(reader, |_| {})
    }

    /// The same, handing each row to `take`, the last one first.
    fn walk(
        reader: &mut Reader<'a>,
        mut take: impl FnMut((Version, Tag, &'a [u8])),
    ) -> Result<Self, DecodeError> {
        let mut last = None;
        let mut next: Option<(Version, Tag)> = None;
        // The version after the oldest one so far.
        let mut second = None;
        let count = reader.read::<u32>()?;
        for _ in 0..count {
            let version = Version::new(reader.read()?);
            let tag = Tag::read(reader)?;
            let bytes = match tag {
                Tag::Removed => &[],
                Tag::Whole | Tag::Patched => reader.bytes()?,
            };
            let follows_value = next.is_some_and(|(_, wrote)| wrote != Tag::Removed);
            if next.is_some_and(|(later, _)| later <= version)
                || tag == Tag::Patched && !follows_value
            {
                return Err(DecodeError::Invalid);
            }
            second = next.map(|(later, _)| later);
            next = Some((version, tag));
            let _last = last.get_or_insert_with(|| (version, (tag == Tag::Whole).then_some(bytes)));
            take((version, tag, bytes));
        }
        Ok(Self {
            count: usize::try_from(count).map_err(|_| DecodeError::Invalid)?,
            last: last.ok_or(DecodeError::Invalid)?,
            due: second.or_else(|| {
                let alone = next.filter(|(_, tag)| *tag == Tag::Removed);
                alone.map(|(version, _)| version)
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{DecodeError, Reader};
    use proptest::prelude::*;

    use super::{Entry, Footprint, Kept, Rows, stays_whole};
    use crate::state::Versions;
    use crate::version::Version;

    /// What is done to a key: some versions later, it is written, or
    /// removed, and forgotten but for the last few versions.
    type Step = (u64, Option<Vec<u8>>, u64);

    /// Steps whose values change a little from one to the next, but for some.
    fn steps() -> impl Strategy<Value = Vec<Step>> {
        let change = (
            0..4_u64,
            0..12_u8,
            any::<prop::sample::Index>(),
            any::<u8>(),
            0..20_u64,
        );
        prop::collection::vec(change, 1..200).prop_map(|changes| {
            let mut value = vec![7; 200];
            let step = |(later, what, at, byte, kept): (u64, u8, prop::sample::Index, u8, u64)| {
                let there = at.index(value.len().max(1));
                match what {
                    0 => return (later, None, kept),
                    1 => value = vec![byte; at.index(300)],
                    2 => value.push(byte),
                    _ => value
                        .iter_mut()
                        .skip(there)
                        .take(1)
                        .for_each(|old| *old = byte),
                }
                (later, Some(value.clone()), kept)
            };
            changes.into_iter().map(step).collect()
        })
    }

    /// The bytes `rows` encode to.
    fn encoded(rows: &Rows) -> Vec<u8> {
        let mut out = Vec::new();
        rows.encode(&mut out).unwrap();
        out
    }

    /// All of `rows`, as their entries.
    fn entries(rows: &Rows) -> Vec<Entry> {
        let all = rows.before(rows.len()).after(None).into_iter();
        all.map(|(version, value)| (version, value.map(|value| value.into_owned().into())))
            .collect()
    }

    /// The rows of `entries`.
    fn rows(entries: &[Entry]) -> Rows {
        let mut rows = Rows::default();
        for entry in entries {
            rows.push(entry.clone());
        }
        rows
    }

    proptest! {
        /// Rows are the list of their entries, whatever they are kept as: what
        /// Verus takes them for. And they are kept the same however they
        /// came to hold them.
        #[test]
        fn rows_are_their_entries(steps in steps()) {
            let mut kept = Rows::default();
            let mut model: Vec<Entry> = Vec::new();
            let mut version = 1;
            for (later, value, behind) in steps {
                version = later.saturating_add(version);
                let at = Version::new(version);
                if model.pop_if(|(last, _)| *last == at).is_some() {
                    kept.pop();
                }
                let entry = (at, value.map(Vec::into_boxed_slice));
                model.push(entry.clone());
                kept.push(entry);
                let dropped = model.iter().filter(|(old, _)| old.get().saturating_add(behind) < version).count();
                drop(model.drain(..dropped));
                kept.drop_front(dropped);
                prop_assert_eq!(&kept, &rows(&model));
            }
            prop_assert_eq!(kept.len(), model.len());
            prop_assert_eq!(entries(&kept), model.as_slice());
            let oldest = model.first().map(|(oldest, _)| *oldest);
            for (index, (at, value)) in model.iter().enumerate() {
                prop_assert_eq!(kept.version(index), *at);
                prop_assert_eq!(kept.removed(index), value.is_none());
                prop_assert!(kept.value(index).as_deref() == value.as_deref());
                prop_assert_eq!(kept.first(index), rows(&model[..index]));
                prop_assert_eq!(kept.before(index).after(oldest).len(), index.saturating_sub(1));
            }
            let bytes = encoded(&kept);
            prop_assert_eq!(kept.load().checked_add(4), u64::try_from(bytes.len()).ok());
            let mut reader = Reader::new(&bytes);
            prop_assert_eq!(Rows::decode(&mut reader).unwrap(), kept);
            prop_assert_eq!(reader.remaining(), 0);
        }

        #[test]
        fn rows_of_anything_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..60)) {
            let _rows = Rows::decode(&mut Reader::new(&bytes));
        }
    }

    /// `count` versions of a value of 4 KiB, of which each write changes
    /// eight bytes.
    fn page(count: u64) -> Rows {
        let mut value = vec![7; 4096];
        let mut rows = Rows::default();
        for (version, word) in (1..=count).zip((0..500).cycle()) {
            value.as_chunks_mut::<8>().0[word] = version.to_le_bytes();
            rows.push((Version::new(version), Some(value.as_slice().into())));
        }
        rows
    }

    #[test]
    fn a_large_value_changed_a_little_takes_little_for_each_version() {
        let rows = page(4096);
        let whole = rows
            .rows
            .iter()
            .filter(|(_, kept)| matches!(kept, Kept::Whole(_)));
        let whole: Vec<u64> = whole.map(|(version, _)| version.get()).collect();
        assert!((60..=70).contains(&whole.len()), "{} whole", whole.len());
        let apart = whole.windows(2).map(|pair| pair[1] - pair[0]).max();
        assert!(apart < Some(110), "{apart:?} patches at most");
        assert!(rows.load() < 500_000, "{} bytes, not 16 MB", rows.load());
    }

    #[test]
    fn rows_kept_otherwise_than_they_would_be_are_refused() {
        let value = |byte| Some(vec![byte; 100].into_boxed_slice());
        let row = |version, kept| (Version::new(version), kept);
        let encoded_as = |rows: Vec<super::KeptRow>| {
            let rows = Rows { load: 0, rows };
            Rows::decode(&mut Reader::new(&encoded(&rows)))
        };
        let whole = |byte| Kept::whole(value(byte));
        let patched = Kept::Patched([].into());
        assert!(!stays_whole(Version::new(1)));
        assert!(encoded_as(vec![row(1, patched.clone()), row(2, whole(1))]).is_ok());
        let wrong = [
            (vec![], "none"),
            (vec![row(1, patched.clone())], "the newest patched"),
            (
                vec![row(1, patched), row(2, Kept::Removed)],
                "made out of a removal",
            ),
            (
                vec![row(1, whole(1)), row(2, whole(1))],
                "whole though a patch is small",
            ),
            (
                vec![row(1, Kept::Patched([0, 1, 1, 1].into())), row(2, whole(1))],
                "a patch of another form",
            ),
            (vec![row(2, whole(1)), row(1, whole(2))], "out of order"),
            (vec![row(1, whole(1)), row(1, whole(2))], "a version twice"),
        ];
        for (rows, why) in wrong {
            assert!(
                matches!(encoded_as(rows), Err(DecodeError::Invalid)),
                "{why}"
            );
        }
    }

    #[test]
    fn one_or_two_versions_take_no_room_beside_them() {
        let write = |rows: &mut Rows, version| rows.push((Version::new(version), Some([7].into())));
        let room = |rows: &Rows| (rows.len(), rows.rows.capacity());
        let mut rows = Rows::default();
        write(&mut rows, 1);
        assert_eq!(room(&rows), (1, 1), "written once");
        write(&mut rows, 2);
        assert_eq!(room(&rows), (2, 2), "and again");
        write(&mut rows, 3);
        assert!(rows.rows.capacity() > 3, "one written often grows by more");
        let read = Rows::decode(&mut Reader::new(&encoded(&rows))).unwrap();
        assert_eq!(room(&read), (3, 3), "read back");
        rows.drop_front(1);
        assert_eq!(room(&rows), (2, 2), "all but two forgotten");
        rows.drop_front(1);
        assert_eq!(room(&rows), (1, 1), "all but one");
    }

    #[test]
    fn a_footprint_counts_the_key_and_the_count_of_versions() {
        let versions = Versions::once(Version::new(1), b"abc");
        assert_eq!(Footprint::of(b"", &versions).bytes(), 4 + 4 + 8 + 1 + 4 + 3);
    }
}
