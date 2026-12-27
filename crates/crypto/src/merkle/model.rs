//! What a witness shows, in proofs only: an ordinary build leaves this
//! module out.
//!
//! [`Plant`] is a tree, whole or with subtrees cut off. The claim a client
//! relies on is about any whole plant that [`Plant::grows`] as the trees
//! of this module do: where a witness's hash is the plant's, either the
//! witness is that plant cut down ([`Plant::is_cut_of`]), or among what
//! the two hash there are two inputs BLAKE3 gives one hash
//! ([`Plant::collides`]). So nothing here supposes that BLAKE3 has no
//! collisions, which is false of any hash: a witness that lies is a way to
//! find one.

use std::ops::Bound;

use oleaph_codec::order::{between, precedes};
use vstd::prelude::*;
use vstd::seq_lib::*;

use crate::merkle::bits::{agree, bit_of, the_smaller_bit_comes_first};
use crate::merkle::hash::{
    Input, blake3, fork_inputs_differ, leaf_input, leaf_inputs_differ, place_of,
};

verus! {

/// A key and its digest.
pub(crate) type Entry = (Seq<u8>, Seq<u8>);

/// A tree, or one with subtrees cut off.
pub(crate) ghost enum Plant {
    /// A tree that holds nothing.
    Empty,
    /// A subtree cut off, named by its hash.
    Cut(Seq<u8>),
    /// A key and its digest.
    Leaf(Seq<u8>, Seq<u8>),
    /// A branch at a bit of a byte's group, over what is left and right.
    Fork(int, int, Box<Plant>, Box<Plant>),
}

/// One node as a witness writes it.
pub(crate) ghost enum Mark {
    /// The tree holds nothing.
    Empty,
    /// A subtree cut off.
    Cut(Seq<u8>),
    /// A key and its digest.
    Leaf(Seq<u8>, Seq<u8>),
    /// A branch at a bit of a byte's group.
    Fork(int, int),
}

/// The range of keys a witness is asked for.
pub(crate) type Range<'a> = (Bound<&'a [u8]>, Bound<&'a [u8]>);

/// Whether an entry's key is in `range`.
pub(crate) open spec fn inside(range: Range<'_>) -> spec_fn(Entry) -> bool {
    |entry: Entry| between(range.0, range.1, entry.0)
}

/// Whether every key on the `hung` side of a branch at `(byte, bit)` that
/// `known` is under lies outside `range`.
pub(crate) open spec fn clear(range: Range<'_>, known: Seq<u8>, byte: int, bit: int, hung: bool) -> bool {
    forall|key: Seq<u8>| agree(key, known, byte, bit) && bit_of(key, byte, bit) == hung
        ==> !#[trigger] between(range.0, range.1, key)
}

impl Plant {
    /// What its root hashes, unless it was cut off.
    pub(crate) open spec fn input(self) -> Input
        decreases self, 0nat,
    {
        match self {
            Plant::Empty | Plant::Cut(_) => Input::Empty,
            Plant::Leaf(key, digest) => Input::Leaf(leaf_input(key, digest)),
            Plant::Fork(byte, bit, left, right) =>
                Input::Fork(place_of(byte, bit) as u64, left.hash() + right.hash()),
        }
    }

    /// Its hash.
    pub(crate) open spec fn hash(self) -> Seq<u8>
        decreases self, 1nat,
    {
        match self {
            Plant::Cut(hash) => hash,
            _ => blake3(self.input())@,
        }
    }

    /// Whether `input` is hashed on the way to its hash.
    pub(crate) open spec fn hashes(self, input: Input) -> bool
        decreases self,
    {
        match self {
            Plant::Cut(_) => false,
            Plant::Empty | Plant::Leaf(..) => input == self.input(),
            Plant::Fork(_, _, left, right) =>
                input == self.input() || left.hashes(input) || right.hashes(input),
        }
    }

    /// Its keys and their digests, from left to right.
    pub(crate) open spec fn entries(self) -> Seq<Entry>
        decreases self,
    {
        match self {
            Plant::Empty | Plant::Cut(_) => seq![],
            Plant::Leaf(key, digest) => seq![(key, digest)],
            Plant::Fork(_, _, left, right) => left.entries() + right.entries(),
        }
    }

    /// How a witness writes it: each node before its subtrees, the left
    /// one first.
    pub(crate) open spec fn written(self) -> Seq<Mark>
        decreases self,
    {
        match self {
            Plant::Empty => seq![Mark::Empty],
            Plant::Cut(hash) => seq![Mark::Cut(hash)],
            Plant::Leaf(key, digest) => seq![Mark::Leaf(key, digest)],
            Plant::Fork(byte, bit, left, right) =>
                seq![Mark::Fork(byte, bit)] + left.written() + right.written(),
        }
    }

    /// Whether it holds `key`.
    pub(crate) open spec fn holds(self, key: Seq<u8>) -> bool
        decreases self,
    {
        match self {
            Plant::Empty | Plant::Cut(_) => false,
            Plant::Leaf(own, _) => own == key,
            Plant::Fork(_, _, left, right) => left.holds(key) || right.holds(key),
        }
    }

    /// Whether its parts are ones that could be written: 32-byte hashes,
    /// nine-bit groups, and places a counter holds.
    pub(crate) open spec fn is_sound(self) -> bool
        decreases self,
    {
        match self {
            Plant::Empty => true,
            Plant::Cut(hash) => hash.len() == 32,
            Plant::Leaf(_, digest) => digest.len() == 32,
            Plant::Fork(byte, bit, left, right) =>
                0 <= byte <= u32::MAX && 0 <= bit <= 8 && left.is_sound() && right.is_sound(),
        }
    }

    /// Whether it is a whole tree, grown as [`Tree`](crate::merkle::Tree)
    /// grows one: the keys under a branch agree before its bit, those on
    /// the left have a `0` there, and those on the right a `1`.
    pub(crate) open spec fn grows(self) -> bool
        decreases self,
    {
        match self {
            Plant::Cut(_) => false,
            Plant::Empty | Plant::Leaf(..) => true,
            Plant::Fork(byte, bit, left, right) => {
                &&& left.grows() && right.grows()
                &&& forall|a: Seq<u8>, b: Seq<u8>| self.holds(a) && self.holds(b)
                    ==> #[trigger] agree(a, b, byte, bit)
                &&& forall|a: Seq<u8>| #[trigger] left.holds(a) ==> !bit_of(a, byte, bit)
                &&& forall|a: Seq<u8>| #[trigger] right.holds(a) ==> bit_of(a, byte, bit)
            }
        }
    }

    /// Whether it is `whole` with subtrees cut off.
    pub(crate) open spec fn is_cut_of(self, whole: Plant) -> bool
        decreases self,
    {
        match (self, whole) {
            (Plant::Cut(hash), _) => hash == whole.hash(),
            (Plant::Fork(byte, bit, left, right), Plant::Fork(at_byte, at_bit, other_left, other_right)) =>
                byte == at_byte && bit == at_bit && left.is_cut_of(*other_left) && right.is_cut_of(*other_right),
            _ => self == whole,
        }
    }

    /// Whether what the two hash holds a collision in BLAKE3.
    pub(crate) open spec fn collides(self, other: Plant) -> bool {
        exists|one: Input, two: Input| #[trigger] self.hashes(one) && #[trigger] other.hashes(two)
            && one != two && blake3(one) == blake3(two)
    }

    /// Whether each subtree cut off lies clear of `range`, as a key on
    /// the other side of its branch shows.
    pub(crate) open spec fn hides_nothing(self, range: Range<'_>) -> bool
        decreases self,
    {
        match self {
            Plant::Empty | Plant::Cut(_) | Plant::Leaf(..) => true,
            Plant::Fork(byte, bit, left, right) => {
                &&& left.hides_nothing(range) && right.hides_nothing(range)
                &&& *left is Cut ==> exists|known: Seq<u8>| #[trigger] right.holds(known)
                    && clear(range, known, byte, bit, false)
                &&& *right is Cut ==> exists|known: Seq<u8>| #[trigger] left.holds(known)
                    && clear(range, known, byte, bit, true)
            }
        }
    }
}

/// A hash is 32 bytes.
proof fn hashes_have_32_bytes(plant: Plant)
    requires
        plant.is_sound(),
    ensures
        plant.hash().len() == 32,
{
}

/// A witness whose hash is a whole tree's is that tree cut down, or a
/// collision.
pub(crate) proof fn one_hash_is_one_tree(cut: Plant, whole: Plant)
    requires
        cut.is_sound(),
        whole.is_sound(),
        whole.grows(),
        cut.hash() == whole.hash(),
        !cut.collides(whole),
    ensures
        cut.is_cut_of(whole),
    decreases cut,
{
    if !(cut is Cut) {
        assert(cut.hashes(cut.input()) && whole.hashes(whole.input()));
        assert(blake3(cut.input()) =~= blake3(whole.input()));
        assert(cut.input() == whole.input());
        match (cut, whole) {
            (Plant::Leaf(key, digest), Plant::Leaf(other, held)) => {
                leaf_inputs_differ((key, digest), (other, held));
            }
            (Plant::Fork(byte, bit, left, right), Plant::Fork(at_byte, at_bit, other_left, other_right)) => {
                fork_inputs_differ((byte, bit), (at_byte, at_bit));
                hashes_have_32_bytes(*left);
                hashes_have_32_bytes(*right);
                hashes_have_32_bytes(*other_left);
                hashes_have_32_bytes(*other_right);
                let (block, other) = (left.hash() + right.hash(), other_left.hash() + other_right.hash());
                assert(left.hash() =~= block.subrange(0, 32));
                assert(other_left.hash() =~= other.subrange(0, 32));
                assert(right.hash() =~= block.subrange(32, 64));
                assert(other_right.hash() =~= other.subrange(32, 64));
                assert forall|one: Input, two: Input| #[trigger] left.hashes(one) && #[trigger] other_left.hashes(two)
                    implies !(one != two && blake3(one) == blake3(two)) by {
                    assert(cut.hashes(one) && whole.hashes(two));
                }
                assert forall|one: Input, two: Input| #[trigger] right.hashes(one) && #[trigger] other_right.hashes(two)
                    implies !(one != two && blake3(one) == blake3(two)) by {
                    assert(cut.hashes(one) && whole.hashes(two));
                }
                one_hash_is_one_tree(*left, *other_left);
                one_hash_is_one_tree(*right, *other_right);
            }
            _ => {}
        }
    }
}

/// A tree cut down holds no key the whole one does not.
proof fn cutting_adds_no_key(cut: Plant, whole: Plant, key: Seq<u8>)
    requires
        cut.is_cut_of(whole),
        cut.holds(key),
    ensures
        whole.holds(key),
    decreases cut,
{
    if let (Plant::Fork(_, _, left, right), Plant::Fork(_, _, other_left, other_right)) = (cut, whole) {
        if left.holds(key) {
            cutting_adds_no_key(*left, *other_left, key);
        } else {
            cutting_adds_no_key(*right, *other_right, key);
        }
    }
}

/// A tree none of whose keys is in the range shows nothing in it.
pub(crate) proof fn nothing_inside(plant: Plant, range: Range<'_>)
    requires
        forall|key: Seq<u8>| #[trigger] plant.holds(key) ==> !between(range.0, range.1, key),
    ensures
        plant.entries().filter(inside(range)) == Seq::<Entry>::empty(),
    decreases plant,
{
    match plant {
        Plant::Empty | Plant::Cut(_) => {
            reveal(Seq::filter);
        }
        Plant::Leaf(key, digest) => {
            assert(plant.holds(key));
            reveal(Seq::filter);
            assert(plant.entries().drop_last() =~= Seq::<Entry>::empty());
        }
        Plant::Fork(_, _, left, right) => {
            assert forall|key: Seq<u8>| #[trigger] left.holds(key) implies !between(range.0, range.1, key) by {
                assert(plant.holds(key));
            }
            assert forall|key: Seq<u8>| #[trigger] right.holds(key) implies !between(range.0, range.1, key) by {
                assert(plant.holds(key));
            }
            nothing_inside(*left, range);
            nothing_inside(*right, range);
            Seq::filter_distributes_over_add(left.entries(), right.entries(), inside(range));
            assert(Seq::<Entry>::empty() + Seq::<Entry>::empty() =~= Seq::<Entry>::empty());
        }
    }
}

/// A tree cut down that hides nothing of a range shows in it what the
/// whole tree holds there.
pub(crate) proof fn a_cut_shows_the_range(cut: Plant, whole: Plant, range: Range<'_>)
    requires
        cut.is_cut_of(whole),
        whole.grows(),
        cut.hides_nothing(range),
        !(cut is Cut),
    ensures
        cut.entries().filter(inside(range)) == whole.entries().filter(inside(range)),
    decreases cut,
{
    if let (Plant::Fork(byte, bit, left, right), Plant::Fork(_, _, other_left, other_right)) = (cut, whole) {
        if *left is Cut {
            let known = choose|known: Seq<u8>| #[trigger] right.holds(known) && clear(range, known, byte, bit, false);
            cutting_adds_no_key(*right, *other_right, known);
            assert forall|key: Seq<u8>| #[trigger] other_left.holds(key) implies !between(range.0, range.1, key) by {
                assert(whole.holds(key) && whole.holds(known));
                assert(agree(key, known, byte, bit));
            }
            nothing_inside(*other_left, range);
            nothing_inside(*left, range);
        } else {
            a_cut_shows_the_range(*left, *other_left, range);
        }
        if *right is Cut {
            let known = choose|known: Seq<u8>| #[trigger] left.holds(known) && clear(range, known, byte, bit, true);
            cutting_adds_no_key(*left, *other_left, known);
            assert forall|key: Seq<u8>| #[trigger] other_right.holds(key) implies !between(range.0, range.1, key) by {
                assert(whole.holds(key) && whole.holds(known));
                assert(agree(key, known, byte, bit));
            }
            nothing_inside(*other_right, range);
            nothing_inside(*right, range);
        } else {
            a_cut_shows_the_range(*right, *other_right, range);
        }
        Seq::filter_distributes_over_add(left.entries(), right.entries(), inside(range));
        Seq::filter_distributes_over_add(other_left.entries(), other_right.entries(), inside(range));
    }
}

/// What a grown tree holds is in the order of its keys, each once.
pub(crate) proof fn entries_are_in_order(plant: Plant)
    requires
        plant.grows(),
        plant.is_sound(),
    ensures
        forall|i: int, j: int| 0 <= i < j < plant.entries().len()
            ==> precedes(#[trigger] plant.entries()[i].0, #[trigger] plant.entries()[j].0),
    decreases plant,
{
    if let Plant::Fork(byte, bit, left, right) = plant {
        entries_are_in_order(*left);
        entries_are_in_order(*right);
        let (one, two) = (left.entries(), right.entries());
        assert forall|i: int, j: int| 0 <= i < j < plant.entries().len() implies
            precedes(#[trigger] plant.entries()[i].0, #[trigger] plant.entries()[j].0) by {
            if i < one.len() && j >= one.len() {
                an_entry_is_held(*left, i);
                an_entry_is_held(*right, j - one.len());
                let (a, b) = (one[i].0, two[j - one.len()].0);
                assert(plant.holds(a) && plant.holds(b));
                assert(agree(a, b, byte, bit));
                the_smaller_bit_comes_first(a, b, byte, bit);
            }
        }
    }
}

/// A tree holds the key of each of its entries.
proof fn an_entry_is_held(plant: Plant, i: int)
    requires
        0 <= i < plant.entries().len(),
    ensures
        plant.holds(plant.entries()[i].0),
    decreases plant,
{
    if let Plant::Fork(_, _, left, right) = plant {
        if i < left.entries().len() {
            an_entry_is_held(*left, i);
        } else {
            an_entry_is_held(*right, i - left.entries().len());
        }
    }
}

/// The leaves among `marks`.
pub(crate) open spec fn leaves(marks: Seq<Mark>) -> Seq<Entry>
    decreases marks.len(),
{
    if marks.len() == 0 {
        seq![]
    } else {
        match marks.last() {
            Mark::Leaf(key, digest) => leaves(marks.drop_last()).push((key, digest)),
            _ => leaves(marks.drop_last()),
        }
    }
}

/// The leaves of two runs of marks are the first's, then the second's.
proof fn leaves_of_both(one: Seq<Mark>, two: Seq<Mark>)
    ensures
        leaves(one + two) == leaves(one) + leaves(two),
    decreases two.len(),
{
    if two.len() == 0 {
        assert(one + two =~= one);
        assert(leaves(one) + leaves(two) =~= leaves(one));
    } else {
        assert((one + two).drop_last() =~= one + two.drop_last());
        assert((one + two).last() == two.last());
        leaves_of_both(one, two.drop_last());
        assert(leaves(one + two) =~= leaves(one) + leaves(two));
    }
}

/// The leaves a tree is written with are its entries.
pub(crate) proof fn a_tree_is_written_with_its_entries(plant: Plant)
    ensures
        leaves(plant.written()) == plant.entries(),
    decreases plant,
{
    reveal_with_fuel(leaves, 2);
    match plant {
        Plant::Fork(byte, bit, left, right) => {
            a_tree_is_written_with_its_entries(*left);
            a_tree_is_written_with_its_entries(*right);
            let head = seq![Mark::Fork(byte, bit)];
            leaves_of_both(head, left.written());
            leaves_of_both(head + left.written(), right.written());
            assert(leaves(head) =~= Seq::<Entry>::empty());
            assert(leaves(plant.written()) =~= plant.entries());
        }
        _ => {
            assert(plant.written().drop_last() =~= Seq::<Mark>::empty());
            assert(leaves(plant.written()) =~= plant.entries());
        }
    }
}

/// How the trees on a stack are written, the last one's first.
pub(crate) open spec fn piled(stack: Seq<Plant>) -> Seq<Mark>
    decreases stack.len(),
{
    if stack.len() == 0 {
        seq![]
    } else {
        stack.last().written() + piled(stack.drop_last())
    }
}

/// Putting a tree on a stack writes it first.
pub(crate) proof fn piling_writes_first(stack: Seq<Plant>, top: Plant)
    ensures
        piled(stack.push(top)) == top.written() + piled(stack),
{
    assert(stack.push(top).drop_last() =~= stack);
}

/// A branch over the two trees on top of a stack writes itself, then what
/// they wrote.
pub(crate) proof fn a_branch_writes_both(stack: Seq<Plant>, byte: int, bit: int)
    requires
        stack.len() >= 2,
    ensures
        ({
            let (left, right) = (stack.last(), stack[stack.len() - 2]);
            let below = stack.drop_last().drop_last();
            piled(below.push(Plant::Fork(byte, bit, Box::new(left), Box::new(right))))
                == seq![Mark::Fork(byte, bit)] + piled(stack)
        }),
{
    let (left, right) = (stack.last(), stack[stack.len() - 2]);
    let below = stack.drop_last().drop_last();
    let fork = Plant::Fork(byte, bit, Box::new(left), Box::new(right));
    piling_writes_first(below, fork);
    assert(stack.drop_last().last() == right);
    assert(piled(stack.drop_last()) == right.written() + piled(below));
    assert(piled(stack) == left.written() + (right.written() + piled(below)));
    assert(fork.written() + piled(below) =~= seq![Mark::Fork(byte, bit)] + piled(stack));
}

} // verus!
