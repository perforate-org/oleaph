//! Where a key is: the namespace it is a key of, and the spans, the
//! half-open ranges of keys, that shards hold.

use std::fmt;
use std::io::{self, Write};
use std::ops::Bound;

use oleaph_codec::{DecodeError, Reader, put_bytes};
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

/// Names a namespace: a key space of its own, split into shards of its
/// own, whose consensus is chosen when it is made. The same key in two
/// namespaces is two keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NamespaceId(u32);

impl NamespaceId {
    /// The namespace a cluster is founded with: every key a client names
    /// without a namespace.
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
}

impl fmt::Display for NamespaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ns{}", self.0)
    }
}

const END_UNBOUNDED: u8 = 0;
const END_BEFORE: u8 = 1;

verus! {

/// Whether `a` comes before `b` in the order of keys, in proofs: byte by
/// byte, and a key before every longer key it starts.
pub open spec fn precedes(a: Seq<u8>, b: Seq<u8>) -> bool
    decreases a.len(),
{
    if a.len() == 0 {
        b.len() > 0
    } else if b.len() == 0 {
        false
    } else if a[0] != b[0] {
        a[0] < b[0]
    } else {
        precedes(a.drop_first(), b.drop_first())
    }
}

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

/// Whether `key` is between `start` and `end`, in proofs.
pub open spec fn between(start: Bound<&[u8]>, end: Bound<&[u8]>, key: Seq<u8>) -> bool {
    (match start {
        Bound::Unbounded => true,
        Bound::Included(from) => !precedes(key, from@),
        Bound::Excluded(from) => precedes(from@, key),
    }) && (match end {
        Bound::Unbounded => true,
        Bound::Included(to) => !precedes(to@, key),
        Bound::Excluded(to) => precedes(key, to@),
    })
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

    /// The keys in both this span and `other`, if there may be any.
    #[must_use]
    #[verifier::external]
    pub fn and(&self, other: &Self) -> Option<Self> {
        let end = match (&self.end, &other.end) {
            (End::Before(one), End::Before(another)) => End::Before(one.min(another).clone()),
            (End::Unbounded, end) | (end, End::Unbounded) => end.clone(),
        };
        Self::new(self.start().max(other.start()), end)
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

/// Whether `a` comes before `b` in the order of keys. Trusted: it is the
/// order of byte slices, which Verus has no specification of.
#[verifier::external_body]
fn before(a: &[u8], b: &[u8]) -> (earlier: bool)
    ensures
        earlier == precedes(a@, b@),
{
    a < b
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

/// No key comes before itself, and of two keys one comes first unless
/// they are the same.
proof fn order_is_total(a: Seq<u8>, b: Seq<u8>)
    ensures
        a == b || precedes(a, b) || precedes(b, a),
        !precedes(a, a),
    decreases a.len(),
{
    if a.len() > 0 && b.len() > 0 && a[0] == b[0] {
        order_is_total(a.drop_first(), b.drop_first());
        if a.drop_first() == b.drop_first() {
            assert(a == seq![a[0]] + a.drop_first());
            assert(b == seq![b[0]] + b.drop_first());
        }
    }
    if a.len() > 0 {
        order_is_total(a.drop_first(), a.drop_first());
    }
}

/// Two keys never come before each other.
proof fn order_is_strict(a: Seq<u8>, b: Seq<u8>)
    ensures
        !(precedes(a, b) && precedes(b, a)),
    decreases a.len(),
{
    if a.len() > 0 && b.len() > 0 && a[0] == b[0] {
        order_is_strict(a.drop_first(), b.drop_first());
    }
}

/// The order of keys is transitive.
proof fn order_is_transitive(a: Seq<u8>, b: Seq<u8>, c: Seq<u8>)
    ensures
        precedes(a, b) && precedes(b, c) ==> precedes(a, c),
        !precedes(b, a) && !precedes(c, b) ==> !precedes(c, a),
    decreases a.len() + b.len() + c.len(),
{
    if a.len() > 0 && b.len() > 0 && c.len() > 0 {
        order_is_transitive(a.drop_first(), b.drop_first(), c.drop_first());
    }
    order_is_total(a, b);
    order_is_total(b, c);
    order_is_total(a, c);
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

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}, ", self.start.escape_ascii())?;
        match &self.end {
            End::Before(end) => write!(f, "{})", end.escape_ascii()),
            End::Unbounded => f.write_str("..)"),
        }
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

    use super::{End, NamespaceId, Span};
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
    fn namespace_ids_show_and_wrap() {
        assert_eq!(NamespaceId::new(4).to_string(), "ns4", "display");
        assert_eq!(NamespaceId::DEFAULT.get(), 0, "the default namespace");
        assert_eq!(NamespaceId::new(5).get(), 5, "raw");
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
