//! The keys a structure has, apart from every other's.
//!
//! A scope is a path of names and keys, which lies in the app's area as
//! [`SCOPE`] and then a step for each: a tag that says what it is, and what
//! it names, which ends itself. A structure's own keys follow the tag of
//! its kind. So no two scopes share a key, and neither do two kinds of
//! structure over one scope, nor any of them and a [`Map::named`], whose
//! name is text and starts with no such byte.
//!
//! The JS SDK (`crates/procedures/js/src/scope.ts`) lays the same out.

use std::borrow::Cow;
use std::ops::Bound;

use crate::error::Malformed;
use crate::key::{Key, KeyPart, KeyReader, put_escaped};
use crate::map::{Map, PLOT, Range};
use crate::value::Value;

/// The first byte of every scope, which no text has.
const SCOPE: u8 = 0xFE;

/// What a step of a path is.
#[derive(Debug, Clone, Copy)]
enum Step {
    Name,
    Text,
    Integer,
    Bytes,
    Kind,
}

impl Step {
    const fn tag(self) -> u8 {
        match self {
            Self::Name => 1,
            Self::Text => 2,
            Self::Integer => 3,
            Self::Bytes => 4,
            Self::Kind => 5,
        }
    }

    /// The one whose tag is `tag`: a structure's is none.
    fn of(tag: u8) -> Option<Self> {
        let all = [
            Self::Name,
            Self::Text,
            Self::Integer,
            Self::Bytes,
            Self::Kind,
        ];
        all.into_iter().find(|step| step.tag() == tag)
    }
}

/// What a structure is, of those there are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Standard {
    /// A map.
    Map,
    /// A set: its items are its keys.
    Set,
    /// A cell: it has one key, and nothing follows its tag.
    Cell,
    /// A volume: pages of bytes.
    Volume,
    /// A journal: records in order.
    Journal,
    /// A queue: values that leave in the order they came.
    Queue,
    /// A limit: when it was last taken of.
    Limit,
}

impl Standard {
    /// The tag its keys follow: no [`Step`]'s.
    const fn tag(self) -> u8 {
        match self {
            Self::Map => 0x10,
            Self::Set => 0x11,
            Self::Cell => 0x12,
            Self::Volume => 0x13,
            Self::Journal => 0x14,
            Self::Queue => 0x15,
            Self::Limit => 0x16,
        }
    }
}

/// A path of names and keys: where a structure's keys lie.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Path {
    bytes: Vec<u8>,
}

impl Path {
    /// The path of the one name `name`.
    #[must_use]
    pub fn named(name: &str) -> Self {
        Self { bytes: vec![SCOPE] }.name(name)
    }

    /// The path for `key` within this one.
    #[must_use]
    pub fn of<K: ScopeKey + ?Sized>(&self, key: &K) -> Self {
        key.parts()
            .into_iter()
            .fold(self.clone(), |path, part| match part {
                ScopePart::Text(text) => path.step(Step::Text, text.as_bytes()),
                ScopePart::Integer(number) => {
                    path.step(Step::Integer, number.to_string().as_bytes())
                }
                ScopePart::Bytes(bytes) => path.step(Step::Bytes, bytes),
            })
    }

    /// The path in the plot `plot`.
    #[must_use]
    pub fn in_plot<P: Key>(&self, plot: &P) -> Self {
        let within = Map::<(), ()>::under(self.bytes.clone()).in_plot(plot);
        Self {
            bytes: within.prefix().to_vec(),
        }
    }

    /// The path to `name` within this one.
    #[must_use]
    pub fn name(self, name: &str) -> Self {
        self.step(Step::Name, name.as_bytes())
    }

    /// The path of a structure of the kind `kind` that lies here.
    #[must_use]
    pub fn kind(self, kind: &str) -> Self {
        self.step(Step::Kind, kind.as_bytes())
    }

    /// The bytes that every key under the path begins with.
    #[must_use]
    pub fn prefix(&self) -> &[u8] {
        &self.bytes
    }

    /// Whether a structure of the kind `kind` lies here.
    #[must_use]
    pub fn is_of(&self, kind: &str) -> bool {
        let step = Self { bytes: Vec::new() }.kind(kind);
        self.bytes.ends_with(&step.bytes)
    }

    /// The same path in no plot and split by nothing.
    #[must_use]
    pub fn unsplit(&self) -> Self {
        let outside = in_a_plot(&self.bytes).map_or(self.bytes.as_slice(), |(_, rest)| rest);
        let mut left = vec![SCOPE];
        let _end = until(outside, &mut left, |_| false);
        Self { bytes: left }
    }

    /// The path that is this one in no plot and split by nothing, and that `key`
    /// lies under.
    #[must_use]
    pub fn around(&self, key: &[u8]) -> Option<Self> {
        let outside = in_a_plot(key).map_or(key, |(_, rest)| rest);
        let mut left = vec![SCOPE];
        let rest = until(outside, &mut left, |left| left == self.bytes)?;
        let bytes = key.strip_suffix(rest)?.to_vec();
        (left == self.bytes).then_some(Self { bytes })
    }

    /// The keys of the structure `standard` that lies here.
    #[must_use]
    pub fn holding<K: Key, V: Value>(&self, standard: Standard) -> Map<K, V> {
        Map::under(self.under(standard))
    }

    /// The path of the structure whose keys begin with `prefix`, if one's do.
    #[must_use]
    pub fn to(prefix: &[u8]) -> Option<Self> {
        let (_standard, bytes) = prefix.split_last()?;
        let outside = in_a_plot(bytes).map_or(bytes, |(_, rest)| rest);
        let bytes = bytes.to_vec();
        (outside.first() == Some(&SCOPE)).then_some(Self { bytes })
    }

    /// What the keys of the structure `standard` that lies here begin with.
    #[must_use]
    pub fn under(&self, standard: Standard) -> Vec<u8> {
        let mut prefix = self.bytes.clone();
        prefix.push(standard.tag());
        prefix
    }

    /// The path a step further.
    fn step(mut self, step: Step, named: &[u8]) -> Self {
        self.bytes.push(step.tag());
        put_escaped(named, &mut self.bytes);
        self
    }
}

/// A path is part of a key too: of what is kept for the structure that lies
/// there.
impl KeyPart for Path {
    fn put(&self, out: &mut Vec<u8>) {
        put_escaped(&self.bytes, out);
    }

    fn read(reader: &mut KeyReader<'_>) -> Result<Self, Malformed> {
        let bytes = Vec::<u8>::read(reader)?;
        let outside = in_a_plot(&bytes).map_or(bytes.as_slice(), |(_, rest)| rest);
        if outside.first() == Some(&SCOPE) {
            Ok(Self { bytes })
        } else {
            Err(Malformed::Outside)
        }
    }
}

/// Where a key of an app's area lies, or what the keys of a map begin with:
/// apart from the plot and the keys that tell many of one name from another.
///
/// ```
/// use oleaph_data::{Located, Map, Path, ScopePart, Standard};
///
/// let game = Path::named("game");
/// let scores: Map<u32, i64> = game.of("lobby").in_plot(&7_u8).holding(Standard::Map);
/// let every: Map<u32, i64> = game.holding(Standard::Map);
/// let key = scores.key(&1);
/// let located = Located::of(&key);
/// assert_eq!(located.key(), every.key(&1));
/// assert_eq!(located.plot(), Some([7].as_slice()));
/// assert_eq!(located.parts(), [ScopePart::Text("lobby")]);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located<'key> {
    plot: Option<Vec<u8>>,
    parts: Vec<Part>,
    key: Cow<'key, [u8]>,
}

/// A [`ScopePart`] of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    Integer(i128),
    Bytes(Vec<u8>),
}

impl<'key> Located<'key> {
    /// Where `key` lies.
    #[must_use]
    pub fn of(key: &'key [u8]) -> Self {
        let (plot, outside) = in_a_plot(key).map_or((None, key), |(plot, rest)| (Some(plot), rest));
        let apart = unsplit(outside);
        let whole = |(parts, left)| (parts, Cow::Owned(left));
        let (parts, left) = apart.map_or_else(|| (Vec::new(), Cow::Borrowed(outside)), whole);
        Self {
            plot,
            parts,
            key: left,
        }
    }

    /// The plot that it lies in, as a key encodes it, if it lies in one.
    #[must_use]
    pub fn plot(&self) -> Option<&[u8]> {
        self.plot.as_deref()
    }

    /// The keys that its scope is split by, in order: none for a map outside of
    /// scopes.
    #[must_use]
    pub fn parts(&self) -> Vec<ScopePart<'_>> {
        let parts = self.parts.iter().map(|part| match part {
            Part::Text(text) => ScopePart::Text(text),
            Part::Integer(number) => ScopePart::Integer(*number),
            Part::Bytes(bytes) => ScopePart::Bytes(bytes),
        });
        parts.collect()
    }

    /// The same key in no plot and in a scope that nothing splits.
    #[must_use]
    pub fn key(&self) -> &[u8] {
        &self.key
    }
}

/// How many pages of a volume, a journal or a queue lie on one shard: 16 MiB.
///
/// A shard never splits them, and a record that runs over pages lies within
/// them, so a shard changes one all by itself.
pub const TOGETHER: u32 = 4096;

/// The pages that lie on one shard with `key` of an app's area, if it is that
/// of one, and what lies before all pages with the first.
///
/// A plot lies on one shard anyway, so `None` is said of what lies in one.
#[must_use]
pub fn together(key: &[u8]) -> Option<Range> {
    let mut reader = KeyReader::new(key.strip_prefix(&[SCOPE])?);
    let tag = loop {
        let [tag] = reader.take().ok()?;
        if Step::of(tag).is_none() {
            break tag;
        }
        let _named = Vec::<u8>::read(&mut reader).ok()?;
    };
    let in_pages = [Standard::Volume, Standard::Journal, Standard::Queue];
    let page = reader.rest();
    if !in_pages.iter().any(|standard| standard.tag() == tag) {
        return None;
    }
    let pages = Map::<u32, ()>::under(key.strip_suffix(page)?.to_vec());
    let page = match page {
        [] => 0,
        page => u32::decode(page).ok()?,
    };
    let first = page.saturating_sub(page.checked_rem(TOGETHER)?);
    let from = match first {
        0 => Bound::Unbounded,
        _ => Bound::Included(first),
    };
    let next = first.checked_add(TOGETHER);
    pages.range(&(from, next.map_or(Bound::Unbounded, Bound::Excluded)))
}

/// The plot that `key` of an app's area lies in, and what is left of `key` past
/// it, if it lies in one.
fn in_a_plot(key: &[u8]) -> Option<(Vec<u8>, &[u8])> {
    let mut reader = KeyReader::new(key.strip_prefix(&[PLOT])?);
    let plot = Vec::<u8>::read(&mut reader).ok()?;
    Some((plot, reader.rest()))
}

/// What is left of `key` past the steps of its path until `done` says so of those
/// that name one, which go to `left`, or past all of them.
fn until<'key>(
    key: &'key [u8],
    left: &mut Vec<u8>,
    done: impl Fn(&[u8]) -> bool,
) -> Option<&'key [u8]> {
    let mut reader = KeyReader::new(key.strip_prefix(&[SCOPE])?);
    while !done(left) {
        let rest = reader.rest();
        let Ok([tag]) = reader.take() else {
            return Some(rest);
        };
        let Some(step) = Step::of(tag) else {
            return Some(rest);
        };
        let named = Vec::<u8>::read(&mut reader).ok()?;
        if matches!(step, Step::Name | Step::Kind) {
            left.push(tag);
            put_escaped(&named, left);
        }
    }
    Some(reader.rest())
}

/// The keys that the scope of `key` is split by, and `key` without them, if it
/// is that of a structure in a scope.
fn unsplit(key: &[u8]) -> Option<(Vec<Part>, Vec<u8>)> {
    let mut reader = KeyReader::new(key.strip_prefix(&[SCOPE])?);
    let (mut parts, mut left) = (Vec::new(), vec![SCOPE]);
    loop {
        let [tag] = reader.take().ok()?;
        let Some(step) = Step::of(tag) else {
            left.push(tag);
            left.extend_from_slice(reader.rest());
            return Some((parts, left));
        };
        let named = Vec::<u8>::read(&mut reader).ok()?;
        match step {
            Step::Name | Step::Kind => {
                left.push(tag);
                put_escaped(&named, &mut left);
            }
            Step::Text => parts.push(Part::Text(String::from_utf8(named).ok()?)),
            Step::Integer => {
                let digits = String::from_utf8(named).ok()?;
                parts.push(Part::Integer(digits.parse().ok()?));
            }
            Step::Bytes => parts.push(Part::Bytes(named)),
        }
    }
}

/// A part of what a [`ScopeKey`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScopePart<'key> {
    /// Text, as a user's name is.
    Text(&'key str),
    /// An integer, as an id is.
    Integer(i128),
    /// Bytes, as a principal is.
    Bytes(&'key [u8]),
}

/// What a scope may be split by ([`Path::of`]): text, integers, bytes, and
/// tuples of them. A type of an app's own says which parts it is.
pub trait ScopeKey {
    /// Its parts: other keys have others.
    fn parts(&self) -> Vec<ScopePart<'_>>;
}

impl<K: ScopeKey + ?Sized> ScopeKey for &K {
    fn parts(&self) -> Vec<ScopePart<'_>> {
        (**self).parts()
    }
}

impl ScopeKey for str {
    fn parts(&self) -> Vec<ScopePart<'_>> {
        vec![ScopePart::Text(self)]
    }
}

impl ScopeKey for String {
    fn parts(&self) -> Vec<ScopePart<'_>> {
        self.as_str().parts()
    }
}

impl ScopeKey for [u8] {
    fn parts(&self) -> Vec<ScopePart<'_>> {
        vec![ScopePart::Bytes(self)]
    }
}

impl ScopeKey for Vec<u8> {
    fn parts(&self) -> Vec<ScopePart<'_>> {
        self.as_slice().parts()
    }
}

/// Integers: the same whatever their width.
macro_rules! integers {
    ($($ty:ty),*) => {$(
        impl ScopeKey for $ty {
            fn parts(&self) -> Vec<ScopePart<'_>> {
                vec![ScopePart::Integer(i128::from(*self))]
            }
        }
    )*};
}

integers!(u8, u16, u32, u64, i8, i16, i32, i64, i128);

/// Tuples: the parts of each, in order.
macro_rules! tuple {
    ($($name:ident),+) => {
        impl<$($name: ScopeKey),+> ScopeKey for ($($name,)+) {
            fn parts(&self) -> Vec<ScopePart<'_>> {
                #[expect(non_snake_case, reason = "the names are the tuple's type parameters")]
                let ($($name,)+) = self;
                [$($name.parts()),+].concat()
            }
        }
    };
}

tuple!(A, B);
tuple!(A, B, C);
tuple!(A, B, C, D);

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Located, Path, ScopePart, Standard, TOGETHER, together};
    use crate::error::Malformed;
    use crate::key::Key as _;
    use crate::map::Map;

    proptest! {
        #[test]
        fn a_key_says_where_it_lies(
            text: String, number: i128, bytes: Vec<u8>, plot: Option<String>, key: Vec<u8>,
        ) {
            let named = |path: Path| path.name("scores").kind("one");
            let map = |path: Path| named(path).holding::<Vec<u8>, i64>(Standard::Map);
            let game = Path::named("game");
            let split = game.of(&(text.as_str(), number, bytes.as_slice()));
            let split = match &plot {
                Some(plot) => split.in_plot(plot),
                None => split,
            };
            let laid = map(split).key(&key);
            let located = Located::of(&laid);
            prop_assert_eq!(located.key(), map(game).key(&key));
            prop_assert_eq!(located.plot().is_some(), plot.is_some());
            prop_assert_eq!(located.parts(), [
                ScopePart::Text(&text), ScopePart::Integer(number), ScopePart::Bytes(&bytes),
            ]);
        }

        #[test]
        fn a_key_lies_in_what_keeps_the_structure_that_it_is_of(
            room: String, plot: Option<u32>, seat: u8, key: Vec<u8>,
        ) {
            let game = || Path::named("game");
            let one = |path: Path| path.kind("one");
            let split = game().of(room.as_str());
            let split = one(match &plot {
                Some(plot) => split.in_plot(plot),
                None => split,
            });
            let inner = split.clone().name("seats").of(&seat);
            let laid = inner.holding::<Vec<u8>, i64>(Standard::Map).key(&key);
            prop_assert_eq!(split.unsplit(), one(game()));
            prop_assert_eq!(one(game()).around(&laid), Some(split.clone()));
            let seats = one(game()).name("seats");
            prop_assert_eq!(seats.around(&laid), Some(split.clone().name("seats")));
            prop_assert_eq!(one(Path::named("other")).around(&laid), None);
            prop_assert_eq!(seats.around(split.prefix()), None);
            prop_assert!(split.is_of("one") && !split.is_of("on") && !inner.is_of("one"));
        }

        #[test]
        fn a_key_of_no_scope_stays_as_it_is(key: Vec<u8>) {
            let map = Map::<Vec<u8>, i64>::named("scores");
            let laid = map.key(&key);
            let located = Located::of(&laid);
            prop_assert_eq!(located.key(), laid.as_slice());
            prop_assert!(located.parts().is_empty());
        }
    }

    #[test]
    fn so_many_pages_lie_together() {
        for standard in [Standard::Volume, Standard::Journal, Standard::Queue] {
            let pages: Map<u32, ()> = Path::named("text").of(&(7_u8, "ann")).holding(standard);
            let first = pages.range(&..TOGETHER);
            assert_eq!(together(pages.prefix()), first, "what lies beside them");
            assert_eq!(together(&pages.key(&0)), first);
            assert_eq!(together(&pages.key(&(TOGETHER - 1))), first);
            for page in [3 * TOGETHER, 3 * TOGETHER + 1, 4 * TOGETHER - 1] {
                let lie = pages.range(&(3 * TOGETHER..4 * TOGETHER));
                assert_eq!(together(&pages.key(&page)), lie, "{page}");
            }
            let last = pages.range(&(u32::MAX - TOGETHER + 1..));
            assert_eq!(together(&pages.key(&u32::MAX)), last);
            let longer = [pages.key(&1), vec![0]].concat();
            assert_eq!(together(&longer), None, "no page");
            let plotted: Map<u32, ()> = Path::named("text").in_plot(&1_u8).holding(standard);
            assert_eq!(together(&plotted.key(&1)), None, "a plot is whole");
        }
        let scores: Map<u32, ()> = Path::named("scores").holding(Standard::Map);
        assert_eq!(together(&scores.key(&1)), None, "a map");
        assert_eq!(together(&Map::<u32, ()>::named("scores").key(&1)), None);
        assert_eq!(together(Path::named("scores").prefix()), None);
    }

    #[test]
    fn a_path_is_a_key_itself() {
        let game = Path::named("game").of("lobby");
        for path in [game.clone(), game.in_plot(&7_u8).name("scores")] {
            let mut laid = Vec::new();
            path.encode(&mut laid);
            assert!(!laid.is_empty());
            assert_eq!(Path::decode(&laid), Ok(path.clone()));
            assert_eq!(Path::to(&path.under(Standard::Cell)), Some(path));
        }
        assert_eq!([Path::to(b""), Path::to(b"scores")], [None, None]);
        let mut elsewhere = Vec::new();
        b"elsewhere".to_vec().encode(&mut elsewhere);
        assert_eq!(Path::decode(&elsewhere), Err(Malformed::Outside));
    }

    #[test]
    fn a_path_is_what_its_keys_begin_with_whoever_owns_its_parts() {
        let of = |path: Path| {
            let key = path.holding::<u32, u32>(Standard::Map).key(&7);
            assert!(path.prefix().len() > 4 && key.starts_with(path.prefix()));
            key
        };
        let game = Path::named("game");
        let (text, bytes) = ("lobby".to_owned(), vec![1_u8, 2]);
        assert_eq!(of(game.of(&text)), of(game.of("lobby")));
        assert_eq!(of(game.of(&bytes)), of(game.of(bytes.as_slice())));
        assert_ne!(of(game.of(&text)), of(game.of(&bytes)));
    }

    #[test]
    fn what_is_no_scope_s_key_stays_as_it_is() {
        for odd in [
            b"".as_slice(),
            b"\xFE",
            b"\xFE\x01game",
            b"\xFE\x03x\0\x01\x10",
            b"\xFE\x02\xC1\0\x01\x10",
            b"\xFF\x07",
        ] {
            let located = Located::of(odd);
            assert_eq!((located.key(), located.plot()), (odd, None), "{odd:?}");
        }
    }
}
