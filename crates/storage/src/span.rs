//! Where a key is: the space it is a key of, and the spans, the
//! half-open ranges of keys, that shards hold, sets of keys made of them,
//! and windows on their first few entries.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Write};
use std::ops::Bound;
use std::str::FromStr;

use oleaph_codec::order::before;
#[cfg(verus_keep_ghost)]
use oleaph_codec::order::{
    between, order_is_strict, order_is_total, order_is_transitive, precedes,
};
use oleaph_codec::{DecodeError, Order, Reader, put_bytes};
use oleaph_crypto::{from_hex, to_hex};

#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

/// Names a space: a key space of its own, split into shards of its
/// own, whose consensus is chosen when it is made. The same key in two
/// spaces is two keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpaceId(u32);

impl SpaceId {
    /// The space a cluster is founded with: every key a client names
    /// without a space.
    pub const DEFAULT: Self = Self(0);

    /// Wraps a raw id.
    #[must_use]
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    /// The raw id.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The `nth` of the ids that name a space to the one node or client
    /// that gave them alone, as to route one that shares a shard: none is an
    /// id of a registry, which counts up from zero.
    #[must_use]
    pub const fn private(nth: u32) -> Option<Self> {
        if nth < 1 << 31 {
            Some(Self(!nth))
        } else {
            None
        }
    }

    /// Whether it names a space to whoever gave it alone, and so must not
    /// be told to another: see [`SpaceId::private`].
    #[must_use]
    pub const fn is_private(self) -> bool {
        self.0 >= 1 << 31
    }
}

impl fmt::Display for SpaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sp{}", self.0)
    }
}

/// The tag of no [`Prefix`].
const NOWHERE: u8 = 0;
/// The tag of a [`Prefix`].
const SOMEWHERE: u8 = 1;

/// What every key of a key space starts with in the shard that holds it.
///
/// Whoever is given such an area knows its keys without the prefix. It goes
/// on what they ask of the shard ([`Command::under`]), and off what the shard
/// answers ([`Outcome::known_in`]), so that the area looks like a shard of
/// its own.
///
/// [`Command::under`]: crate::Command::under
/// [`Outcome::known_in`]: crate::Outcome::known_in
///
/// ```
/// use oleaph_storage::{Prefix, Span};
///
/// let shop = Prefix::new("shop/");
/// assert_eq!(shop.key(b"apple"), b"shop/apple");
/// assert_eq!(shop.strip(b"shop/apple"), Some(&b"apple"[..]));
/// assert_eq!(shop.strip(b"game/apple"), None);
/// let whole = shop.span(&Span::FULL).unwrap();
/// assert!(whole.contains(b"shop/apple") && !whole.contains(b"shop0"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Prefix(Vec<u8>);

impl Prefix {
    /// The area of the keys that start with `prefix`.
    #[must_use]
    pub fn new(prefix: impl Into<Vec<u8>>) -> Self {
        Self(prefix.into())
    }

    /// The key the shard holds the area's `key` under.
    #[must_use]
    pub fn key(&self, key: &[u8]) -> Vec<u8> {
        [self.0.as_slice(), key].concat()
    }

    /// The area's key that the shard holds under `key`, if that is one.
    #[must_use]
    pub fn strip<'key>(&self, key: &'key [u8]) -> Option<&'key [u8]> {
        key.strip_prefix(self.0.as_slice())
    }

    /// Appends `0` for no area, or `1 | prefix` for `area`, length prefixed.
    ///
    /// # Errors
    ///
    /// When the prefix is longer than a `u32` counts.
    pub fn put(area: Option<&Self>, out: &mut Vec<u8>) -> io::Result<()> {
        match area {
            None => out.push(NOWHERE),
            Some(area) => {
                out.push(SOMEWHERE);
                put_bytes(out, &area.0)?;
            }
        }
        Ok(())
    }

    /// Reads what [`Prefix::put`] wrote off the front of `reader`.
    ///
    /// # Errors
    ///
    /// When the bytes end too soon, or the tag is neither.
    pub fn read(reader: &mut Reader<'_>) -> Result<Option<Self>, DecodeError> {
        match reader.read::<u8>()? {
            NOWHERE => Ok(None),
            SOMEWHERE => Ok(Some(Self::new(reader.bytes()?))),
            other => Err(DecodeError::Tag(other)),
        }
    }

    /// The keys of the shard that hold the area's in `span`. There is
    /// always such a span: the prefix keeps the order of the keys.
    #[must_use]
    pub fn span(&self, span: &Span) -> Option<Span> {
        let end = match span.end() {
            End::Before(end) => End::Before(self.key(end)),
            End::Unbounded => End::past_prefix(&self.0),
        };
        Span::new(self.key(span.start()), end)
    }

    /// The area's keys that the shard holds in `span`, if they all are the
    /// area's and it ends among them.
    #[must_use]
    pub fn within(&self, span: &Span) -> Option<Span> {
        let End::Before(end) = span.end() else {
            return None;
        };
        let end = End::Before(self.strip(end)?.to_vec());
        Span::new(self.strip(span.start())?, end)
    }
}

const END_UNBOUNDED: u8 = 0;
const END_BEFORE: u8 = 1;

verus! {

/// Where a [`Span`] ends.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[verifier::external_derive]
#[non_exhaustive]
pub enum End {
    /// Just before this key, which is not in the span.
    Before(Vec<u8>),
    /// After every key.
    Unbounded,
}

impl End {
    /// Whether `key` comes before the end, in proofs.
    pub open spec fn spec_is_after(&self, key: Seq<u8>) -> bool {
        match self {
            Self::Before(end) => precedes(key, end@),
            Self::Unbounded => true,
        }
    }

    /// Whether `key` comes before the end.
    #[must_use]
    pub fn is_after(&self, key: &[u8]) -> (after: bool)
        ensures
            after == self.spec_is_after(key@),
    {
        match self {
            Self::Before(end) => before(key, end.as_slice()),
            Self::Unbounded => true,
        }
    }

    /// The end of the keys that begin with `prefix`: just before the
    /// least key greater than all of them, or after every key when no key
    /// is (`prefix` is empty or all `0xFF`).
    #[must_use]
    #[verifier::external]
    pub fn past_prefix(prefix: &[u8]) -> Self {
        let mut past = prefix.to_vec();
        while let Some(last) = past.pop() {
            if let Some(raised) = last.checked_add(1) {
                past.push(raised);
                return Self::Before(past);
            }
        }
        Self::Unbounded
    }

    /// The bound the end is, as a range's.
    #[must_use]
    #[verifier::external]
    pub fn bound(&self) -> Bound<&[u8]> {
        match self {
            Self::Before(end) => Bound::Excluded(end),
            Self::Unbounded => Bound::Unbounded,
        }
    }

    /// A copy of the end.
    fn copied(&self) -> (copy: Self)
        ensures
            forall|key: Seq<u8>| copy.spec_is_after(key) == self.spec_is_after(key),
    {
        match self {
            Self::Before(end) => Self::Before(copy(end.as_slice())),
            Self::Unbounded => Self::Unbounded,
        }
    }
}

/// A non-empty half-open range of keys, `[start, end)`: every key from
/// `start` on, up to but not including `end`.
///
/// ```
/// use oleaph_storage::{End, Span};
///
/// let span = Span::new("b", End::Before(b"m".to_vec())).expect("not empty");
/// assert!(span.contains(b"b") && span.contains(b"lemon"));
/// assert!(!span.contains(b"a") && !span.contains(b"m"));
/// let (left, right) = span.split_at(b"f").expect("inside");
/// assert_eq!(left.end(), &End::Before(b"f".to_vec()));
/// assert_eq!(right.start(), b"f");
/// ```
///
/// Verus proves, for every key, that a span is never empty, that a split
/// partitions it, and that the ranges it holds have no key outside it
/// (`verus/README.md`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[verifier::external_derive]
pub struct Span {
    start: Vec<u8>,
    end: End,
}

impl Span {
    /// Every key.
    pub exec const FULL: Self = Self {
        start: Vec::new(),
        end: End::Unbounded,
    };

    /// The first key, in proofs.
    pub closed spec fn first(&self) -> Seq<u8> {
        self.start@
    }

    /// Whether `key` is in the span, in proofs.
    pub closed spec fn has(&self, key: Seq<u8>) -> bool {
        !precedes(key, self.start@) && self.end.spec_is_after(key)
    }

    /// Its start is before its end: it is not empty.
    #[verifier::type_invariant]
    spec fn inhabited(&self) -> bool {
        self.end.spec_is_after(self.start@)
    }

    /// The keys from `start` up to `end`, or `None` when there are none.
    #[must_use]
    #[verifier::external_body]
    pub fn new(start: impl Into<Vec<u8>>, end: End) -> Option<Self> {
        Self::of(start.into(), end)
    }

    /// The keys from `start` up to `end`, or `None` when there are none.
    #[expect(clippy::if_then_some_else_none, reason = "Verus has no specification of `bool::then`")]
    fn of(start: Vec<u8>, end: End) -> (span: Option<Self>)
        ensures
            span is Some <==> end.spec_is_after(start@),
            span matches Some(span) ==> forall|key: Seq<u8>|
                #[trigger] span.has(key) <==> !precedes(key, start@) && end.spec_is_after(key),
    {
        if end.is_after(start.as_slice()) {
            Some(Self { start, end })
        } else {
            None
        }
    }

    /// `key` alone.
    #[must_use]
    #[verifier::external_body]
    pub fn only(key: &[u8]) -> Self {
        Self {
            start: key.to_vec(),
            end: End::Before([key, &[0]].concat()),
        }
    }

    /// The first key.
    #[must_use]
    pub const fn start(&self) -> &[u8] {
        self.start.as_slice()
    }

    /// Where it ends.
    #[must_use]
    pub const fn end(&self) -> &End {
        &self.end
    }

    /// Whether `key` is in the span.
    #[must_use]
    pub fn contains(&self, key: &[u8]) -> (inside: bool)
        ensures
            inside == self.has(key@),
    {
        !before(key, self.start.as_slice()) && self.end.is_after(key)
    }

    /// Whether every key between `start` and `end` is in the span.
    #[must_use]
    #[expect(clippy::len_zero, reason = "Verus has no specification of `is_empty` on slices")]
    pub fn holds(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> (held: bool)
        ensures
            held ==> forall|key: Seq<u8>| between(start, end, key) ==> #[trigger] self.has(key),
    {
        let from = self.start.as_slice();
        let starts_inside = match start {
            Bound::Unbounded => from.len() == 0,
            Bound::Included(key) => !before(key, from),
            Bound::Excluded(key) => !before(key, from) || is_successor(from, key),
        };
        let ends_inside = match (end, &self.end) {
            (_, End::Unbounded) => true,
            (Bound::Unbounded, End::Before(_)) => false,
            (Bound::Included(key), End::Before(limit)) => before(key, limit.as_slice()),
            (Bound::Excluded(key), End::Before(limit)) => !before(limit.as_slice(), key),
        };
        let held = starts_inside && ends_inside;
        proof {
            if held {
                assert forall|key: Seq<u8>| between(start, end, key) implies #[trigger] self.has(key) by {
                    held_keys_are_inside(self.start@, &self.end, start, end, key);
                }
            }
        }
        held
    }

    /// The keys between `start` and `end` that are in the span, as bounds
    /// that [`Span::holds`].
    #[must_use]
    #[verifier::external]
    pub fn clip<'a>(
        &'a self,
        start: Bound<&'a [u8]>,
        end: Bound<&'a [u8]>,
    ) -> (Bound<&'a [u8]>, Bound<&'a [u8]>) {
        let from = self.start.as_slice();
        let start = match start {
            Bound::Included(key) | Bound::Excluded(key) if key >= from => start,
            Bound::Unbounded | Bound::Included(_) | Bound::Excluded(_) => Bound::Included(from),
        };
        let end = match (end, &self.end) {
            (_, End::Unbounded) => end,
            (Bound::Included(key), End::Before(limit)) if key < limit.as_slice() => end,
            (Bound::Excluded(key), End::Before(limit)) if key <= limit.as_slice() => end,
            (Bound::Unbounded | Bound::Included(_) | Bound::Excluded(_), End::Before(limit)) => {
                Bound::Excluded(limit.as_slice())
            }
        };
        (start, end)
    }

    /// Whether it and `other` hold a key in common.
    #[must_use]
    #[verifier::external]
    pub fn overlaps(&self, other: &Self) -> bool {
        self.contains(other.start()) || other.contains(self.start())
    }

    /// The keys between `start` and `end`, if there may be any.
    #[must_use]
    #[verifier::external]
    pub fn between(start: Bound<&[u8]>, end: Bound<&[u8]>) -> Option<Self> {
        let start = match start {
            Bound::Unbounded => Vec::new(),
            Bound::Included(key) => key.to_vec(),
            Bound::Excluded(key) => [key, &[0]].concat(),
        };
        let end = match end {
            Bound::Unbounded => End::Unbounded,
            Bound::Included(key) => End::Before([key, &[0]].concat()),
            Bound::Excluded(key) => End::Before(key.to_vec()),
        };
        Self::new(start, end)
    }

    /// The two spans either side of `at`, which must be in the span and
    /// after its start, so that neither is empty. Every key of the span is
    /// in exactly one of them, the left one before `at`.
    #[must_use]
    #[expect(clippy::if_then_some_else_none, reason = "Verus has no specification of `bool::then`")]
    pub fn split_at(&self, at: &[u8]) -> (halves: Option<(Self, Self)>)
        ensures
            halves is Some <==> self.has(at@) && precedes(self.first(), at@),
            halves matches Some((left, right)) ==> forall|key: Seq<u8>|
                (#[trigger] self.has(key) <==> left.has(key) || right.has(key))
                    && !(left.has(key) && right.has(key))
                    && (left.has(key) <==> self.has(key) && precedes(key, at@)),
    {
        proof { use_type_invariant(self); }
        if self.contains(at) && before(self.start.as_slice(), at) {
            let left = Self {
                start: copy(self.start.as_slice()),
                end: End::Before(copy(at)),
            };
            let right = Self {
                start: copy(at),
                end: self.end.copied(),
            };
            proof {
                assert forall|key: Seq<u8>| (#[trigger] self.has(key) <==> left.has(key) || right.has(key))
                    && !(left.has(key) && right.has(key))
                    && (left.has(key) <==> self.has(key) && precedes(key, at@)) by {
                    order_is_total(key, at@);
                    order_is_strict(key, at@);
                    order_is_transitive(self.start@, at@, key);
                    order_is_transitive(key, at@, self.start@);
                    if let End::Before(end) = &self.end {
                        order_is_transitive(key, at@, end@);
                    }
                }
            }
            Some((left, right))
        } else {
            None
        }
    }

    /// What of `whole` lies beyond it, the first part of `whole` in `order`.
    #[must_use]
    #[verifier::external]
    pub fn beyond(&self, whole: &Self, order: Order) -> Option<Self> {
        match (order, self.end()) {
            (Order::Ascending, End::Before(end)) => whole.split_at(end).map(|(_, after)| after),
            (Order::Ascending, End::Unbounded) => None,
            (Order::Descending, _) => whole.split_at(self.start()).map(|(before, _)| before),
        }
    }

    /// Writes the span as `start | 0` when it is unbounded, or
    /// `start | 1 end`; keys length prefixed.
    ///
    /// # Errors
    ///
    /// When `out` fails or a key is too long for its prefix.
    #[verifier::external]
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        put_bytes(out, &self.start)?;
        match &self.end {
            End::Unbounded => out.write_all(&[END_UNBOUNDED]),
            End::Before(end) => {
                out.write_all(&[END_BEFORE])?;
                put_bytes(out, end)
            }
        }
    }

    /// Reads a span written by [`Span::encode`] off the front of `reader`.
    ///
    /// # Errors
    ///
    /// [`DecodeError::Truncated`] when the input ends early,
    /// [`DecodeError::Tag`] for an unknown end, and
    /// [`DecodeError::Invalid`] when the span is empty.
    #[verifier::external]
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let start = reader.bytes()?.to_vec();
        let end = match reader.read::<u8>()? {
            END_UNBOUNDED => End::Unbounded,
            END_BEFORE => End::Before(reader.bytes()?.to_vec()),
            other => return Err(DecodeError::Tag(other)),
        };
        Self::new(start, end).ok_or(DecodeError::Invalid)
    }
}

/// A copy of `key`. Trusted: Verus has no specification of `to_vec`.
#[verifier::external_body]
fn copy(key: &[u8]) -> (copy: Vec<u8>)
    ensures
        copy@ == key@,
{
    key.to_vec()
}

/// Whether `key` is the first key after `before`: `before` and a zero.
/// Trusted: Verus has no specification of `split_last`.
#[verifier::external_body]
fn is_successor(key: &[u8], before: &[u8]) -> (next: bool)
    ensures
        next == (key@ == before@.push(0)),
{
    key.split_last() == Some((&0, before))
}

/// No key comes between `before` and `before` followed by a zero.
proof fn nothing_comes_between(before: Seq<u8>, key: Seq<u8>)
    ensures
        precedes(before, key) ==> !precedes(key, before.push(0)),
    decreases before.len(),
{
    reveal_with_fuel(precedes, 2);
    let next = before.push(0);
    if before.len() == 0 {
        if key.len() > 0 {
            assert(next.len() == 1 && next[0] == 0);
            assert(next.drop_first().len() == 0);
        }
    } else if key.len() > 0 {
        assert(next[0] == before[0]);
        assert(next.drop_first() =~= before.drop_first().push(0));
        if before[0] == key[0] {
            nothing_comes_between(before.drop_first(), key.drop_first());
        }
    }
}

/// What [`Span::holds`] checks keeps every key between the bounds inside.
proof fn held_keys_are_inside(from: Seq<u8>, end: &End, start: Bound<&[u8]>, to: Bound<&[u8]>, key: Seq<u8>)
    requires
        match start {
            Bound::Unbounded => from.len() == 0,
            Bound::Included(first) => !precedes(first@, from),
            Bound::Excluded(first) => !precedes(first@, from) || from == first@.push(0),
        },
        match (to, end) {
            (_, End::Unbounded) => true,
            (Bound::Unbounded, End::Before(_)) => false,
            (Bound::Included(last), End::Before(limit)) => precedes(last@, limit@),
            (Bound::Excluded(last), End::Before(limit)) => !precedes(limit@, last@),
        },
        between(start, to, key),
    ensures
        !precedes(key, from) && end.spec_is_after(key),
{
    match start {
        Bound::Unbounded => {}
        Bound::Included(first) => order_is_transitive(from, first@, key),
        Bound::Excluded(first) => {
            order_is_total(first@, key);
            order_is_strict(first@, key);
            order_is_transitive(from, first@, key);
            nothing_comes_between(first@, key);
            order_is_total(key, from);
        }
    }
    if let End::Before(limit) = end {
        match to {
            Bound::Included(last) => {
                order_is_transitive(key, last@, limit@);
                order_is_total(key, last@);
            }
            Bound::Excluded(last) => {
                order_is_transitive(key, last@, limit@);
                order_is_total(last@, limit@);
            }
            Bound::Unbounded => {}
        }
    }
}

} // verus!

/// Where a space's keys are: the key space they lie in, and which of its keys
/// are the space's, if it shares its shards with others.
///
/// It names the space for as long as there is one, whichever shard holds its
/// keys, and no other space goes by it later. Written as the number of the key
/// space, and `+` with the start of the space's keys in hexadecimal if it
/// shares it: `7`, or `1+000000000000002a01`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Whereabouts {
    space: SpaceId,
    area: Option<Prefix>,
}

/// Text that names no [`Whereabouts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
#[error(
    "where a space's keys are is the number of a key space, and + with hexadecimal digits if it shares that"
)]
pub struct BadWhereabouts;

impl Whereabouts {
    /// The keys of `space`, or those of `area` alone.
    #[must_use]
    pub const fn new(space: SpaceId, area: Option<Prefix>) -> Self {
        Self { space, area }
    }

    /// The key space.
    #[must_use]
    pub const fn space(&self) -> SpaceId {
        self.space
    }

    /// Its bytes, which a word names it by: the key space, `u32`, then the area,
    /// as [`Prefix::put`] says.
    ///
    /// # Errors
    ///
    /// When the area's prefix is too long to count.
    pub fn bytes(&self) -> io::Result<Vec<u8>> {
        let mut out = self.space.get().to_le_bytes().to_vec();
        Prefix::put(self.area.as_ref(), &mut out)?;
        Ok(out)
    }

    /// Which of the key space's keys are the space's, if it shares it.
    #[must_use]
    pub const fn area(&self) -> Option<&Prefix> {
        self.area.as_ref()
    }

    /// What has the [bytes](Whereabouts::bytes) `bytes`, if anything does.
    #[must_use]
    pub fn read(bytes: &[u8]) -> Option<Self> {
        let mut reader = Reader::new(bytes);
        let place = Self::decode(&mut reader).ok()?;
        reader.finish().ok()?;
        Some(place)
    }

    /// Reads what [`Whereabouts::bytes`] wrote off the front of `reader`.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let space = SpaceId::new(reader.read()?);
        Ok(Self::new(space, Prefix::read(reader)?))
    }
}

impl fmt::Display for Whereabouts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.space.get())?;
        let mut area = self.area.iter().map(|area| to_hex(&area.key(&[])));
        area.try_for_each(|area| write!(f, "+{area}"))
    }
}

impl FromStr for Whereabouts {
    type Err = BadWhereabouts;

    fn from_str(text: &str) -> Result<Self, BadWhereabouts> {
        let (space, area) = match text.split_once('+') {
            None => (text, None),
            Some((space, area)) => {
                let area = from_hex(area).filter(|area| !area.is_empty());
                (space, Some(Prefix::new(area.ok_or(BadWhereabouts)?)))
            }
        };
        let space = space.parse().map_err(|_| BadWhereabouts)?;
        Ok(Self::new(SpaceId::new(space), area))
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}, ", self.start.escape_ascii())?;
        match &self.end {
            End::Before(end) => write!(f, "{})", end.escape_ascii()),
            End::Unbounded => f.write_str("..)"),
        }
    }
}

/// A set of keys: the keys of some spans, none of which overlap or touch.
///
/// ```
/// use oleaph_storage::{End, Span, Spans};
///
/// let mut spans = Spans::default();
/// spans.insert(&Span::new("b", End::Before(b"d".to_vec())).expect("not empty"));
/// spans.insert(&Span::new("d", End::Before(b"f".to_vec())).expect("not empty"));
/// assert_eq!(spans.iter().count(), 1, "spans that touch are one");
/// let gone = Span::new("c", End::Before(b"e".to_vec())).expect("not empty");
/// let spans = spans.without(&Spans::from(gone));
/// assert!(spans.contains(b"b") && !spans.contains(b"c") && spans.contains(b"e"));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Spans {
    /// Each span's end, by its start.
    ends: BTreeMap<Vec<u8>, End>,
}

/// Whether `end` comes after `other`: [`End::Unbounded`] after every key.
fn ends_after(end: &End, other: &End) -> bool {
    match (end, other) {
        (End::Unbounded, End::Before(_)) => true,
        (End::Before(end), End::Before(other)) => end > other,
        (End::Before(_) | End::Unbounded, End::Unbounded) => false,
    }
}

/// Whether a span that ends at `end` reaches `key`: it holds it, or ends
/// just before it.
fn reaches(end: &End, key: &[u8]) -> bool {
    match end {
        End::Unbounded => true,
        End::Before(end) => end.as_slice() >= key,
    }
}

impl Spans {
    /// No key at all.
    pub const EMPTY: Self = Self {
        ends: BTreeMap::new(),
    };

    /// Whether it holds no key.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// Whether `key` is in one of its spans.
    #[must_use]
    pub fn contains(&self, key: &[u8]) -> bool {
        self.last_from(key)
            .is_some_and(|(_, end)| end.is_after(key))
    }

    /// Its spans, in key order.
    pub fn iter(&self) -> impl Iterator<Item = Span> + '_ {
        self.ends
            .iter()
            .filter_map(|(start, end)| Span::new(start.clone(), end.clone()))
    }

    /// The span that holds `key`, if one does.
    fn around(&self, key: &[u8]) -> Option<Span> {
        let (start, end) = self.last_from(key)?;
        Span::new(start, end.clone()).filter(|span| span.contains(key))
    }

    /// How much of `span`, from its start on, one of its spans holds, and
    /// what comes after, if anything; `None` when it does not hold the
    /// start.
    #[must_use]
    pub fn head(&self, span: &Span) -> Option<(Span, Option<Span>)> {
        let around = self.around(span.start())?;
        let cut = match around.end() {
            End::Before(end) => span.split_at(end),
            End::Unbounded => None,
        };
        Some(cut.map_or_else(|| (span.clone(), None), |(head, rest)| (head, Some(rest))))
    }

    /// How much of `span`, from its first end in `order` on, one of its spans
    /// holds; `None` when it does not hold the keys there.
    #[must_use]
    pub fn leading(&self, span: &Span, order: Order) -> Option<Span> {
        if order == Order::Ascending {
            return self.head(span).map(|(head, _rest)| head);
        }
        let before = (Bound::Unbounded, span.end().bound());
        let (start, end) = self.ends.range::<[u8], _>(before).next_back()?;
        let from = start.as_slice().max(span.start());
        let around = Span::new(start.clone(), end.clone())?;
        let holds = around.holds(Bound::Included(from), span.end().bound());
        holds.then(|| Span::new(from, span.end().clone())).flatten()
    }

    /// The last span that starts at or before `key`.
    fn last_from(&self, key: &[u8]) -> Option<(&[u8], &End)> {
        let upto = (Bound::Unbounded, Bound::Included(key));
        let (start, end) = self.ends.range::<[u8], _>(upto).next_back()?;
        Some((start, end))
    }

    /// Whether every key between `start` and `end` is in one of its spans.
    #[must_use]
    pub fn holds(&self, start: Bound<&[u8]>, end: Bound<&[u8]>) -> bool {
        let Some(asked) = Span::between(start, end) else {
            // There is no key between.
            return true;
        };
        self.around(asked.start())
            .is_some_and(|span| span.holds(start, end))
    }

    /// Its keys before `at`, and the rest, where it holds `at` and a key
    /// before it.
    #[must_use]
    pub fn split_at(&self, at: &[u8]) -> Option<(Self, Self)> {
        let left = Span::new("", End::Before(at.to_vec()))?;
        let left = self.within(&Self::from(left));
        (self.contains(at) && !left.is_empty()).then(|| (left.clone(), self.without(&left)))
    }

    /// The smallest key it holds, if it holds any.
    #[must_use]
    pub fn start(&self) -> Option<&[u8]> {
        self.ends
            .first_key_value()
            .map(|(start, _)| start.as_slice())
    }

    /// The spans that overlap or touch `span`, by start: those that start
    /// at or before its end and reach its start.
    fn meeting(&self, span: &Span) -> Vec<(Vec<u8>, End)> {
        let upto = match span.end() {
            End::Before(end) => Bound::Included(end.as_slice()),
            End::Unbounded => Bound::Unbounded,
        };
        self.ends
            .range::<[u8], _>((Bound::Unbounded, upto))
            .rev()
            .take_while(|(_, end)| reaches(end, span.start()))
            .map(|(start, end)| (start.clone(), end.clone()))
            .collect()
    }

    /// Adds the keys of `span`.
    pub fn insert(&mut self, span: &Span) {
        let mut start = span.start().to_vec();
        let mut end = span.end().clone();
        for (met, met_end) in self.meeting(span) {
            let _gone = self.ends.remove(&met);
            start = start.min(met);
            if ends_after(&met_end, &end) {
                end = met_end;
            }
        }
        let _earlier = self.ends.insert(start, end);
    }

    /// Takes the keys of `span` out.
    fn remove(&mut self, span: &Span) {
        for (met, met_end) in self.meeting(span) {
            let _gone = self.ends.remove(&met);
            if met.as_slice() < span.start() {
                let _left = self.ends.insert(met, End::Before(span.start().to_vec()));
            }
            if let End::Before(end) = span.end()
                && ends_after(&met_end, span.end())
            {
                let _right = self.ends.insert(end.clone(), met_end);
            }
        }
    }

    /// The keys it holds that `other` does not.
    #[must_use]
    pub fn without(&self, other: &Self) -> Self {
        let mut left = self.clone();
        other.iter().for_each(|span| left.remove(&span));
        left
    }

    /// The keys that both it and `other` hold.
    #[must_use]
    pub fn within(&self, other: &Self) -> Self {
        self.without(&self.without(other))
    }

    /// Appends `count u32 | span * count`, as [`Span::encode`] writes them.
    ///
    /// # Errors
    ///
    /// When `out` fails, or there are too many or a key is too long for its
    /// prefix.
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let count = u32::try_from(self.ends.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        self.iter().try_for_each(|span| span.encode(out))
    }

    /// Takes them, as [`Spans::encode`] wrote them, off the front of
    /// `reader`.
    ///
    /// # Errors
    ///
    /// When they do not decode, or two are out of order, overlap or touch.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut ends = BTreeMap::<Vec<u8>, End>::new();
        for _ in 0..reader.read::<u32>()? {
            let span = Span::decode(reader)?;
            let apart = ends
                .last_key_value()
                .is_none_or(|(_, last)| !reaches(last, span.start()));
            if !apart {
                return Err(DecodeError::Invalid);
            }
            let _none = ends.insert(span.start().to_vec(), span.end().clone());
        }
        Ok(Self { ends })
    }
}

/// The keys of one span.
impl From<&Span> for Spans {
    fn from(span: &Span) -> Self {
        let mut spans = Self::default();
        spans.insert(span);
        spans
    }
}

impl From<Span> for Spans {
    fn from(span: Span) -> Self {
        Self::from(&span)
    }
}

impl fmt::Display for Spans {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("none");
        }
        let mut first = true;
        for span in self.iter() {
            if !std::mem::take(&mut first) {
                f.write_str(" ")?;
            }
            write!(f, "{span}")?;
        }
        Ok(())
    }
}

/// The first and the last key a request touches: where it falls among
/// the keys, as a shard that might split between them sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reach<'key> {
    first: &'key [u8],
    last: Option<&'key [u8]>,
}

impl<'key> Reach<'key> {
    /// The reach of `keys`: `None` when there are none.
    pub fn of(keys: impl IntoIterator<Item = &'key [u8]>) -> Option<Self> {
        let mut keys = keys.into_iter();
        let first = keys.next()?;
        let (first, last) = keys.fold((first, first), |(least, most), key| {
            (least.min(key), most.max(key))
        });
        Some(Self {
            first,
            last: Some(last),
        })
    }

    /// The reach of every key from `first` on.
    #[must_use]
    pub const fn from(first: &'key [u8]) -> Self {
        Self { first, last: None }
    }

    /// The first key.
    #[must_use]
    pub const fn first(&self) -> &'key [u8] {
        self.first
    }

    /// The last key, or `None` when it runs past every key.
    #[must_use]
    pub const fn last(&self) -> Option<&'key [u8]> {
        self.last
    }

    /// Whether `key` lies between its first and its last.
    #[must_use]
    pub fn holds(&self, key: &[u8]) -> bool {
        self.first <= key && self.last.is_none_or(|last| key <= last)
    }

    /// Whether every key it holds comes before `key`.
    #[must_use]
    pub fn is_before(&self, key: &[u8]) -> bool {
        self.last.is_some_and(|last| last < key)
    }
}

/// How much a read may find: entries, and bytes of their keys and values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    entries: u64,
    bytes: u64,
}

impl Limit {
    /// No limit.
    pub const NONE: Self = Self {
        entries: u64::MAX,
        bytes: u64::MAX,
    };

    /// At most `most` entries.
    #[must_use]
    pub const fn entries(most: u64) -> Self {
        Self {
            entries: most,
            ..Self::NONE
        }
    }

    /// As few entries as come to `bytes` of keys and values or more.
    #[must_use]
    pub const fn bytes(bytes: u64) -> Self {
        Self::NONE.within(bytes)
    }

    /// It, and as few entries as come to `bytes` of keys and values or more.
    #[must_use]
    pub const fn within(self, bytes: u64) -> Self {
        Self { bytes, ..self }
    }

    /// How many entries it lets be found at most.
    #[must_use]
    pub const fn most(self) -> u64 {
        self.entries
    }

    /// Whether nothing more may be found.
    #[must_use]
    pub const fn is_reached(self) -> bool {
        self.entries == 0 || self.bytes == 0
    }

    /// What is left of it once `key` is found to hold `value`.
    #[must_use]
    pub fn after(self, key: &[u8], value: &[u8]) -> Self {
        // Without a limit, there is none later.
        let less = |left: u64, taken: u64| match left {
            u64::MAX => left,
            _ => left.saturating_sub(taken),
        };
        let length = key.len().saturating_add(value.len());
        Self {
            entries: less(self.entries, 1),
            bytes: less(self.bytes, u64::try_from(length).unwrap_or(u64::MAX)),
        }
    }
}

/// Which entries of a span a read asks for: the first of them in an order, up
/// to a limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    span: Span,
    order: Order,
    limit: Limit,
}

impl Window {
    /// The first entries of `span` in `order`, up to `limit`.
    #[must_use]
    pub const fn new(span: Span, order: Order, limit: Limit) -> Self {
        Self { span, order, limit }
    }

    /// The span whose entries it asks for.
    #[must_use]
    pub const fn span(&self) -> &Span {
        &self.span
    }

    /// The order it asks for them in.
    #[must_use]
    pub const fn order(&self) -> Order {
        self.order
    }

    /// How much it asks for.
    #[must_use]
    pub const fn limit(&self) -> Limit {
        self.limit
    }

    /// How many of `entries`, which start as its own do, are all it asks for:
    /// `None` when there may be more.
    pub fn full<K: AsRef<[u8]>, V: AsRef<[u8]>>(&self, entries: &[(K, V)]) -> Option<usize> {
        let lefts = entries.iter().scan(self.limit, |left, (key, value)| {
            *left = left.after(key.as_ref(), value.as_ref());
            Some(*left)
        });
        std::iter::once(self.limit)
            .chain(lefts)
            .position(Limit::is_reached)
    }

    /// The part of its span whose every entry is among `entries`, which are
    /// what it found: all of it, unless there may be more. `None` when it
    /// lets nothing be found.
    #[must_use]
    pub fn covered<K: AsRef<[u8]>, V: AsRef<[u8]>>(&self, entries: &[(K, V)]) -> Option<Span> {
        if self.full(entries).is_none() {
            return Some(self.span.clone());
        }
        entries.last().map(|(key, _)| self.up_to(key.as_ref()))
    }

    /// The part of its span up to `key`, itself included, in its order: the
    /// whole span when `key` is not in it.
    #[must_use]
    pub fn up_to(&self, key: &[u8]) -> Span {
        let cut = match self.order {
            Order::Ascending => Span::new(self.span.start(), End::Before(after(key))),
            Order::Descending => Span::new(key, self.span.end().clone()),
        };
        cut.filter(|_| self.span.contains(key))
            .unwrap_or_else(|| self.span.clone())
    }

    /// The part of its span past `key` in its order, if there is any: `None`
    /// too when `key` is not in it.
    #[must_use]
    pub fn past(&self, key: &[u8]) -> Option<Span> {
        if !self.span.contains(key) {
            return None;
        }
        match self.order {
            Order::Ascending => Span::new(after(key), self.span.end().clone()),
            Order::Descending => Span::new(self.span.start(), End::Before(key.to_vec())),
        }
    }

    /// Writes its span, its order, and its limit: of entries, `u64`, and of
    /// bytes, `u64`.
    ///
    /// # Errors
    ///
    /// As [`Span::encode`].
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        self.span.encode(out)?;
        self.order.encode(out);
        out.extend_from_slice(&self.limit.entries.to_le_bytes());
        out.extend_from_slice(&self.limit.bytes.to_le_bytes());
        Ok(())
    }

    /// Reads what [`Window::encode`] wrote.
    ///
    /// # Errors
    ///
    /// As [`Span::decode`] and [`Order::decode`].
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let span = Span::decode(reader)?;
        let order = Order::decode(reader)?;
        let limit = Limit {
            entries: reader.read()?,
            bytes: reader.read()?,
        };
        Ok(Self::new(span, order, limit))
    }
}

/// Every entry of the span, in key order.
impl From<Span> for Window {
    fn from(span: Span) -> Self {
        Self::new(span, Order::Ascending, Limit::NONE)
    }
}

/// The first key after `key`.
fn after(key: &[u8]) -> Vec<u8> {
    [key, &[0]].concat()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_reach_runs_from_the_least_key_to_the_greatest() {
        let reach = super::Reach::of([b"m".as_slice(), b"b", b"x", b"c"]).unwrap();
        assert_eq!(
            (reach.first(), reach.last()),
            (b"b".as_slice(), Some(b"x".as_slice()))
        );
        let one = super::Reach::of([b"k".as_slice()]).unwrap();
        assert_eq!(
            (one.first(), one.last()),
            (b"k".as_slice(), Some(b"k".as_slice()))
        );
        assert_eq!(super::Reach::of(std::iter::empty::<&[u8]>()), None);
    }

    #[test]
    fn an_endless_reach_holds_every_key_from_its_first() {
        let reach = super::Reach::from(b"k");
        assert_eq!(reach.last(), None);
        assert!(reach.holds(b"k") && reach.holds(&[0xFF; 9]));
        assert!(!reach.holds(b"j") && !reach.is_before(&[0xFF; 9]));
        let bounded = super::Reach::of([b"c".as_slice(), b"e"]).unwrap();
        assert!(bounded.holds(b"d") && !bounded.holds(b"f"));
        assert!(bounded.is_before(b"f") && !bounded.is_before(b"e"));
    }

    #[test]
    fn the_keys_of_a_prefix_end_where_it_cannot_be_raised_further() {
        use super::End;
        assert_eq!(End::past_prefix(b"ab"), End::Before(b"ac".to_vec()));
        assert_eq!(
            End::past_prefix(&[b'a', 0xFF, 0xFF]),
            End::Before(b"b".to_vec())
        );
        assert_eq!(End::past_prefix(&[0xFF, 0xFF]), End::Unbounded);
        assert_eq!(End::past_prefix(b""), End::Unbounded);
        assert!(matches!(End::Unbounded.bound(), Unbounded));
        assert_eq!(
            End::Before(b"k".to_vec()).bound(),
            Excluded(b"k".as_slice())
        );
    }

    #[test]
    fn a_command_reaches_the_keys_it_writes() {
        let batch = crate::WriteBatch::new()
            .put("m", "1")
            .delete("c")
            .put("x", "2");
        let command = crate::Command::Kv(batch);
        let reach = command.reach().unwrap();
        assert_eq!(
            (reach.first(), reach.last()),
            (b"c".as_slice(), Some(b"x".as_slice()))
        );
    }

    use std::ops::Bound::{self, Excluded, Included, Unbounded};

    use proptest::prelude::*;

    use super::{End, SpaceId, Span};
    use crate::command::txn::KeyRange;
    use oleaph_codec::{DecodeError, Reader};

    fn span(start: &[u8], end: Option<&[u8]>) -> Span {
        let end = end.map_or(End::Unbounded, |end| End::Before(end.to_vec()));
        Span::new(start, end).unwrap()
    }

    fn key() -> impl Strategy<Value = Vec<u8>> {
        proptest::collection::vec(0_u8..3, 0..3)
    }

    fn bound() -> impl Strategy<Value = Bound<Vec<u8>>> {
        prop_oneof![
            Just(Unbounded),
            key().prop_map(Included),
            key().prop_map(Excluded),
        ]
    }

    fn spans() -> impl Strategy<Value = Span> {
        (key(), proptest::option::of(key())).prop_filter_map("empty", |(start, end)| {
            Span::new(start, end.map_or(End::Unbounded, End::Before))
        })
    }

    fn borrowed(bound: &Bound<Vec<u8>>) -> Bound<&[u8]> {
        bound.as_ref().map(Vec::as_slice)
    }

    /// Every key `holds` and `clip` are judged on: all short keys over a
    /// small alphabet, so each one sits next to its neighbours.
    fn every_key() -> Vec<Vec<u8>> {
        let mut keys = vec![Vec::new()];
        let mut longest = vec![Vec::new()];
        for _ in 0..3 {
            longest = longest
                .iter()
                .flat_map(|prefix| (0..3).map(move |byte| [prefix.as_slice(), &[byte]].concat()))
                .collect();
            keys.extend(longest.iter().cloned());
        }
        keys
    }

    #[test]
    fn space_ids_show_and_wrap() {
        assert_eq!(SpaceId::new(4).to_string(), "sp4", "display");
        assert_eq!(SpaceId::DEFAULT.get(), 0, "the default space");
        assert_eq!(SpaceId::new(5).get(), 5, "raw");
    }

    #[test]
    fn private_ids_are_none_of_a_registry_s() {
        let private = |nth| SpaceId::private(nth).map(SpaceId::get);
        assert_eq!(private(0), Some(u32::MAX));
        assert_eq!(private(1), Some(u32::MAX - 1));
        assert_eq!(private((1 << 31) - 1), Some(1 << 31));
        assert_eq!(private(1 << 31), None);
        assert!(SpaceId::new(1 << 31).is_private());
        assert!(!SpaceId::new((1 << 31) - 1).is_private());
    }

    #[test]
    fn empty_spans_do_not_exist() {
        assert_eq!(Span::new("b", End::Before(b"b".to_vec())), None, "empty");
        assert_eq!(Span::new("c", End::Before(b"b".to_vec())), None, "reversed");
        assert!(Span::new("", End::Unbounded).is_some(), "full");
        assert_eq!(Span::FULL, span(b"", None), "the full span");
    }

    #[test]
    fn splits_need_a_key_strictly_inside() {
        let span = span(b"b", Some(b"m"));
        assert_eq!(span.split_at(b"b"), None, "at the start");
        assert_eq!(span.split_at(b"m"), None, "at the end");
        assert_eq!(span.split_at(b"a"), None, "before");
        let (left, right) = span.split_at(b"c").unwrap();
        assert_eq!(left.to_string(), "[b, c)", "left");
        assert_eq!(right.to_string(), "[c, m)", "right");
        assert_eq!(Span::FULL.to_string(), "[, ..)", "unbounded");
    }

    #[test]
    fn an_excluded_start_holds_from_its_successor() {
        let span = span(b"a\0", None);
        assert!(span.holds(Excluded(b"a"), Unbounded), "successor");
        assert!(!span.holds(Excluded(b"\0"), Unbounded), "before");
        assert!(!span.holds(Unbounded, Unbounded), "unbounded");
        assert!(Span::FULL.holds(Unbounded, Unbounded), "full");
    }

    #[test]
    fn a_range_ending_at_the_end_is_held_only_when_it_excludes_it() {
        let span = span(b"b", Some(b"m"));
        assert!(span.holds(Included(b"b"), Excluded(b"m")), "up to the end");
        assert!(
            !span.holds(Included(b"b"), Included(b"m")),
            "the end itself"
        );
        assert!(span.holds(Included(b"b"), Included(b"l")), "before the end");
        assert!(!span.holds(Included(b"b"), Unbounded), "past the end");
    }

    #[test]
    fn clipping_at_the_end_excludes_it() {
        let span = span(b"b", Some(b"m"));
        assert_eq!(
            span.clip(Included(b"b"), Included(b"m")),
            (Included(&b"b"[..]), Excluded(&b"m"[..])),
            "the end itself"
        );
        assert_eq!(
            span.clip(Included(b"b"), Included(b"l")),
            (Included(&b"b"[..]), Included(&b"l"[..])),
            "before the end"
        );
        assert_eq!(
            span.clip(Included(b"b"), Excluded(b"m")),
            (Included(&b"b"[..]), Excluded(&b"m"[..])),
            "up to the end"
        );
    }

    #[test]
    fn bad_encodings_are_rejected() {
        let mut out = Vec::new();
        span(b"a", Some(b"b")).encode(&mut out).unwrap();
        let mut bad = out.clone();
        bad[5] = 7;
        assert_eq!(
            Span::decode(&mut Reader::new(&bad)),
            Err(DecodeError::Tag(7)),
            "tag"
        );
        let mut empty = Vec::new();
        Span {
            start: b"b".to_vec(),
            end: End::Before(b"a".to_vec()),
        }
        .encode(&mut empty)
        .unwrap();
        assert_eq!(
            Span::decode(&mut Reader::new(&empty)),
            Err(DecodeError::Invalid),
            "empty"
        );
    }

    proptest! {
        #[test]
        fn clipping_keeps_the_keys_inside(span in spans(), start in bound(), end in bound()) {
            let range = KeyRange::new(borrowed(&start), borrowed(&end));
            let (from, to) = span.clip(borrowed(&start), borrowed(&end));
            prop_assert!(span.holds(from, to), "clipped ranges are held");
            let clipped = KeyRange::new(from, to);
            for key in every_key() {
                prop_assert_eq!(
                    clipped.contains(&key),
                    range.contains(&key) && span.contains(&key),
                    "key {:?}", key
                );
            }
        }

        #[test]
        fn a_range_is_held_when_no_key_escapes(
            span in spans(),
            start in bound(),
            end in bound(),
        ) {
            // The first key of the range, the neighbours of its bounds and
            // the span's own bounds are enough to find a key that escapes.
            let first = match &start {
                Unbounded => Vec::new(),
                Included(key) => key.clone(),
                Excluded(key) => [key.as_slice(), &[0]].concat(),
            };
            let range = KeyRange::new(borrowed(&start), borrowed(&end));
            let mut keys = every_key();
            keys.push(first.clone());
            keys.push(span.start().to_vec());
            if let End::Before(limit) = span.end() {
                keys.push(limit.clone());
            }
            let held = span.holds(borrowed(&start), borrowed(&end));
            let escapes = keys.iter().any(|key| range.contains(key) && !span.contains(key));
            if range.contains(&first) {
                prop_assert_eq!(held, !escapes, "exact for a range with keys");
            } else {
                prop_assert!(!escapes, "an empty range has no keys");
            }
        }

        #[test]
        fn splits_partition_the_span(span in spans(), at in key(), probe in key()) {
            if let Some((left, right)) = span.split_at(&at) {
                prop_assert_eq!(
                    span.contains(&probe),
                    left.contains(&probe) || right.contains(&probe),
                    "covered"
                );
                prop_assert!(!(left.contains(&probe) && right.contains(&probe)), "disjoint");
                prop_assert!(right.contains(&at) && !left.contains(&at), "at goes right");
            }
        }

        #[test]
        fn spans_roundtrip(span in spans()) {
            let mut out = Vec::new();
            span.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Span::decode(&mut reader), Ok(span));
            prop_assert!(reader.finish().is_ok(), "nothing left");
        }
    }
}

#[cfg(test)]
mod sets {
    use std::collections::BTreeSet;
    use std::ops::Bound;

    use oleaph_codec::{DecodeError, Reader};
    use proptest::prelude::*;

    use super::{End, Span, Spans};

    fn key() -> impl Strategy<Value = Vec<u8>> {
        proptest::collection::vec(0_u8..3, 0..3)
    }

    fn spans() -> impl Strategy<Value = Span> {
        (key(), proptest::option::of(key())).prop_filter_map("empty", |(start, end)| {
            Span::new(start, end.map_or(End::Unbounded, End::Before))
        })
    }

    /// Every short key over a small alphabet: each sits next to its
    /// neighbours, so a set of them tells sets of spans apart.
    fn every_key() -> Vec<Vec<u8>> {
        let mut keys = vec![Vec::new()];
        let mut longest = vec![Vec::new()];
        for _ in 0..3 {
            longest = longest
                .iter()
                .flat_map(|prefix| (0..3).map(move |byte| [prefix.as_slice(), &[byte]].concat()))
                .collect();
            keys.extend(longest.iter().cloned());
        }
        keys
    }

    fn held(spans: &Spans) -> BTreeSet<Vec<u8>> {
        every_key()
            .into_iter()
            .filter(|key| spans.contains(key))
            .collect()
    }

    fn keys_of(span: &Span) -> BTreeSet<Vec<u8>> {
        every_key()
            .into_iter()
            .filter(|key| span.contains(key))
            .collect()
    }

    proptest! {
        /// Inserting and removing spans holds the keys a set of keys does,
        /// and the spans never overlap or touch.
        #[test]
        fn spans_hold_what_a_set_of_keys_does(
            changes in proptest::collection::vec((any::<bool>(), spans()), 0..12),
        ) {
            let mut spans = Spans::default();
            let mut model = BTreeSet::new();
            for (insert, span) in changes {
                if insert {
                    spans.insert(&span);
                    model.extend(keys_of(&span));
                } else {
                    spans.remove(&span);
                    model.retain(|key| !span.contains(key));
                }
                prop_assert_eq!(held(&spans), model.clone(), "keys");
                let listed: Vec<Span> = spans.iter().collect();
                // Empty spans would hide from the keys and from the list.
                let rebuilt = listed.iter().fold(Spans::default(), |mut gathered, each| {
                    gathered.insert(each);
                    gathered
                });
                prop_assert_eq!(&rebuilt, &spans, "only its spans");
                for pair in listed.windows(2) {
                    let (one, next) = (&pair[0], &pair[1]);
                    let End::Before(end) = one.end() else {
                        panic!("only the last span is unbounded");
                    };
                    prop_assert!(end.as_slice() < next.start(), "apart: {spans}");
                }
                let first = listed.first().map(Span::start);
                prop_assert_eq!(spans.start(), first, "the first key");
            }
        }

        /// `without` and `within` are the differences and intersections
        /// of the keys.
        #[test]
        fn differences_and_intersections_are_of_keys(
            one in proptest::collection::vec(spans(), 0..4),
            other in proptest::collection::vec(spans(), 0..4),
            clip in spans(),
        ) {
            let gather = |list: &[Span]| {
                let mut spans = Spans::default();
                for each in list {
                    spans.insert(each);
                }
                spans
            };
            let (one, other) = (gather(&one), gather(&other));
            let difference: BTreeSet<_> = held(&one).difference(&held(&other)).cloned().collect();
            prop_assert_eq!(held(&one.without(&other)), difference, "without");
            let intersection: BTreeSet<_> = held(&one).intersection(&keys_of(&clip)).cloned().collect();
            prop_assert_eq!(held(&one.within(&Spans::from(clip))), intersection, "within");
        }
    }

    fn gathered() -> impl Strategy<Value = Spans> {
        proptest::collection::vec(spans(), 0..4).prop_map(|list| {
            let mut gathered = Spans::default();
            for each in &list {
                gathered.insert(each);
            }
            gathered
        })
    }

    fn bound() -> impl Strategy<Value = Bound<Vec<u8>>> {
        prop_oneof![
            Just(Bound::Unbounded),
            key().prop_map(Bound::Included),
            key().prop_map(Bound::Excluded),
        ]
    }

    fn borrowed(bound: &Bound<Vec<u8>>) -> Bound<&[u8]> {
        bound.as_ref().map(Vec::as_slice)
    }

    proptest! {
        #[test]
        fn they_split_as_their_keys_do(spans in gathered(), at in key()) {
            let keys = held(&spans);
            let (before, after): (BTreeSet<_>, _) = keys.into_iter().partition(|key| *key < at);
            let splits = after.contains(&at) && !before.is_empty();
            let halves = spans.split_at(&at).map(|(left, right)| (held(&left), held(&right)));
            prop_assert_eq!(halves, splits.then_some((before, after)));
        }

        /// `head` is what one span holds from the start of another on, and
        /// the rest of it.
        #[test]
        fn the_head_of_a_span_is_held_whole(spans in gathered(), asked in spans()) {
            let around = spans.around(asked.start());
            prop_assert_eq!(around.is_some(), spans.contains(asked.start()), "around");
            let Some((head, rest)) = spans.head(&asked) else {
                prop_assert!(around.is_none(), "it holds the start");
                return Ok(());
            };
            prop_assert!(Spans::from(&head).without(&spans).is_empty(), "held");
            prop_assert_eq!(head.start(), asked.start(), "from the start");
            let mut whole = Spans::from(&head);
            if let Some(rest) = rest {
                prop_assert!(!spans.contains(rest.start()), "as far as it holds");
                whole.insert(&rest);
            }
            prop_assert_eq!(whole, Spans::from(&asked), "all of it");
        }

        /// `holds` holds bounds as one of them does.
        #[test]
        fn bounds_are_held_by_one_of_them(spans in gathered(), start in bound(), end in bound()) {
            let (start, end) = (borrowed(&start), borrowed(&end));
            let none = Span::between(start, end).is_none();
            let one = none || spans.iter().any(|span| span.holds(start, end));
            prop_assert_eq!(spans.holds(start, end), one, "one of them");
        }

        #[test]
        fn they_roundtrip(spans in gathered()) {
            let mut out = Vec::new();
            spans.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            prop_assert_eq!(Spans::decode(&mut reader), Ok(spans));
            prop_assert!(reader.finish().is_ok(), "nothing left");
        }
    }

    #[test]
    fn spans_that_touch_or_come_out_of_order_do_not_decode() {
        let span = |start: &str, end: &str| Span::new(start, End::Before(end.into())).unwrap();
        for pair in [
            [span("a", "b"), span("b", "c")],
            [span("c", "d"), span("a", "b")],
            [span("a", "c"), span("b", "d")],
        ] {
            let mut out = 2_u32.to_le_bytes().to_vec();
            for each in &pair {
                each.encode(&mut out).unwrap();
            }
            let decoded = Spans::decode(&mut Reader::new(&out));
            assert_eq!(decoded, Err(DecodeError::Invalid), "{pair:?}");
        }
    }

    #[test]
    fn spans_show_as_their_spans() {
        let mut spans = Spans::default();
        assert_eq!(spans.to_string(), "none", "empty");
        spans.insert(&Span::new("a", End::Before(b"b".to_vec())).unwrap());
        spans.insert(&Span::new("c", End::Unbounded).unwrap());
        assert_eq!(spans.to_string(), "[a, b) [c, ..)", "two");
        assert_eq!(Spans::from(Span::FULL).to_string(), "[, ..)", "every key");
        assert!(Spans::from(&Span::FULL).contains(b"anything"), "of");
    }
}

#[cfg(test)]
mod window_tests {
    use oleaph_codec::{Order, Reader};

    use super::{End, Limit, Span, Window};

    fn span(start: &str, end: &str) -> Span {
        Span::new(start, End::Before(end.into())).unwrap()
    }

    #[test]
    fn a_limit_counts_down_and_no_limit_stays_none() {
        assert_eq!(Limit::NONE.after(b"key", b"value"), Limit::NONE);
        let left = Limit::entries(3).within(9).after(b"key", b"value");
        assert_eq!(left, Limit::entries(2).within(1));
    }

    #[test]
    fn a_window_is_cut_at_a_key_in_its_order() {
        let window = |order| Window::new(span("b", "f"), order, Limit::entries(2));
        let up_to = |order, key: &[u8]| window(order).up_to(key);
        let past = |order, key: &[u8]| window(order).past(key);
        assert_eq!(up_to(Order::Ascending, b"d"), span("b", "d\0"));
        assert_eq!(past(Order::Ascending, b"d"), Some(span("d\0", "f")));
        assert_eq!(up_to(Order::Descending, b"d"), span("d", "f"));
        assert_eq!(past(Order::Descending, b"d"), Some(span("b", "d")));
        assert_eq!(past(Order::Descending, b"b"), None, "its last key");
        for order in [Order::Ascending, Order::Descending] {
            for key in [&b"a"[..], b"f"] {
                assert_eq!(up_to(order, key), span("b", "f"));
                assert_eq!(past(order, key), None);
            }
        }
        let open = Window::new(Span::FULL, Order::Descending, Limit::NONE);
        assert_eq!(open.up_to(b"x"), Span::new("x", End::Unbounded).unwrap());
    }

    #[test]
    fn a_span_goes_on_beyond_its_first_piece() {
        let whole = span("b", "f");
        let beyond = |order, piece: Span| piece.beyond(&whole, order);
        assert_eq!(
            beyond(Order::Ascending, span("b", "d")),
            Some(span("d", "f"))
        );
        assert_eq!(
            beyond(Order::Descending, span("d", "f")),
            Some(span("b", "d"))
        );
        for order in [Order::Ascending, Order::Descending] {
            assert_eq!(beyond(order, whole.clone()), None, "all of it");
        }
        let open = Span::FULL.beyond(&Span::FULL, Order::Ascending);
        assert_eq!(open, None, "without an end");
    }

    #[test]
    fn a_window_is_full_with_as_much_as_it_asks_for() {
        let full = |limit, found: &[(&str, &str)]| {
            Window::new(Span::FULL, Order::Ascending, limit).full(found)
        };
        let found = [("a", "1"), ("b", "23"), ("c", "4")];
        assert_eq!(full(Limit::NONE, &found), None);
        assert_eq!(full(Limit::entries(0), &[]), Some(0));
        assert_eq!(full(Limit::entries(2), &found), Some(2));
        assert_eq!(full(Limit::entries(3), &found), Some(3));
        assert_eq!(full(Limit::entries(4), &found), None);
        assert_eq!(full(Limit::bytes(2), &found), Some(1));
        assert_eq!(full(Limit::bytes(3), &found), Some(2), "past the limit");
        assert_eq!(full(Limit::bytes(7), &found), Some(3));
        assert_eq!(full(Limit::bytes(8), &found), None);
    }

    #[test]
    fn a_window_that_is_full_covers_no_more_than_it_found() {
        let found = [("d", "1"), ("c", "2")];
        for (most, covered) in [(1, ("d", "f")), (2, ("c", "f")), (3, ("b", "f"))] {
            let limit = Limit::entries(most);
            let window = Window::new(span("b", "f"), Order::Descending, limit);
            let held = found.get(..found.len().min(most.try_into().unwrap()));
            let (start, end) = covered;
            assert_eq!(
                window.covered(held.unwrap()),
                Some(span(start, end)),
                "{most}"
            );
            assert_eq!(limit.most(), most);
        }
        let none = Window::new(span("b", "f"), Order::Ascending, Limit::entries(0));
        assert_eq!(none.covered::<&str, &str>(&[]), None);
    }

    #[test]
    fn a_window_reads_back_as_it_was_written() {
        for limit in [Limit::NONE, Limit::entries(7), Limit::bytes(9)] {
            let window = Window::new(span("b", "f"), Order::Descending, limit);
            let mut out = Vec::new();
            window.encode(&mut out).unwrap();
            let mut reader = Reader::new(&out);
            assert_eq!(Window::decode(&mut reader), Ok(window));
            reader.finish().unwrap();
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::Span;
    use oleaph_codec::Reader;

    /// Decoding a span never panics, and a decoded span encodes back to
    /// exactly the bytes it was read from.
    #[kani::proof]
    #[kani::unwind(12)]
    fn spans_decode_totally_and_roundtrip() {
        let buf: [u8; 11] = kani::any();
        let len: usize = kani::any_where(|len| *len <= buf.len());
        let mut reader = Reader::new(&buf[..len]);
        if let Ok(decoded) = Span::decode(&mut reader) {
            let read = len - reader.rest().len();
            let mut out = Vec::new();
            assert!(decoded.encode(&mut out).is_ok(), "small keys");
            assert_eq!(out.as_slice(), &buf[..read], "roundtrip");
        }
    }
}
