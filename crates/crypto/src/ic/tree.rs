//! The Internet Computer's hash trees: a labelled tree whose root hash a
//! certificate signs, pruned to the paths a reader needs.
//!
//! Verus proves what a pruned tree is worth: a value it shows at a path is
//! at that path in the whole tree of the same hash, or the two trees hold
//! a collision in SHA-256 (`what_is_found_is_in_the_whole_tree`).

use core::cmp::Ordering;

use sha2::{Digest as _, Sha256};
#[cfg(not(feature = "verify"))]
use verus_builtin_macros::verus;
#[cfg(feature = "verify")]
use vstd::prelude::*;

use crate::ic::cbor::{Item, Malformed};

verus! {

/// A hash tree, borrowing its labels and values from the CBOR it came
/// from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[verifier::external_derive]
pub(crate) enum HashTree<'a> {
    /// No children.
    Empty,
    /// Two subtrees side by side.
    Fork(Box<Self>, Box<Self>),
    /// A subtree under a label.
    Labeled(&'a [u8], Box<Self>),
    /// A value.
    Leaf(&'a [u8]),
    /// A subtree left out, by its root hash.
    Pruned(&'a [u8; 32]),
}

/// What a path leads to in a tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[verifier::external_derive]
pub(crate) enum Lookup<'t> {
    /// The value there.
    Found(&'t [u8]),
    /// Nothing is there.
    Absent,
    /// A pruned subtree hides whether something is there.
    Unknown,
    /// The path ends at a subtree, not at a value.
    Error,
}

/// What a node of a tree hashes, in proofs. Each kind has a separator of
/// its own, which starts with its length, and the hashes are 32 bytes
/// each: the bytes hashed tell all of this.
#[cfg(verus_keep_ghost)]
ghost enum Input {
    /// No children.
    Empty,
    /// The hashes of two subtrees.
    Fork([u8; 32], [u8; 32]),
    /// A label, and the hash of what is under it.
    Labeled(Seq<u8>, [u8; 32]),
    /// A value.
    Leaf(Seq<u8>),
}

/// SHA-256 of what a node hashes, in proofs, of which nothing is known.
uninterp spec fn sha256(input: Input) -> [u8; 32];

/// The labels of `path`, in proofs.
pub(crate) open spec fn labels(path: Seq<&[u8]>) -> Seq<Seq<u8>> {
    path.map_values(|label: &[u8]| label@)
}

/// `path` without its first label, and that label. Trusted, as Verus has
/// no specification of `split_first`.
#[verifier::external_body]
const fn stepped<'p, 'l>(path: &'p [&'l [u8]]) -> (step: Option<(&'l [u8], &'p [&'l [u8]])>)
    ensures
        match step {
            None => path@.len() == 0,
            Some((label, rest)) => path@.len() > 0 && label == path@[0] && rest@ == path@.skip(1),
        },
{
    match path.split_first() {
        Some((label, rest)) => Some((label, rest)),
        None => None,
    }
}

/// Whether two labels are the same. Trusted, as Verus has no specification
/// of the comparison of slices.
#[verifier::external_body]
fn same(one: &[u8], other: &[u8]) -> (same: bool)
    ensures
        same == (one@ == other@),
{
    one == other
}

impl<'a> HashTree<'a> {
    /// Reads a tree from its CBOR: `[0]`, `[1, left, right]`,
    /// `[2, label, subtree]`, `[3, value]` or `[4, hash]`.
    #[verifier::external]
    pub(crate) fn from_item(item: Item<'a>) -> Result<Self, Malformed> {
        let mut items = item.into_items()?.into_iter();
        let tag = items.next().ok_or(Malformed)?;
        let mut next = || items.next().ok_or(Malformed);
        let tree = match tag {
            Item::Unsigned(0) => Self::Empty,
            Item::Unsigned(1) => Self::Fork(
                Box::new(Self::from_item(next()?)?),
                Box::new(Self::from_item(next()?)?),
            ),
            Item::Unsigned(2) => {
                Self::Labeled(next()?.bytes()?, Box::new(Self::from_item(next()?)?))
            }
            Item::Unsigned(3) => Self::Leaf(next()?.bytes()?),
            Item::Unsigned(4) => Self::Pruned(next()?.bytes()?.try_into().map_err(|_| Malformed)?),
            Item::Unsigned(_)
            | Item::Bytes(_)
            | Item::Text(_)
            | Item::Array(_)
            | Item::Map(_)
            | Item::Tag(..) => return Err(Malformed),
        };
        if items.next().is_some() {
            return Err(Malformed);
        }
        Ok(tree)
    }

    /// What its root hashes, unless it was pruned, in proofs.
    spec fn input(self) -> Input
        decreases self, 0nat,
    {
        match self {
            Self::Empty | Self::Pruned(_) => Input::Empty,
            Self::Fork(left, right) => Input::Fork(left.hash(), right.hash()),
            Self::Labeled(label, subtree) => Input::Labeled(label@, subtree.hash()),
            Self::Leaf(value) => Input::Leaf(value@),
        }
    }

    /// Its root hash, in proofs.
    pub(crate) closed spec fn hash(self) -> [u8; 32]
        decreases self, 1nat,
    {
        match self {
            Self::Pruned(hash) => *hash,
            _ => sha256(self.input()),
        }
    }

    /// Whether no part of it is pruned, in proofs.
    pub(crate) closed spec fn is_whole(self) -> bool
        decreases self,
    {
        match self {
            Self::Empty | Self::Leaf(_) => true,
            Self::Pruned(_) => false,
            Self::Fork(left, right) => left.is_whole() && right.is_whole(),
            Self::Labeled(_, subtree) => subtree.is_whole(),
        }
    }

    /// Whether `subtree` is under `label` among its children, in proofs.
    spec fn has(self, label: Seq<u8>, subtree: Self) -> bool
        decreases self,
    {
        match self {
            Self::Empty | Self::Leaf(_) | Self::Pruned(_) => false,
            Self::Fork(left, right) => left.has(label, subtree) || right.has(label, subtree),
            Self::Labeled(own, under) => own@ == label && *under == subtree,
        }
    }

    /// Whether `path` leads to `end` in it, in proofs.
    pub(crate) closed spec fn leads(self, path: Seq<Seq<u8>>, end: Self) -> bool
        decreases path.len(),
    {
        if path.len() == 0 {
            self == end
        } else {
            exists|subtree: Self| #[trigger] self.has(path[0], subtree) && subtree.leads(path.skip(1), end)
        }
    }

    /// Whether it holds `value` at `path`, in proofs.
    pub(crate) closed spec fn holds(self, path: Seq<Seq<u8>>, value: Seq<u8>) -> bool {
        exists|leaf: &[u8]| leaf@ == value && #[trigger] self.leads(path, HashTree::Leaf(leaf))
    }

    /// Whether it holds `value` directly under one of its labels, in
    /// proofs.
    pub(crate) closed spec fn lists(self, value: Seq<u8>) -> bool {
        exists|label: Seq<u8>| self.holds(seq![label], value)
    }

    /// Whether, in the same place of it and of `whole`, two different
    /// inputs have one hash, in proofs.
    pub(crate) closed spec fn collides(self, whole: Self) -> bool
        decreases self,
    {
        &&& !(self is Pruned)
        &&& self.hash() == whole.hash()
        &&& {
            ||| self.input() != whole.input()
            ||| match (self, whole) {
                (Self::Fork(left, right), HashTree::Fork(its_left, its_right)) =>
                    left.collides(*its_left) || right.collides(*its_right),
                (Self::Labeled(_, under), HashTree::Labeled(_, its)) => under.collides(*its),
                _ => false,
            }
        }
    }

    /// The root hash, which commits to the whole tree, pruned parts
    /// included.
    pub(crate) fn digest(&self) -> (digest: [u8; 32])
        ensures
            digest == self.hash(),
        decreases self,
    {
        match self {
            Self::Empty => hash_of_empty(),
            Self::Fork(left, right) => hash_of_fork(&left.digest(), &right.digest()),
            Self::Labeled(label, subtree) => hash_of_labeled(label, &subtree.digest()),
            Self::Leaf(value) => hash_of_leaf(value),
            Self::Pruned(digest) => **digest,
        }
    }

    /// What `path` leads to.
    pub(crate) fn lookup(&self, path: &[&[u8]]) -> (found: Lookup<'_>)
        ensures
            found matches Lookup::Found(value) ==> self.holds(labels(path@), value@),
        decreases path@.len(),
    {
        let Some((label, rest)) = stepped(path) else {
            return match self {
                Self::Empty => Lookup::Absent,
                Self::Leaf(value) => {
                    assert(self.leads(labels(path@), HashTree::Leaf(value)));
                    Lookup::Found(value)
                },
                Self::Pruned(_) => Lookup::Unknown,
                Self::Labeled(..) | Self::Fork(..) => Lookup::Error,
            };
        };
        let Some(subtree) = self.find(label) else {
            return self.missing(label);
        };
        let found = subtree.lookup(rest);
        proof {
            assert(labels(path@).skip(1) =~= labels(rest@));
            if let Lookup::Found(value) = found {
                let leaf = choose|leaf: &[u8]| leaf@ == value@ && #[trigger] subtree.leads(labels(rest@), HashTree::Leaf(leaf));
                assert(self.has(labels(path@)[0], *subtree));
                assert(self.leads(labels(path@), HashTree::Leaf(leaf)));
            }
        }
        found
    }

    /// The subtree that `path` leads to, if the tree shows it.
    pub(crate) fn subtree(&self, path: &[&[u8]]) -> (found: Option<&Self>)
        ensures
            found matches Some(end) ==> self.leads(labels(path@), *end),
        decreases path@.len(),
    {
        let Some((label, rest)) = stepped(path) else {
            return Some(self);
        };
        let subtree = self.find(label)?;
        let found = subtree.subtree(rest);
        proof {
            assert(labels(path@).skip(1) =~= labels(rest@));
            assert(self.has(labels(path@)[0], *subtree));
        }
        found
    }

    /// The values directly under this subtree's labels, in order.
    pub(crate) fn leaves(&self) -> (values: Vec<&'a [u8]>)
        ensures
            forall|at: int| 0 <= at < values@.len() ==> self.lists((#[trigger] values@[at])@),
        decreases self,
    {
        match self {
            Self::Empty | Self::Leaf(_) | Self::Pruned(_) => Vec::new(),
            Self::Fork(left, right) => {
                let mut values = left.leaves();
                let mut more = right.leaves();
                proof {
                    a_fork_lists_what_its_subtrees_do(*self);
                }
                let ghost (ours, theirs) = (values@, more@);
                values.append(&mut more);
                assert forall|at: int| 0 <= at < values@.len()
                    implies self.lists((#[trigger] values@[at])@) by {
                    if at < ours.len() {
                        assert(values@[at] == ours[at]);
                    } else {
                        assert(values@[at] == theirs[at - ours.len()]);
                    }
                }
                values
            },
            Self::Labeled(_, subtree) => match &**subtree {
                Self::Leaf(value) => {
                    proof {
                        a_labeled_leaf_is_held(*self);
                    }
                    let values = vec![*value];
                    assert(values@ =~= seq![*value]);
                    values
                },
                Self::Empty | Self::Fork(..) | Self::Labeled(..) | Self::Pruned(_) => Vec::new(),
            },
        }
    }

    /// The child under `label`, if the tree shows one: the first.
    fn find(&self, label: &[u8]) -> (found: Option<&Self>)
        ensures
            found matches Some(subtree) ==> self.has(label@, *subtree),
        decreases self,
    {
        match self {
            Self::Labeled(own, subtree) if same(own, label) => Some(subtree),
            Self::Empty | Self::Leaf(_) | Self::Pruned(_) | Self::Labeled(..) => None,
            Self::Fork(left, right) => {
                let found = left.find(label);
                if found.is_some() {
                    return found;
                }
                right.find(label)
            },
        }
    }

    /// What a lookup of `label`, which no child is under, says: whether
    /// the children rule it out.
    #[verifier::external_body]
    fn missing(&self, label: &[u8]) -> (found: Lookup<'_>)
        ensures
            !(found is Found),
    {
        let children = self.children();
        let order = |tree: &&Self| tree.label().map(|found| found.cmp(label));
        let absent = match children.as_slice() {
            [] | [Self::Leaf(_)] => true,
            [first, .., last] | [first @ last] => {
                order(first) == Some(Ordering::Greater)
                    || order(last) == Some(Ordering::Less)
                    || children.windows(2).any(|pair| match pair {
                        [before, after] => {
                            (order(before), order(after))
                                == (Some(Ordering::Less), Some(Ordering::Greater))
                        }
                        _ => false,
                    })
            }
        };
        if absent {
            Lookup::Absent
        } else {
            Lookup::Unknown
        }
    }

    /// Whether it is a tree the Internet Computer would make: labels
    /// strictly increasing among siblings, and no leaf beside a label.
    #[verifier::external]
    pub(crate) fn is_well_formed(&self) -> bool {
        if matches!(self, Self::Leaf(_)) {
            return true;
        }
        let children = self.children();
        let labels = children.iter().filter_map(|child| child.label());
        let increasing = labels
            .clone()
            .zip(labels.skip(1))
            .all(|(before, after)| before < after);
        increasing
            && children.iter().all(|child| match child {
                Self::Labeled(_, subtree) => subtree.is_well_formed(),
                Self::Leaf(_) => false,
                Self::Empty | Self::Fork(..) | Self::Pruned(_) => true,
            })
    }

    /// Its label, if it is a labelled subtree.
    #[verifier::external]
    const fn label(&self) -> Option<&'a [u8]> {
        match self {
            Self::Labeled(label, _) => Some(label),
            Self::Empty | Self::Fork(..) | Self::Leaf(_) | Self::Pruned(_) => None,
        }
    }

    /// The node's children with the forks between them flattened away.
    #[verifier::external]
    fn children(&self) -> Vec<&Self> {
        let mut children = Vec::new();
        let mut pending = vec![self];
        while let Some(tree) = pending.pop() {
            match tree {
                Self::Empty => {}
                Self::Fork(left, right) => pending.extend([right.as_ref(), left.as_ref()]),
                Self::Labeled(..) | Self::Leaf(_) | Self::Pruned(_) => children.push(tree),
            }
        }
        children
    }
}

/// What a pruned tree holds at a path is there in the whole tree of the
/// same hash, unless the two hold a collision.
pub(crate) proof fn what_is_found_is_in_the_whole_tree<'a>(
    pruned: HashTree<'a>,
    whole: HashTree<'a>,
    path: Seq<Seq<u8>>,
    value: Seq<u8>,
)
    requires
        pruned.holds(path, value),
        pruned.hash() == whole.hash(),
        whole.is_whole(),
        !pruned.collides(whole),
    ensures
        whole.holds(path, value),
    decreases path.len(),
{
    let leaf = choose|leaf: &[u8]| leaf@ == value && #[trigger] pruned.leads(path, HashTree::Leaf(leaf));
    if path.len() == 0 {
        assert(whole.input() == Input::Leaf(value));
        let own = whole->Leaf_0;
        assert(whole.leads(path, HashTree::Leaf(own)));
    } else {
        let subtree = choose|subtree: HashTree<'a>|
            #[trigger] pruned.has(path[0], subtree) && subtree.leads(path.skip(1), HashTree::Leaf(leaf));
        let its = a_child_is_in_the_whole_tree(pruned, whole, path[0], subtree);
        assert(subtree.holds(path.skip(1), value));
        what_is_found_is_in_the_whole_tree(subtree, its, path.skip(1), value);
        let theirs = choose|theirs: &[u8]| theirs@ == value && #[trigger] its.leads(path.skip(1), HashTree::Leaf(theirs));
        assert(whole.leads(path, HashTree::Leaf(theirs)));
    }
}

/// A child a pruned tree shows stands for one of the whole tree, `its`.
proof fn a_child_is_in_the_whole_tree<'a>(
    pruned: HashTree<'a>,
    whole: HashTree<'a>,
    label: Seq<u8>,
    subtree: HashTree<'a>,
) -> (its: HashTree<'a>)
    requires
        pruned.has(label, subtree),
        pruned.hash() == whole.hash(),
        whole.is_whole(),
        !pruned.collides(whole),
    ensures
        whole.has(label, its),
        subtree.hash() == its.hash(),
        its.is_whole(),
        !subtree.collides(its),
    decreases pruned,
{
    assert(pruned.input() == whole.input());
    match (pruned, whole) {
        (HashTree::Labeled(_, _), HashTree::Labeled(_, under)) => *under,
        (HashTree::Fork(left, right), HashTree::Fork(its_left, its_right)) => {
            if left.has(label, subtree) {
                a_child_is_in_the_whole_tree(*left, *its_left, label, subtree)
            } else {
                a_child_is_in_the_whole_tree(*right, *its_right, label, subtree)
            }
        },
        _ => whole,
    }
}

/// A leaf under a label is held at that label.
proof fn a_labeled_leaf_is_held(tree: HashTree<'_>)
    ensures
        tree matches HashTree::Labeled(label, subtree)
            ==> (*subtree matches HashTree::Leaf(value) ==> tree.lists(value@)),
{
    if let HashTree::Labeled(label, subtree) = tree {
        if let HashTree::Leaf(value) = *subtree {
            let path = seq![label@];
            assert(tree.has(path[0], *subtree));
            assert(subtree.leads(path.skip(1), HashTree::Leaf(value)));
            assert(tree.leads(path, HashTree::Leaf(value)));
            assert(tree.holds(seq![label@], value@));
        }
    }
}

/// What either side of a fork holds under a label, the fork does.
proof fn a_fork_lists_what_its_subtrees_do(tree: HashTree<'_>)
    ensures
        tree matches HashTree::Fork(left, right)
            ==> forall|value: Seq<u8>| left.lists(value) || right.lists(value) ==> #[trigger] tree.lists(value),
{
    if let HashTree::Fork(left, right) = tree {
        assert forall|value: Seq<u8>| left.lists(value) || right.lists(value)
            implies #[trigger] tree.lists(value) by {
            let side = if left.lists(value) { *left } else { *right };
            let label = choose|label: Seq<u8>| side.holds(seq![label], value);
            let path = seq![label];
            let leaf = choose|leaf: &[u8]| leaf@ == value && #[trigger] side.leads(path, HashTree::Leaf(leaf));
            let under = choose|under: HashTree<'_>| #[trigger] side.has(path[0], under)
                && under.leads(path.skip(1), HashTree::Leaf(leaf));
            assert(tree.has(path[0], under));
            assert(tree.leads(path, HashTree::Leaf(leaf)));
            assert(tree.holds(seq![label], value));
        }
    }
}

/// The hash of a tree with no children. Trusted, as the three below are:
/// they are where the parts meet the hasher.
#[verifier::external_body]
fn hash_of_empty() -> (digest: [u8; 32])
    ensures
        digest == sha256(Input::Empty),
{
    hash(b"\x11ic-hashtree-empty", &[])
}

/// The hash of two subtrees side by side, of their hashes.
#[verifier::external_body]
fn hash_of_fork(left: &[u8; 32], right: &[u8; 32]) -> (digest: [u8; 32])
    ensures
        digest == sha256(Input::Fork(*left, *right)),
{
    hash(b"\x10ic-hashtree-fork", &[left, right])
}

/// The hash of a subtree under `label`, of its hash.
#[verifier::external_body]
fn hash_of_labeled(label: &[u8], subtree: &[u8; 32]) -> (digest: [u8; 32])
    ensures
        digest == sha256(Input::Labeled(label@, *subtree)),
{
    hash(b"\x13ic-hashtree-labeled", &[label, subtree])
}

/// The hash of a value.
#[verifier::external_body]
fn hash_of_leaf(value: &[u8]) -> (digest: [u8; 32])
    ensures
        digest == sha256(Input::Leaf(value@)),
{
    hash(b"\x10ic-hashtree-leaf", &[value])
}

} // verus!

/// SHA-256 of `separator` followed by `parts`.
fn hash(separator: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    parts
        .iter()
        .fold(Sha256::new().chain_update(separator), |hasher, part| {
            hasher.chain_update(part)
        })
        .finalize()
        .into()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::{HashTree, Lookup};
    use crate::ic::bls::tests::decode;
    use crate::ic::cbor::Item;
    use crate::ic::cbor::tests::{array, bytes, uint};

    /// Writes `tree` as CBOR.
    pub(crate) fn encode(tree: &HashTree<'_>) -> Vec<u8> {
        match tree {
            HashTree::Empty => array(&[uint(0)]),
            HashTree::Fork(left, right) => array(&[uint(1), encode(left), encode(right)]),
            HashTree::Labeled(label, subtree) => array(&[uint(2), bytes(label), encode(subtree)]),
            HashTree::Leaf(value) => array(&[uint(3), bytes(value)]),
            HashTree::Pruned(digest) => array(&[uint(4), bytes(digest.as_slice())]),
        }
    }

    pub(crate) fn fork<'a>(left: HashTree<'a>, right: HashTree<'a>) -> HashTree<'a> {
        HashTree::Fork(Box::new(left), Box::new(right))
    }

    pub(crate) fn labeled<'a>(label: &'a [u8], subtree: HashTree<'a>) -> HashTree<'a> {
        HashTree::Labeled(label, Box::new(subtree))
    }

    fn parse(cbor: &[u8]) -> HashTree<'_> {
        HashTree::from_item(Item::decode(cbor).unwrap()).unwrap()
    }

    // The example in the Internet Computer's interface specification,
    // "Encoding of certificates".
    const FULL: &str = concat!(
        "8301830183024161830183018302417882034568656c6c6f810083024179820345776f726c64",
        "83024162820344676f6f648301830241638100830241648203476d6f726e696e67"
    );
    const PRUNED: &str = concat!(
        "83018301830241618301820458201b4feff9bef8131788b0c9dc6dbad6e81e524249c879e9f1",
        "0f71ce3749f5a63883024179820345776f726c6483024162820458207b32ac0c6ba8ce35ac82",
        "c255fc7906f7fc130dab2a090f80fe12f9c2cae83ba6830182045820ec8324b8a1f1ac16bd2e",
        "806edba78006479c9877fed4eb464a25485465af601d830241648203476d6f726e696e67"
    );
    const ROOT: &str = "eb5c5b2195e62d996b84c9bcc8259d19a83786a2f59e0878cec84c811f669aa0";

    #[test]
    fn the_specification_s_example_hashes_as_it_says() {
        let full = decode(FULL);
        let pruned = decode(PRUNED);
        assert_eq!(parse(&full).digest().to_vec(), decode(ROOT), "full");
        assert_eq!(parse(&pruned).digest().to_vec(), decode(ROOT), "pruned");
        assert_eq!(encode(&parse(&full)), full, "re-encoded");
        assert_eq!(encode(&parse(&pruned)), pruned, "re-encoded");
    }

    #[test]
    fn the_specification_s_example_looks_up_as_it_says() {
        let pruned = decode(PRUNED);
        let tree = parse(&pruned);
        for (path, expected) in [
            (vec![b"a".as_slice(), b"a"], Lookup::Unknown),
            (vec![b"a", b"y"], Lookup::Found(b"world")),
            (vec![b"aa"], Lookup::Absent),
            (vec![b"ax"], Lookup::Absent),
            (vec![b"b"], Lookup::Unknown),
            (vec![b"bb"], Lookup::Unknown),
            (vec![b"d"], Lookup::Found(b"morning")),
            (vec![b"e"], Lookup::Absent),
            (vec![b"a"], Lookup::Error),
            (vec![], Lookup::Error),
        ] {
            assert_eq!(tree.lookup(&path), expected, "{path:?}");
        }
        let full = decode(FULL);
        let whole = parse(&full);
        assert_eq!(whole.lookup(&[b"c"]), Lookup::Absent, "an empty subtree");
        assert_eq!(whole.lookup(&[b"0"]), Lookup::Absent, "before every label");
        assert_eq!(
            whole.lookup(&[b"a", b"x"]),
            Lookup::Found(b"hello"),
            "found"
        );
        assert!(whole.is_well_formed(), "well formed");
        assert!(parse(&pruned).is_well_formed(), "well formed");
    }

    #[test]
    fn subtrees_and_their_leaves_are_found() {
        let tree = fork(
            labeled(
                b"a",
                fork(
                    labeled(b"1", HashTree::Leaf(b"one")),
                    labeled(b"2", HashTree::Leaf(b"two")),
                ),
            ),
            labeled(b"b", labeled(b"c", HashTree::Empty)),
        );
        let found = tree.subtree(&[b"a"]).unwrap();
        assert_eq!(found.leaves(), [b"one".as_slice(), b"two"], "leaves");
        assert_eq!(tree.subtree(&[]), Some(&tree), "the root");
        assert_eq!(tree.subtree(&[b"z"]), None, "absent");
        assert_eq!(
            tree.subtree(&[b"b"]).unwrap().leaves().len(),
            0,
            "no leaves"
        );
        assert_eq!(HashTree::Leaf(b"x").leaves().len(), 0, "a bare leaf");
    }

    #[test]
    fn a_pruned_or_bare_tree_answers_as_the_specification_says() {
        let digest = [0; 32];
        assert_eq!(
            HashTree::Pruned(&digest).lookup(&[]),
            Lookup::Unknown,
            "pruned"
        );
        assert_eq!(
            HashTree::Pruned(&digest).lookup(&[b"a"]),
            Lookup::Unknown,
            "pruned"
        );
        assert_eq!(HashTree::Empty.lookup(&[]), Lookup::Absent, "empty");
        assert_eq!(
            HashTree::Leaf(b"v").lookup(&[b"a"]),
            Lookup::Absent,
            "under a leaf"
        );
        let between = fork(labeled(b"a", HashTree::Empty), HashTree::Pruned(&digest));
        assert_eq!(
            between.lookup(&[b"b"]),
            Lookup::Unknown,
            "after a label, before a pruned part"
        );
        assert_eq!(
            between.lookup(&[b"0"]),
            Lookup::Absent,
            "before the first label"
        );
    }

    #[test]
    fn badly_formed_trees_are_told_apart() {
        let unordered = fork(
            labeled(b"b", HashTree::Empty),
            labeled(b"a", HashTree::Empty),
        );
        assert!(!unordered.is_well_formed(), "unordered");
        let twice = fork(
            labeled(b"a", HashTree::Empty),
            labeled(b"a", HashTree::Empty),
        );
        assert!(!twice.is_well_formed(), "repeated");
        let mixed = fork(labeled(b"a", HashTree::Empty), HashTree::Leaf(b"v"));
        assert!(!mixed.is_well_formed(), "a leaf beside a label");
        let deep = labeled(b"a", unordered);
        assert!(!deep.is_well_formed(), "below");
        assert!(HashTree::Leaf(b"v").is_well_formed(), "a bare leaf");
        assert!(HashTree::Empty.is_well_formed(), "empty");
    }

    #[test]
    fn malformed_cbor_is_not_a_tree() {
        for input in [
            array(&[]),
            array(&[uint(5)]),
            array(&[uint(0), uint(0)]),
            array(&[uint(3)]),
            array(&[uint(4), bytes(&[0; 31])]),
            array(&[bytes(b"")]),
            uint(0),
        ] {
            assert!(
                HashTree::from_item(Item::decode(&input).unwrap()).is_err(),
                "{input:02x?}"
            );
        }
    }
}
