//! Climbing from some leaves of a [`Dense`](super::Dense) tree to its
//! root, as checking [`Branches`](super::Branches) does, and the proof
//! that what climbs to a tree's root is that tree's.
//!
//! Verus takes the hashes as functions of their inputs it knows nothing
//! of. It proves that leaves which climb to the root of a tree are that
//! tree's, or that the climb hashed something to a hash of the tree's
//! made of something else: a collision in BLAKE3, held by whoever made
//! the branches.

use std::collections::BTreeMap;
use std::sync::LazyLock;

#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

use crate::merkle::{Digest, Invalid};

/// The context of a branch's hash: its two children.
const FORK: &str = "oleaph-crypto 2026-12 dense fork";
/// The context of the root's hash: the count of leaves and the top.
const ROOT: &str = "oleaph-crypto 2026-12 dense root";
/// The context of the hash of a place past the last leaf.
const VOID: &str = "oleaph-crypto 2026-12 dense void";

static FORK_HASHER: LazyLock<blake3::Hasher> =
    LazyLock::new(|| blake3::Hasher::new_derive_key(FORK));
static ROOT_HASHER: LazyLock<blake3::Hasher> =
    LazyLock::new(|| blake3::Hasher::new_derive_key(ROOT));

/// The hash of a subtree past the last leaf, at each level: a void at
/// the bottom, and a branch of two of the level below above it.
static VOIDS: LazyLock<Vec<Digest>> = LazyLock::new(|| {
    let bottom = Digest::new(*blake3::Hasher::new_derive_key(VOID).finalize().as_bytes());
    std::iter::successors(Some(bottom), |&below| Some(fork(below, below)))
        .take(super::LEVELS)
        .collect()
});

verus! {

/// The hash of a branch over `left` and `right`, in proofs.
pub(super) uninterp spec fn fork_of(left: Digest, right: Digest) -> Digest;

/// The root over `count` leaves and the top `top`, in proofs.
pub(super) uninterp spec fn rooted_of(count: int, top: Digest) -> Digest;

/// The hash of a subtree past the last leaf at `level`, in proofs.
pub(super) uninterp spec fn void_of(level: nat) -> Digest;

/// The hash of a branch over `left` and `right`. Trusted: it is where the
/// two meet the hasher.
#[verifier::external_body]
pub(super) fn fork(left: Digest, right: Digest) -> (hash: Digest)
    ensures
        hash == fork_of(left, right),
{
    let mut hasher = blake3::Hasher::clone(&FORK_HASHER);
    let _hasher = hasher.update(left.as_bytes()).update(right.as_bytes());
    Digest::new(*hasher.finalize().as_bytes())
}

/// The root of a tree of `count` leaves whose top is `top`. Trusted, as
/// [`fork`] is.
#[verifier::external_body]
pub(super) fn rooted(count: u32, top: Digest) -> (hash: Digest)
    ensures
        hash == rooted_of(count as int, top),
{
    let mut hasher = blake3::Hasher::clone(&ROOT_HASHER);
    let _hasher = hasher.update(&count.to_le_bytes()).update(top.as_bytes());
    Digest::new(*hasher.finalize().as_bytes())
}

/// The hash of a subtree past the last leaf at `level`. Trusted, as
/// [`fork`] is.
#[verifier::external_body]
pub(super) fn void(level: usize) -> (hash: Digest)
    ensures
        hash == void_of(level as nat),
{
    VOIDS.get(level).copied().unwrap_or(Digest::new([0; 32]))
}

/// Half of `length`, rounded up: the length of the level above, in
/// proofs.
spec fn half(length: int) -> int {
    (length + 1) / 2
}

/// The length of the level `level` of a tree of `count` leaves, in proofs.
spec fn span(count: int, level: nat) -> int
    decreases level,
{
    if level == 0 {
        count
    } else {
        half(span(count, (level - 1) as nat))
    }
}

/// How many levels are above one of `length` places, in proofs.
spec fn height(length: int) -> nat
    decreases length,
{
    if length <= 1 {
        0
    } else {
        1 + height(half(length))
    }
}

/// The hash at place `at` of the level `level` of the tree over `leaves`,
/// in proofs.
spec fn node(leaves: Seq<Digest>, level: nat, at: int) -> Digest
    decreases level,
{
    if !(0 <= at < span(leaves.len() as int, level)) {
        void_of(level)
    } else if level == 0 {
        leaves[at]
    } else {
        let below = (level - 1) as nat;
        fork_of(node(leaves, below, 2 * at), node(leaves, below, 2 * at + 1))
    }
}

/// The root of the tree over `leaves`, in proofs.
pub(super) closed spec fn root_of(leaves: Seq<Digest>) -> Digest {
    let count = leaves.len() as int;
    rooted_of(count, node(leaves, height(count), 0))
}

/// A branch a climb hashes, in proofs: its place in the level above, and
/// its two children.
#[cfg(verus_keep_ghost)]
ghost struct Branch {
    above: int,
    left: Digest,
    right: Digest,
}

#[cfg(verus_keep_ghost)]
impl Branch {
    /// Its place and hash.
    spec fn lifted(self) -> (u64, Digest) {
        (self.above as u64, fork_of(self.left, self.right))
    }

    /// Whether it hashes to what the tree over `leaves` has in its place,
    /// a level above `level`, from other children than that tree's.
    spec fn collides(self, leaves: Seq<Digest>, level: nat) -> bool {
        let left = node(leaves, level, 2 * self.above);
        let right = node(leaves, level, 2 * self.above + 1);
        fork_of(self.left, self.right) == fork_of(left, right) && !(self.left == left && self.right == right)
    }
}

/// A place and its hash, known on the way up.
type Known = (u64, Digest);

/// The branches over the places `known`, of a level `level` up with
/// `length` places, and the hashes left of `beside`, in proofs: a place
/// beside a known one is known too, or past the level's end, or the next
/// of `beside`, of which there may be too few.
spec fn paired(known: Seq<Known>, beside: Seq<Digest>, level: nat, length: int) -> Option<(Seq<Branch>, Seq<Digest>)>
    decreases known.len(),
{
    if known.len() == 0 {
        Some((seq![], beside))
    } else {
        let (at, hash) = known[0];
        let above = at as int / 2;
        if at % 2 == 1 {
            if beside.len() == 0 {
                None
            } else {
                first(Branch { above, left: beside[0], right: hash }, paired(known.skip(1), beside.skip(1), level, length))
            }
        } else if known.len() > 1 && known[1].0 == at + 1 {
            first(Branch { above, left: hash, right: known[1].1 }, paired(known.skip(2), beside, level, length))
        } else if at + 1 < length {
            if beside.len() == 0 {
                None
            } else {
                first(Branch { above, left: hash, right: beside[0] }, paired(known.skip(1), beside.skip(1), level, length))
            }
        } else {
            first(Branch { above, left: hash, right: void_of(level) }, paired(known.skip(1), beside, level, length))
        }
    }
}

/// `branch`, then the branches of `rest`, in proofs.
spec fn first(branch: Branch, rest: Option<(Seq<Branch>, Seq<Digest>)>) -> Option<(Seq<Branch>, Seq<Digest>)> {
    after(seq![branch], rest)
}

/// `done`, then the branches of `rest`, in proofs.
spec fn after(done: Seq<Branch>, rest: Option<(Seq<Branch>, Seq<Digest>)>) -> Option<(Seq<Branch>, Seq<Digest>)> {
    match rest {
        None => None,
        Some((branches, beside)) => Some((done + branches, beside)),
    }
}

/// The places and hashes of `branches`, in proofs.
spec fn lifted(branches: Seq<Branch>) -> Seq<Known> {
    branches.map_values(|branch: Branch| branch.lifted())
}

/// What a climb from `known` ends with at the top, and the hashes left of
/// `beside`, in proofs.
spec fn climbed(known: Seq<Known>, beside: Seq<Digest>, level: nat, length: int) -> Option<(Seq<Known>, Seq<Digest>)>
    decreases length,
{
    if length <= 1 {
        Some((known, beside))
    } else {
        match paired(known, beside, level, length) {
            None => None,
            Some((branches, rest)) => climbed(lifted(branches), rest, level + 1, half(length)),
        }
    }
}

/// Whether a branch on the climb from `known` collides with the tree over
/// `leaves`, in proofs.
spec fn strays(known: Seq<Known>, beside: Seq<Digest>, level: nat, length: int, leaves: Seq<Digest>) -> bool
    decreases length,
{
    length > 1 && match paired(known, beside, level, length) {
        None => false,
        Some((branches, rest)) => {
            ||| exists|place: int| 0 <= place < branches.len() && (#[trigger] branches[place]).collides(leaves, level)
            ||| strays(lifted(branches), rest, level + 1, half(length), leaves)
        },
    }
}

/// Whether the climb from `known` to the root over `count` leaves, by
/// `beside`, holds a collision with the tree over `leaves`, in proofs: at
/// a branch, or at the root itself.
spec fn collides(known: Seq<Known>, beside: Seq<Digest>, count: int, leaves: Seq<Digest>) -> bool {
    ||| strays(known, beside, 0, count, leaves)
    ||| climbed(known, beside, 0, count) matches Some((ends, _)) && {
        let theirs = node(leaves, height(leaves.len() as int), 0);
        let top = if count == 0 { void_of(0) } else { ends[0].1 };
        rooted_of(count, top) == rooted_of(leaves.len() as int, theirs) && !(count == leaves.len() && top == theirs)
    }
}

/// Whether each place `known` of a level of `length` is one of it, in
/// proofs.
spec fn within(known: Seq<Known>, length: int) -> bool {
    forall|place: int| 0 <= place < known.len() ==> (#[trigger] known[place]).0 < length
}

/// Whether `known` holds the hashes of the tree over `leaves` at `level`,
/// in proofs.
spec fn agrees(known: Seq<Known>, leaves: Seq<Digest>, level: nat) -> bool {
    forall|place: int|
        0 <= place < known.len() ==> (#[trigger] known[place]).1 == node(leaves, level, known[place].0 as int)
}

/// `leaves` in the order of their numbers, in proofs.
uninterp spec fn listing(leaves: Map<u32, Digest>) -> Seq<Known>;

/// `leaves` in the order of their numbers. Trusted: that a map gives each
/// of its entries once, in order.
#[verifier::external_body]
fn listed(leaves: &BTreeMap<u32, Digest>) -> (list: Vec<Known>)
    ensures
        list@ == listing(leaves@),
        forall|number: u32| #[trigger] leaves@.contains_key(number)
            ==> list@.contains((number as u64, leaves@[number])),
{
    leaves
        .iter()
        .map(|(&number, &hash)| (u64::from(number), hash))
        .collect()
}

/// Whether `leaves`, by number, are shown by the branches `beside` to be
/// of the tree of `count` leaves whose root is `root`, in proofs: they are
/// that of every tree of that root, unless the climb and the tree hold a
/// collision in BLAKE3.
pub(super) closed spec fn shown(beside: Seq<Digest>, root: Digest, count: u32, leaves: Map<u32, Digest>) -> bool {
    forall|whole: Seq<Digest>| #[trigger] root_of(whole) == root ==> {
        ||| {
            &&& whole.len() == count
            &&& forall|number: u32| #[trigger] leaves.contains_key(number)
                ==> number < count && leaves[number] == whole[number as int]
        }
        ||| collides(listing(leaves), beside, count as int, whole)
    }
}

/// Climbs from `leaves` to the root over `count` leaves by the hashes
/// `beside`, and checks that it is `root`: see
/// [`Branches::verify`](super::Branches::verify).
#[expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "Verus proves the places in range and the sums below 2^33"
)]
pub(super) fn climb(beside: &[Digest], root: Digest, count: u32, leaves: &BTreeMap<u32, Digest>) -> (checked: Result<(), Invalid>)
    ensures
        checked is Ok ==> shown(beside@, root, count, leaves@),
{
    let mut known = listed(leaves);
    let mut length = u64::from(count);
    let mut place: usize = 0;
    while place < known.len()
        invariant
            place <= known@.len(),
            length == count,
            forall|before: int| 0 <= before < place ==> (#[trigger] known@[before]).0 < length,
        decreases known.len() - place,
    {
        if known[place].0 >= length {
            return Err(Invalid::Shape);
        }
        place += 1;
    }
    let ghost start = known@;
    let mut used: usize = 0;
    let mut level: usize = 0;
    proof {
        assert(beside@.skip(0) =~= beside@);
    }
    while length > 1
        invariant
            used <= beside@.len(),
            level + length <= u32::MAX,
            within(known@, length as int),
            count == 0 ==> length == 0,
            count > 0 ==> length > 0,
            climbed(start, beside@, 0, count as int)
                == climbed(known@, beside@.skip(used as int), level as nat, length as int),
            forall|whole: Seq<Digest>| strays(known@, beside@.skip(used as int), level as nat, length as int, whole)
                ==> #[trigger] strays(start, beside@, 0, count as int, whole),
        decreases length,
    {
        let (above, more) = rise(known.as_slice(), beside, used, level, length)?;
        known = above;
        used = more;
        assert(length >> 1 == length / 2) by (bit_vector);
        length -= length >> 1;
        level += 1;
    }
    if used != beside.len() {
        return Err(Invalid::Shape);
    }
    let top = if known.len() == 1 {
        known[0].1
    } else if count == 0 {
        void(0)
    } else {
        return Err(Invalid::Shape);
    };
    if !rooted(count, top).is(root) {
        return Err(Invalid::Root);
    }
    proof {
        assert(climbed(known@, beside@.skip(used as int), level as nat, length as int)
            == Some((known@, beside@.skip(used as int))));
        assert forall|whole: Seq<Digest>| #[trigger] root_of(whole) == root && !collides(start, beside@, count as int, whole)
            implies whole.len() == count && forall|number: u32| #[trigger] leaves@.contains_key(number)
                ==> number < count && leaves@[number] == whole[number as int] by {
            assert(whole.len() == count);
            if count > 0 {
                a_climb_to_its_root_is_the_trees(start, beside@, whole);
            }
            assert forall|number: u32| #[trigger] leaves@.contains_key(number)
                implies number < count && leaves@[number] == whole[number as int] by {
                let entry = (number as u64, leaves@[number]);
                assert(start.contains(entry));
                let at = choose|at: int| 0 <= at < start.len() && start[at] == entry;
                assert(start[at].0 < count);
                assert(start[at].1 == node(whole, 0, start[at].0 as int));
            }
        }
    }
    Ok(())
}

/// A level of the climb: the places above `known`, of the level `level` up
/// with `length` places, and how many of `beside` are used up once the ones
/// from `used` on have filled in.
#[expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "Verus proves the places in range"
)]
fn rise(known: &[Known], beside: &[Digest], used: usize, level: usize, length: u64) -> (risen: Result<(Vec<Known>, usize), Invalid>)
    requires
        used <= beside@.len(),
        within(known@, length as int),
        1 < length <= u32::MAX,
    ensures
        risen matches Ok((above, more)) ==> {
            &&& more <= beside@.len()
            &&& within(above@, half(length as int))
            &&& paired(known@, beside@.skip(used as int), level as nat, length as int) matches Some((branches, rest))
                && above@ == lifted(branches) && rest == beside@.skip(more as int)
        },
{
    let mut above = Vec::with_capacity(known.len());
    let mut used = used;
    let ghost from = used as int;
    let mut place: usize = 0;
    let ghost mut done: Seq<Branch> = seq![];
    proof {
        assert(known@.skip(0) =~= known@);
        let whole = paired(known@, beside@.skip(from), level as nat, length as int);
        if let Some((branches, _)) = whole {
            assert(done + branches =~= branches);
        }
    }
    while place < known.len()
        invariant
            place <= known@.len(),
            used <= beside@.len(),
            within(known@, length as int),
            within(above@, half(length as int)),
            1 < length <= u32::MAX,
            above@ == lifted(done),
            paired(known@, beside@.skip(from), level as nat, length as int)
                == after(done, paired(known@.skip(place as int), beside@.skip(used as int), level as nat, length as int)),
        decreases known.len() - place,
    {
        let (at, hash) = known[place];
        let ghost rest = known@.skip(place as int);
        let ghost left = beside@.skip(used as int);
        proof {
            assert(rest[0] == known@[place as int]);
            assert(rest.skip(1) =~= known@.skip(place + 1));
            if place + 1 < known@.len() {
                assert(rest[1] == known@[place + 1]);
                assert(rest.skip(2) =~= known@.skip(place + 2));
            }
            if used < beside@.len() {
                assert(left[0] == beside@[used as int]);
                assert(left.skip(1) =~= beside@.skip(used + 1));
            }
        }
        place += 1;
        let (one, other) = if at % 2 == 1 {
            if used == beside.len() {
                return Err(Invalid::Shape);
            }
            let other = beside[used];
            used += 1;
            (other, hash)
        } else if place < known.len() && known[place].0 == at + 1 {
            place += 1;
            (hash, known[place - 1].1)
        } else if at + 1 < length {
            if used == beside.len() {
                return Err(Invalid::Shape);
            }
            let other = beside[used];
            used += 1;
            (hash, other)
        } else {
            (hash, void(level))
        };
        proof {
            let branch = Branch { above: at as int / 2, left: one, right: other };
            let more = paired(known@.skip(place as int), beside@.skip(used as int), level as nat, length as int);
            assert(paired(rest, left, level as nat, length as int) == first(branch, more));
            if let Some((branches, _)) = more {
                assert(done + (seq![branch] + branches) =~= done.push(branch) + branches);
            }
            assert(at >> 1 == at / 2) by (bit_vector);
            assert(above@.push(branch.lifted()) =~= lifted(done.push(branch)));
            done = done.push(branch);
        }
        above.push((at >> 1, fork(one, other)));
    }
    proof {
        assert(known@.skip(place as int).len() == 0);
        assert(done + Seq::<Branch>::empty() =~= done);
    }
    Ok((above, used))
}

/// The branches over places of a level of `length` are places of the one
/// above it.
proof fn branches_are_within(known: Seq<Known>, beside: Seq<Digest>, level: nat, length: int)
    requires
        within(known, length),
        length <= u32::MAX,
    ensures
        paired(known, beside, level, length) matches Some((branches, _))
            ==> forall|place: int| 0 <= place < branches.len()
                ==> 0 <= (#[trigger] branches[place]).above < half(length),
    decreases known.len(),
{
    if known.len() > 0 {
        assert(known[0].0 < length);
        branches_are_within(known.skip(1), beside, level, length);
        branches_are_within(known.skip(1), beside.skip(1), level, length);
        if known.len() > 1 {
            branches_are_within(known.skip(2), beside, level, length);
        }
    }
}

/// Places whose branches are all of the tree over `leaves` hold that
/// tree's own hashes.
proof fn children_are_the_trees(known: Seq<Known>, beside: Seq<Digest>, level: nat, leaves: Seq<Digest>)
    requires
        paired(known, beside, level, span(leaves.len() as int, level)) matches Some((branches, _))
            && forall|place: int| 0 <= place < branches.len() ==> {
                let branch = #[trigger] branches[place];
                &&& branch.left == node(leaves, level, 2 * branch.above)
                &&& branch.right == node(leaves, level, 2 * branch.above + 1)
            },
    ensures
        agrees(known, leaves, level),
    decreases known.len(),
{
    if known.len() > 0 {
        let length = span(leaves.len() as int, level);
        let branches = paired(known, beside, level, length)->Some_0.0;
        let at = known[0].0;
        let pair = at % 2 == 0 && known.len() > 1 && known[1].0 == at + 1;
        let taken = if pair { 2int } else { 1 };
        let used = if pair || (at % 2 == 0 && at + 1 >= length) { beside } else { beside.skip(1) };
        let rest = paired(known.skip(taken), used, level, length)->Some_0.0;
        assert(branches == seq![branches[0]] + rest);
        assert forall|place: int| 0 <= place < rest.len() implies {
            let branch = #[trigger] rest[place];
            &&& branch.left == node(leaves, level, 2 * branch.above)
            &&& branch.right == node(leaves, level, 2 * branch.above + 1)
        } by {
            assert(rest[place] == branches[place + 1]);
        }
        children_are_the_trees(known.skip(taken), used, level, leaves);
        assert forall|place: int| 0 <= place < known.len()
            implies (#[trigger] known[place]).1 == node(leaves, level, known[place].0 as int) by {
            if place >= taken {
                assert(known.skip(taken)[place - taken] == known[place]);
            }
        }
    }
}

/// What climbs to the hashes of a tree, with no collision on the way, is
/// that tree's.
proof fn climb_agrees(known: Seq<Known>, beside: Seq<Digest>, level: nat, leaves: Seq<Digest>)
    requires
        leaves.len() <= u32::MAX,
        within(known, span(leaves.len() as int, level)),
        climbed(known, beside, level, span(leaves.len() as int, level)) matches Some((ends, _))
            && agrees(ends, leaves, level + height(span(leaves.len() as int, level))),
        !strays(known, beside, level, span(leaves.len() as int, level), leaves),
    ensures
        agrees(known, leaves, level),
    decreases span(leaves.len() as int, level),
{
    let length = span(leaves.len() as int, level);
    spans_shrink(leaves.len() as int, level);
    if length > 1 {
        let (branches, rest) = paired(known, beside, level, length)->Some_0;
        let above = lifted(branches);
        branches_are_within(known, beside, level, length);
        assert(span(leaves.len() as int, level + 1) == half(length));
        climb_agrees(above, rest, level + 1, leaves);
        assert forall|place: int| 0 <= place < branches.len() implies {
            let branch = #[trigger] branches[place];
            &&& branch.left == node(leaves, level, 2 * branch.above)
            &&& branch.right == node(leaves, level, 2 * branch.above + 1)
        } by {
            assert(above[place] == branches[place].lifted());
            assert(!branches[place].collides(leaves, level));
        }
        children_are_the_trees(known, beside, level, leaves);
    }
}

/// A climb that ends in the top of a tree, with no collision on the way,
/// is that tree's.
proof fn a_climb_to_its_root_is_the_trees(known: Seq<Known>, beside: Seq<Digest>, leaves: Seq<Digest>)
    requires
        0 < leaves.len() <= u32::MAX,
        within(known, leaves.len() as int),
        climbed(known, beside, 0, leaves.len() as int) matches Some((ends, _))
            && ends.len() == 1 && ends[0].0 == 0
            && ends[0].1 == node(leaves, height(leaves.len() as int), 0),
        !strays(known, beside, 0, leaves.len() as int, leaves),
    ensures
        agrees(known, leaves, 0),
{
    climb_agrees(known, beside, 0, leaves);
}

/// No level is longer than the leaves.
proof fn spans_shrink(count: int, level: nat)
    requires
        0 <= count,
    ensures
        0 <= span(count, level) <= count,
    decreases level,
{
    if level > 0 {
        spans_shrink(count, (level - 1) as nat);
    }
}

} // verus!
