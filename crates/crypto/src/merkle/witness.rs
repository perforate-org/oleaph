//! Witnesses: a tree cut down to what a range of keys needs, and how one
//! who trusts the root checks it.

use std::cmp::Ordering;
use std::fmt;
use std::io::{self, Write};
use std::ops::Bound;

use oleaph_codec::order::before;
#[cfg(verus_keep_ghost)]
use oleaph_codec::order::{
    between, order_is_strict, order_is_total, order_is_transitive, precedes,
};
use oleaph_codec::{DecodeError, Reader, put_bytes};
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

use crate::merkle::bits::{Position, Side, against};
#[cfg(verus_keep_ghost)]
use crate::merkle::bits::{agree, bit_of, hangs};
#[cfg(verus_keep_ghost)]
use crate::merkle::hash::digests_have_32_bytes;
use crate::merkle::hash::{Digest, empty, fork, leaf};
#[cfg(verus_keep_ghost)]
use crate::merkle::model::{
    Entry, Mark, Plant, Range, a_branch_writes_both, a_cut_shows_the_range,
    a_tree_is_written_with_its_entries, clear, inside, leaves, nothing_inside,
    one_hash_is_one_tree, piled, piling_writes_first,
};

verus! {

/// One node of a witness, as it is written: a node's own parts, with its
/// children after it, the left first.
#[derive(Debug, Clone, PartialEq, Eq)]
#[verifier::external_derive]
pub(crate) enum Item {
    /// The tree holds nothing; the whole witness.
    Empty,
    /// A subtree cut off, named by its hash.
    Pruned(Digest),
    /// A key and its digest.
    Leaf(Vec<u8>, Digest),
    /// A branch at a bit; its two subtrees follow.
    Fork(Position),
}

impl Item {
    const EMPTY: u8 = 0;
    const PRUNED: u8 = 1;
    const LEAF: u8 = 2;
    const FORK: u8 = 3;

    /// It as proofs see it.
    pub(crate) open spec fn mark(self) -> Mark {
        match self {
            Item::Empty => Mark::Empty,
            Item::Pruned(hash) => Mark::Cut(hash@),
            Item::Leaf(key, digest) => Mark::Leaf(key@, digest@),
            Item::Fork(at) => Mark::Fork(at.group(), at.place()),
        }
    }

    /// The key and digest of a leaf in `span`.
    fn shown_in(&self, span: &Span<'_>) -> (shown: Option<(&[u8], Digest)>)
        ensures
            match self.mark() {
                Mark::Leaf(key, digest) => match shown {
                    Some(entry) => entry.0@ == key && entry.1@ == digest && inside(span.range())((key, digest)),
                    None => !inside(span.range())((key, digest)),
                },
                _ => shown is None,
            },
    {
        match self {
            Self::Leaf(key, digest) if span.contains(key.as_slice()) => Some((key.as_slice(), *digest)),
            Self::Leaf(..) | Self::Empty | Self::Pruned(_) | Self::Fork(_) => None,
        }
    }
}

/// A tree cut down to what shows the keys it holds in a range: see
/// [`Tree::witness`](crate::merkle::Tree::witness) and [`Witness::verify`].
#[derive(Clone, PartialEq, Eq)]
#[verifier::external_derive]
pub struct Witness {
    items: Vec<Item>,
}

/// Why a witness does not show what was asked of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[verifier::external_derive]
#[non_exhaustive]
pub enum Invalid {
    /// Its nodes do not make one tree.
    Shape,
    /// It names another root than the one trusted.
    Root,
    /// A subtree it cut off may hold keys in the range.
    Hidden,
}

/// A node of a witness as checking it goes, bottom up: its hash, and a
/// key under it unless it was cut off.
struct Checked<'w> {
    hash: Digest,
    known: Option<&'w [u8]>,
}

impl Checked<'_> {
    /// Whether it stands for `plant`, which hides nothing of `span` if
    /// that has room, in proofs.
    spec fn stands_for(&self, plant: Plant, span: Span<'_>) -> bool {
        &&& self.hash@ == plant.hash()
        &&& plant.is_sound()
        &&& span.has_room() ==> plant.hides_nothing(span.range())
        &&& match self.known {
            None => plant is Cut,
            Some(known) => !(plant is Cut) && plant.holds(known@),
        }
    }
}

/// `found` as proofs see it.
spec fn entries_of(found: Seq<(&[u8], Digest)>) -> Seq<Entry> {
    found.map_values(|entry: (&[u8], Digest)| (entry.0@, entry.1@))
}

impl Witness {
    pub(crate) const fn new(items: Vec<Item>) -> Self {
        Self { items }
    }

    /// Its nodes, in proofs.
    spec fn marks(&self) -> Seq<Mark> {
        self.items@.map_values(|item: Item| item.mark())
    }

    /// Whether `found` is what the tree whose root is `root` holds in
    /// `range`, in proofs: for every tree of that root, grown as
    /// [`Tree`](crate::merkle::Tree) grows one, unless this witness and
    /// that tree hold a collision in BLAKE3.
    pub closed spec fn shows(
        &self,
        root: Digest,
        range: (Bound<&[u8]>, Bound<&[u8]>),
        found: Seq<(&[u8], Digest)>,
    ) -> bool {
        exists|cut: Plant| #[trigger] cut.written() == self.marks()
            && forall|whole: Plant| #[trigger] whole.grows() && whole.is_sound() && whole.hash() == root@
                ==> entries_of(found) == whole.entries().filter(inside(range)) || cut.collides(whole)
    }

    /// Checks that this is a witness for `range` of the tree whose root
    /// is `root`, and gives every key that tree holds in `range`, in
    /// order, with its digest.
    ///
    /// Verus proves that it does, for every witness, root and range: one
    /// that checks out and shows anything else than a tree of that root
    /// holds a collision in BLAKE3 with it (`verus/README.md`).
    ///
    /// # Errors
    ///
    /// [`Invalid`] when the witness is not of a tree with that root, or
    /// does not show all of `range`.
    pub fn verify(
        &self,
        root: Digest,
        range: (Bound<&[u8]>, Bound<&[u8]>),
    ) -> (shown: Result<Vec<(&[u8], Digest)>, Invalid>)
        ensures
            shown matches Ok(found) ==> self.shows(root, range, found@),
    {
        let span = Span::new(range);
        if self.is_of_nothing() {
            if !empty().is(root) {
                return Err(Invalid::Root);
            }
            let found: Vec<(&[u8], Digest)> = Vec::new();
            proof {
                let cut = Plant::Empty;
                assert(cut.written() =~= self.marks());
                assert forall|whole: Plant| #[trigger] whole.grows() && whole.is_sound() && whole.hash() == root@
                    && !cut.collides(whole) implies
                    entries_of(found@) == whole.entries().filter(inside(range)) by {
                    one_hash_is_one_tree(cut, whole);
                    nothing_inside(whole, range);
                    assert(entries_of(found@) =~= Seq::<Entry>::empty());
                }
            }
            return Ok(found);
        }
        let top = self.top(&span)?;
        let ghost cut = choose|cut: Plant| #[trigger] top.stands_for(cut, span) && cut.written() == self.marks();
        if !top.hash.is(root) {
            return Err(Invalid::Root);
        }
        if span.is_empty() {
            let found: Vec<(&[u8], Digest)> = Vec::new();
            proof {
                assert forall|whole: Plant| #[trigger] whole.grows() && whole.is_sound() && whole.hash() == root@
                    implies entries_of(found@) == whole.entries().filter(inside(range)) by {
                    nothing_inside(whole, range);
                    assert(entries_of(found@) =~= Seq::<Entry>::empty());
                }
            }
            return Ok(found);
        }
        if top.known.is_none() {
            return Err(Invalid::Hidden);
        }
        let found = self.within(&span);
        proof {
            a_tree_is_written_with_its_entries(cut);
            assert forall|whole: Plant| #[trigger] whole.grows() && whole.is_sound() && whole.hash() == root@
                && !cut.collides(whole) implies
                entries_of(found@) == whole.entries().filter(inside(range)) by {
                one_hash_is_one_tree(cut, whole);
                a_cut_shows_the_range(cut, whole, range);
            }
        }
        Ok(found)
    }

    /// Whether it is the witness of a tree that holds nothing.
    #[expect(clippy::indexing_slicing, reason = "Verus proves the index in bounds")]
    fn is_of_nothing(&self) -> (nothing: bool)
        ensures
            nothing ==> self.items.len() == 1 && self.items[0] is Empty,
    {
        self.items.len() == 1 && matches!(self.items[0], Item::Empty)
    }

    /// The top of the one tree its nodes make, which hides nothing of
    /// `span` unless that is empty.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "Verus proves every index in bounds and every step without overflow"
    )]
    fn top(&self, span: &Span<'_>) -> (top: Result<Checked<'_>, Invalid>)
        ensures
            top matches Ok(top) ==> exists|cut: Plant| #[trigger] top.stands_for(cut, *span)
                && cut.written() == self.marks(),
    {
        let mut stack: Vec<Checked<'_>> = Vec::new();
        let ghost mut plants: Seq<Plant> = seq![];
        let mut unread = self.items.len();
        assert(self.marks().skip(unread as int) =~= piled(plants));
        while unread > 0
            invariant
                unread <= self.items.len(),
                stack.len() == plants.len(),
                forall|i: int| 0 <= i < stack.len() ==> (#[trigger] stack[i]).stands_for(plants[i], *span),
                piled(plants) == self.marks().skip(unread as int),
            decreases unread,
        {
            unread -= 1;
            proof {
                let mark = self.items[unread as int].mark();
                assert(self.marks().skip(unread as int) =~= seq![mark] + self.marks().skip(unread + 1));
            }
            let checked = match &self.items[unread] {
                Item::Empty => return Err(Invalid::Shape),
                Item::Pruned(hash) => {
                    proof {
                        digests_have_32_bytes(*hash);
                        piling_writes_first(plants, Plant::Cut(hash@));
                        plants = plants.push(Plant::Cut(hash@));
                    }
                    Checked { hash: *hash, known: None }
                }
                Item::Leaf(key, digest) => {
                    proof {
                        digests_have_32_bytes(*digest);
                        piling_writes_first(plants, Plant::Leaf(key@, digest@));
                        plants = plants.push(Plant::Leaf(key@, digest@));
                    }
                    Checked { hash: leaf(key.as_slice(), *digest), known: Some(key.as_slice()) }
                }
                Item::Fork(at) => {
                    let ghost had = stack@;
                    assert(forall|i: int| 0 <= i < had.len() ==> (#[trigger] had[i]).stands_for(plants[i], *span));
                    let left = stack.pop().ok_or(Invalid::Shape)?;
                    let right = stack.pop().ok_or(Invalid::Shape)?;
                    let ghost one = plants.last();
                    let ghost other = plants[plants.len() - 2];
                    assert(left.stands_for(one, *span) && right.stands_for(other, *span));
                    proof {
                        a_branch_writes_both(plants, at.group(), at.place());
                        plants = plants.drop_last().drop_last().push(
                            Plant::Fork(at.group(), at.place(), Box::new(one), Box::new(other)));
                    }
                    let checked = branch(span, *at, &left, &right);
                    assert(forall|i: int| 0 <= i < stack.len() ==> stack[i] == #[trigger] had[i]);
                    checked?
                }
            };
            assert(checked.stands_for(plants.last(), *span));
            assert(forall|i: int| 0 <= i < stack.len() ==> (#[trigger] stack[i]).stands_for(plants[i], *span));
            stack.push(checked);
        }
        let top = stack.pop().ok_or(Invalid::Shape)?;
        if !stack.is_empty() {
            return Err(Invalid::Shape);
        }
        proof {
            assert(self.marks().skip(0) =~= self.marks());
            piling_writes_first(seq![], plants[0]);
            assert(plants =~= Seq::<Plant>::empty().push(plants[0]));
            assert(plants[0].written() + piled(seq![]) =~= plants[0].written());
        }
        Ok(top)
    }

    /// Its leaves in `span`, in order.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::indexing_slicing,
        reason = "Verus proves every index in bounds and every step without overflow"
    )]
    fn within(&self, span: &Span<'_>) -> (found: Vec<(&[u8], Digest)>)
        ensures
            entries_of(found@) == leaves(self.marks()).filter(inside(span.range())),
    {
        let mut found: Vec<(&[u8], Digest)> = Vec::new();
        let mut read = 0;
        proof {
            reveal(Seq::filter);
            assert(leaves(self.marks().take(0)) =~= Seq::<Entry>::empty());
            assert(entries_of(found@) =~= Seq::<Entry>::empty());
        }
        while read < self.items.len()
            invariant
                read <= self.items.len(),
                entries_of(found@) == leaves(self.marks().take(read as int)).filter(inside(span.range())),
            decreases self.items.len() - read,
        {
            let ghost had = found@;
            let ghost seen = leaves(self.marks().take(read as int));
            proof {
                let more = self.marks().take(read + 1);
                assert(more.drop_last() =~= self.marks().take(read as int));
                assert(more.last() == self.items[read as int].mark());
                reveal(Seq::filter);
                if let Mark::Leaf(key, digest) = more.last() {
                    assert(seen.push((key, digest)).drop_last() =~= seen);
                }
            }
            if let Some(entry) = self.items[read].shown_in(span) {
                found.push(entry);
                assert(entries_of(found@) =~= entries_of(had).push((entry.0@, entry.1@)));
            }
            read += 1;
        }
        assert(self.marks().take(read as int) =~= self.marks());
        found
    }

    /// Writes the witness.
    ///
    /// # Errors
    ///
    /// When `out` fails, or the witness is too large for its prefixes.
    #[verifier::external]
    pub fn encode(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        let count = u32::try_from(self.items.len()).map_err(io::Error::other)?;
        out.write_all(&count.to_le_bytes())?;
        for item in &self.items {
            match item {
                Item::Empty => out.write_all(&[Item::EMPTY])?,
                Item::Pruned(hash) => {
                    out.write_all(&[Item::PRUNED])?;
                    out.write_all(hash.as_bytes())?;
                }
                Item::Leaf(key, digest) => {
                    out.write_all(&[Item::LEAF])?;
                    put_bytes(out, key)?;
                    out.write_all(digest.as_bytes())?;
                }
                Item::Fork(at) => {
                    out.write_all(&[Item::FORK])?;
                    out.write_all(&at.byte().to_le_bytes())?;
                    out.write_all(&[at.bit()])?;
                }
            }
        }
        Ok(())
    }

    /// Reads a witness [`Witness::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early or name a node that cannot be.
    #[verifier::external]
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let count = reader.read::<u32>()?;
        let mut items = Vec::new();
        for _ in 0..count {
            let item = match reader.read::<u8>()? {
                Item::EMPTY => Item::Empty,
                Item::PRUNED => Item::Pruned(Digest::new(reader.read()?)),
                Item::LEAF => {
                    let key = reader.bytes()?.to_vec();
                    Item::Leaf(key, Digest::new(reader.read()?))
                }
                Item::FORK => {
                    let byte = reader.read::<u32>()?;
                    let bit = reader.read::<u8>()?;
                    Item::Fork(Position::new(byte, bit).ok_or(DecodeError::Invalid)?)
                }
                tag => return Err(DecodeError::Tag(tag)),
            };
            items.push(item);
        }
        Ok(Self { items })
    }
}

/// A branch at `at` over two checked subtrees: a subtree cut off must
/// lie clear of the range, as the key under its sibling shows.
fn branch<'w>(
    span: &Span<'_>,
    at: Position,
    left: &Checked<'w>,
    right: &Checked<'w>,
) -> (checked: Result<Checked<'w>, Invalid>)
    ensures
        checked matches Ok(checked) ==> forall|one: Plant, other: Plant|
            #[trigger] left.stands_for(one, *span) && #[trigger] right.stands_for(other, *span)
                ==> checked.stands_for(
                Plant::Fork(at.group(), at.place(), Box::new(one), Box::new(other)), *span),
{
    let (known, hidden) = match (left.known, right.known) {
        (Some(known), Some(_)) => (known, false),
        (Some(known), None) => (known, !span.is_empty() && !span.clear_of(known, at, Side::Right)),
        (None, Some(known)) => (known, !span.is_empty() && !span.clear_of(known, at, Side::Left)),
        (None, None) => return Err(Invalid::Shape),
    };
    if hidden {
        return Err(Invalid::Hidden);
    }
    Ok(Checked { hash: fork(at, left.hash, right.hash), known: Some(known) })
}

/// A range of keys.
#[derive(Debug, Clone, Copy)]
#[verifier::external_derive]
pub(crate) struct Span<'a> {
    start: Bound<&'a [u8]>,
    end: Bound<&'a [u8]>,
}

impl<'a> Span<'a> {
    /// The range, in proofs.
    pub(crate) closed spec fn range(self) -> Range<'a> {
        (self.start, self.end)
    }

    /// Whether its bounds leave room between them, in proofs.
    pub(crate) closed spec fn has_room(self) -> bool {
        match (self.start, self.end) {
            (Bound::Included(start), Bound::Included(end)) => !precedes(end@, start@),
            (Bound::Included(start), Bound::Excluded(end)) => precedes(start@, end@),
            (Bound::Excluded(start), Bound::Excluded(end)) => precedes(start@, end@),
            (Bound::Excluded(start), Bound::Included(end)) => precedes(start@, end@),
            _ => true,
        }
    }

    pub(crate) const fn new(range: (Bound<&'a [u8]>, Bound<&'a [u8]>)) -> (span: Self)
        ensures
            span.range() == range,
    {
        Self { start: range.0, end: range.1 }
    }

    /// Whether it holds no key for its bounds' sake: it ends before it
    /// starts, or where it starts and leaves either end out.
    pub(crate) fn is_empty(&self) -> (nothing: bool)
        ensures
            nothing == !self.has_room(),
            nothing ==> forall|key: Seq<u8>| !#[trigger] between(self.range().0, self.range().1, key),
    {
        proof {
            if let (Bound::Included(start) | Bound::Excluded(start), Bound::Included(end) | Bound::Excluded(end)) = (self.start, self.end) {
                assert forall|key: Seq<u8>| !self.has_room() implies !#[trigger] between(self.range().0, self.range().1, key) by {
                    order_is_total(start@, key);
                    order_is_total(key, end@);
                    order_is_total(start@, end@);
                    order_is_strict(start@, key);
                    order_is_strict(end@, start@);
                    order_is_strict(key, end@);
                    order_is_transitive(start@, key, end@);
                    order_is_transitive(end@, start@, key);
                    order_is_transitive(key, end@, start@);
                }
            }
        }
        match (self.start, self.end) {
            (Bound::Included(start), Bound::Included(end)) => before(end, start),
            (Bound::Included(start) | Bound::Excluded(start), Bound::Excluded(end))
            | (Bound::Excluded(start), Bound::Included(end)) => !before(start, end),
            (Bound::Unbounded, _) | (_, Bound::Unbounded) => false,
        }
    }

    /// Whether `key` comes before the range.
    pub(crate) fn is_below(&self, key: &[u8]) -> (below: bool)
        ensures
            below == !between(self.range().0, Bound::Unbounded, key@),
    {
        match self.start {
            Bound::Included(start) => before(key, start),
            Bound::Excluded(start) => !before(start, key),
            Bound::Unbounded => false,
        }
    }

    /// Whether `key` comes after the range.
    pub(crate) fn is_above(&self, key: &[u8]) -> (above: bool)
        ensures
            above == !between(Bound::Unbounded, self.range().1, key@),
    {
        match self.end {
            Bound::Included(end) => before(end, key),
            Bound::Excluded(end) => !before(key, end),
            Bound::Unbounded => false,
        }
    }

    fn contains(&self, key: &[u8]) -> (inside: bool)
        ensures
            inside == between(self.range().0, self.range().1, key@),
    {
        !self.is_below(key) && !self.is_above(key)
    }

    /// Whether every key of a subtree hung on the `hung` side of a branch
    /// at `at`, over a key `known` on the other side, lies outside the
    /// range: the range ends before the subtree, or starts after it.
    fn clear_of(&self, known: &[u8], at: Position, hung: Side) -> (outside: bool)
        ensures
            outside ==> clear(self.range(), known@, at.group(), at.place(), hung is Right),
    {
        let ends_before = match self.end {
            Bound::Included(end) | Bound::Excluded(end) => {
                matches!(against(end, known, at, hung), Ordering::Less)
            }
            Bound::Unbounded => false,
        };
        let starts_after = match self.start {
            Bound::Included(start) | Bound::Excluded(start) => {
                matches!(against(start, known, at, hung), Ordering::Greater)
            }
            Bound::Unbounded => false,
        };
        proof {
            assert forall|key: Seq<u8>| (ends_before || starts_after)
                && agree(key, known@, at.group(), at.place())
                && bit_of(key, at.group(), at.place()) == (hung is Right)
                implies !#[trigger] between(self.start, self.end, key) by {
                assert(hangs(key, known@, at, hung));
                if let Bound::Included(end) | Bound::Excluded(end) = self.end {
                    order_is_strict(end@, key);
                }
                if let Bound::Included(start) | Bound::Excluded(start) = self.start {
                    order_is_strict(start@, key);
                }
            }
        }
        ends_before || starts_after
    }
}

} // verus!

impl fmt::Debug for Witness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Witness")
            .field("nodes", &self.items.len())
            .finish()
    }
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Shape => "the witness is not one tree",
            Self::Root => "the witness names another root",
            Self::Hidden => "the witness hides part of the range",
        })
    }
}

impl std::error::Error for Invalid {}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ops::Bound;

    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{Invalid, Item, Witness};
    use crate::merkle::bits::{Side, side, split};
    use crate::merkle::{Digest, Tree};

    fn key() -> impl Strategy<Value = Vec<u8>> {
        proptest::collection::vec(0u8..3, 0..4)
    }

    fn bound() -> impl Strategy<Value = Bound<Vec<u8>>> {
        prop_oneof![
            key().prop_map(Bound::Included),
            key().prop_map(Bound::Excluded),
            Just(Bound::Unbounded),
        ]
    }

    fn as_slice(bound: &Bound<Vec<u8>>) -> Bound<&[u8]> {
        bound.as_ref().map(Vec::as_slice)
    }

    fn tree_of(keys: &[Vec<u8>]) -> (Tree, BTreeMap<Vec<u8>, Digest>) {
        let mut tree = Tree::new();
        let mut model = BTreeMap::new();
        for key in keys {
            let _replaced = tree.insert(key, Digest::of(key));
            let _old = model.insert(key.clone(), Digest::of(key));
        }
        (tree, model)
    }

    fn round_trip(witness: &Witness) -> Witness {
        let mut out = Vec::new();
        witness.encode(&mut out).unwrap();
        let mut reader = Reader::new(&out);
        let read = Witness::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        read
    }

    #[test]
    fn an_empty_tree_shows_nothing_anywhere() {
        let tree = Tree::new();
        let all = (Bound::Unbounded, Bound::Unbounded);
        let witness = tree.witness(all);
        assert_eq!(witness.verify(tree.root(), all), Ok(Vec::new()), "nothing");
        let (other, _) = tree_of(&[b"a".to_vec()]);
        assert_eq!(
            witness.verify(other.root(), all),
            Err(Invalid::Root),
            "another root"
        );
    }

    #[test]
    fn a_witness_for_one_key_cuts_off_the_rest() {
        let keys: Vec<Vec<u8>> = (0u8..64).map(|byte| vec![byte]).collect();
        let (tree, _) = tree_of(&keys);
        let key: &[u8] = &[17];
        let one = (Bound::Included(key), Bound::Included(key));
        let witness = tree.witness(one);
        assert!(witness.items.len() < 40, "small: {}", witness.items.len());
        assert_eq!(
            witness.verify(tree.root(), one),
            Ok(vec![(key, Digest::of(key))]),
            "the key"
        );
        let other: &[u8] = &[40];
        let elsewhere = (Bound::Included(other), Bound::Included(other));
        assert_eq!(
            witness.verify(tree.root(), elsewhere),
            Err(Invalid::Hidden),
            "not shown"
        );
        assert!(format!("{witness:?}").contains("nodes"), "debug");
    }

    #[test]
    fn a_malformed_witness_is_no_tree() {
        let root = Tree::new().root();
        let all = (Bound::Unbounded, Bound::Unbounded);
        let digest = Digest::of(b"x");
        let lone_fork = Witness::new(vec![Item::Fork(
            crate::merkle::bits::Position::new(0, 0).unwrap(),
        )]);
        assert_eq!(
            lone_fork.verify(root, all),
            Err(Invalid::Shape),
            "no children"
        );
        let two = Witness::new(vec![
            Item::Leaf(b"a".to_vec(), digest),
            Item::Leaf(b"b".to_vec(), digest),
        ]);
        assert_eq!(two.verify(root, all), Err(Invalid::Shape), "two trees");
        let none = Witness::new(Vec::new());
        assert_eq!(none.verify(root, all), Err(Invalid::Shape), "nothing");
        let inner = Witness::new(vec![Item::Leaf(b"a".to_vec(), digest), Item::Empty]);
        assert_eq!(inner.verify(root, all), Err(Invalid::Shape), "empty inside");
        let cut = Witness::new(vec![Item::Pruned(root)]);
        assert_eq!(cut.verify(root, all), Err(Invalid::Hidden), "all cut off");
        let mut bad = 1u32.to_le_bytes().to_vec();
        bad.push(9);
        assert!(
            Witness::decode(&mut Reader::new(&bad)).is_err(),
            "unknown tag"
        );
        let mut far = 1u32.to_le_bytes().to_vec();
        far.push(Item::FORK);
        far.extend_from_slice(&0u32.to_le_bytes());
        far.push(9);
        assert!(
            Witness::decode(&mut Reader::new(&far)).is_err(),
            "no ninth bit"
        );
        assert_eq!(
            Invalid::Hidden.to_string(),
            "the witness hides part of the range",
            "display"
        );
        assert_eq!(
            Invalid::Shape.to_string(),
            "the witness is not one tree",
            "display"
        );
        assert_eq!(
            Invalid::Root.to_string(),
            "the witness names another root",
            "display"
        );
    }

    proptest! {
        /// A tree is grown as the proof of `Witness::verify` takes one to
        /// be: the keys under a branch have the same bits before its own,
        /// and there a 0 on the left and a 1 on the right.
        #[test]
        fn a_tree_grows_as_the_proof_supposes(keys in proptest::collection::vec(key(), 1..24)) {
            let (tree, model) = tree_of(&keys);
            let whole = tree.witness((Bound::Unbounded, Bound::Unbounded));
            let mut stack: Vec<Vec<&[u8]>> = Vec::new();
            for item in whole.items.iter().rev() {
                let under = match item {
                    Item::Leaf(key, _) => vec![key.as_slice()],
                    Item::Fork(at) => {
                        let (left, right) = (stack.pop().unwrap(), stack.pop().unwrap());
                        for (one, two) in left.iter().flat_map(|one| right.iter().map(move |two| (one, two))) {
                            prop_assert_eq!(split(one, two), Some(*at));
                            prop_assert_eq!((side(one, *at), side(two, *at)), (Side::Left, Side::Right));
                        }
                        [left, right].concat()
                    }
                    Item::Empty | Item::Pruned(_) => panic!("nothing is cut off"),
                };
                stack.push(under);
            }
            let held: Vec<&[u8]> = model.keys().map(Vec::as_slice).collect();
            prop_assert_eq!(stack, vec![held]);
        }

        /// A witness for a range shows exactly the keys the tree holds
        /// there, and survives being written and read back.
        #[test]
        fn a_witness_shows_the_range(
            keys in proptest::collection::vec(key(), 0..24),
            start in bound(),
            end in bound(),
        ) {
            let (tree, model) = tree_of(&keys);
            let range = (as_slice(&start), as_slice(&end));
            let witness = round_trip(&tree.witness(range));
            let shown = witness.verify(tree.root(), range);
            let expected: Vec<(&[u8], Digest)> = if super::Span::new(range).is_empty() {
                Vec::new()
            } else {
                model.range::<[u8], _>(range).map(|(key, digest)| (key.as_slice(), *digest)).collect()
            };
            prop_assert_eq!(shown, Ok(expected));
        }

        /// Cutting off any leaf the range needs, or changing any digest,
        /// is caught.
        #[test]
        fn a_tampered_witness_is_caught(
            keys in proptest::collection::vec(key(), 1..24),
            start in bound(),
            end in bound(),
            pick in any::<proptest::sample::Index>(),
        ) {
            let (tree, _) = tree_of(&keys);
            let range = (as_slice(&start), as_slice(&end));
            let witness = tree.witness(range);
            let leaves: Vec<usize> = witness
                .items
                .iter()
                .enumerate()
                .filter_map(|(index, item)| matches!(item, Item::Leaf(..)).then_some(index))
                .collect();
            if leaves.is_empty() || super::Span::new(range).is_empty() {
                return Ok(());
            }
            let index = leaves[pick.index(leaves.len())];
            let Item::Leaf(key, digest) = witness.items[index].clone() else {
                panic!("a leaf");
            };
            let mut changed = witness.clone();
            changed.items[index] = Item::Leaf(key.clone(), Digest::of(b"forged"));
            prop_assert_eq!(changed.verify(tree.root(), range), Err(Invalid::Root));
            let mut cut = witness;
            cut.items[index] = Item::Pruned(crate::merkle::hash::leaf(&key, digest));
            let cut_shown = cut.verify(tree.root(), range);
            if super::Span::new(range).contains(&key) {
                prop_assert!(cut_shown.is_err(), "a key in the range was cut off");
            } else {
                prop_assert!(
                    cut_shown.as_ref().map_or(true, |shown| !shown.iter().any(|(held, _)| *held == key.as_slice())),
                    "a key outside the range is never shown"
                );
            }
        }
    }
}

#[cfg(kani)]
mod proofs {
    use oleaph_codec::Reader;

    use super::Witness;

    /// Reading a witness never panics, whatever the bytes.
    #[kani::proof]
    #[kani::unwind(12)]
    fn decode_is_total() {
        let bytes: [u8; 10] = kani::any();
        let len: usize = kani::any_where(|len| *len <= bytes.len());
        let _read = Witness::decode(&mut Reader::new(&bytes[..len]));
    }
}
