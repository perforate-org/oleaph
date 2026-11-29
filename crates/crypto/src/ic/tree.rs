//! The Internet Computer's hash trees: a labelled tree whose root hash a
//! certificate signs, pruned to the paths a reader needs.

use core::cmp::Ordering;

use sha2::{Digest as _, Sha256};

use crate::ic::cbor::{Item, Malformed};

/// A hash tree, borrowing its labels and values from the CBOR it came
/// from.
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// What a label leads to among a node's children.
enum Find<'t, 'a> {
    Found(&'t HashTree<'a>),
    Absent,
    Unknown,
}

impl<'a> HashTree<'a> {
    /// Reads a tree from its CBOR: `[0]`, `[1, left, right]`,
    /// `[2, label, subtree]`, `[3, value]` or `[4, hash]`.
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

    /// The root hash, which commits to the whole tree, pruned parts
    /// included.
    pub(crate) fn digest(&self) -> [u8; 32] {
        match self {
            Self::Empty => hash(b"\x11ic-hashtree-empty", &[]),
            Self::Fork(left, right) => {
                hash(b"\x10ic-hashtree-fork", &[&left.digest(), &right.digest()])
            }
            Self::Labeled(label, subtree) => {
                hash(b"\x13ic-hashtree-labeled", &[label, &subtree.digest()])
            }
            Self::Leaf(value) => hash(b"\x10ic-hashtree-leaf", &[value]),
            Self::Pruned(digest) => **digest,
        }
    }

    /// What `path` leads to.
    pub(crate) fn lookup(&self, path: &[&[u8]]) -> Lookup<'_> {
        let Some((label, rest)) = path.split_first() else {
            return match self {
                Self::Empty => Lookup::Absent,
                Self::Leaf(value) => Lookup::Found(value),
                Self::Pruned(_) => Lookup::Unknown,
                Self::Labeled(..) | Self::Fork(..) => Lookup::Error,
            };
        };
        match self.find(label) {
            Find::Found(subtree) => subtree.lookup(rest),
            Find::Absent => Lookup::Absent,
            Find::Unknown => Lookup::Unknown,
        }
    }

    /// The subtree that `path` leads to, if the tree shows it.
    pub(crate) fn subtree(&self, path: &[&[u8]]) -> Option<&Self> {
        let Some((label, rest)) = path.split_first() else {
            return Some(self);
        };
        match self.find(label) {
            Find::Found(subtree) => subtree.subtree(rest),
            Find::Absent | Find::Unknown => None,
        }
    }

    /// The values directly under this subtree's labels, in order.
    pub(crate) fn leaves(&self) -> impl Iterator<Item = &[u8]> {
        self.children().into_iter().filter_map(|child| match child {
            Self::Labeled(_, subtree) => match subtree.as_ref() {
                Self::Leaf(value) => Some(*value),
                Self::Empty | Self::Fork(..) | Self::Labeled(..) | Self::Pruned(_) => None,
            },
            Self::Empty | Self::Fork(..) | Self::Leaf(_) | Self::Pruned(_) => None,
        })
    }

    /// Whether it is a tree the Internet Computer would make: labels
    /// strictly increasing among siblings, and no leaf beside a label.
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
    const fn label(&self) -> Option<&'a [u8]> {
        match self {
            Self::Labeled(label, _) => Some(label),
            Self::Empty | Self::Fork(..) | Self::Leaf(_) | Self::Pruned(_) => None,
        }
    }

    /// The node's children with the forks between them flattened away.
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

    /// The child under `label`, or whether the children rule it out.
    fn find(&self, label: &[u8]) -> Find<'_, 'a> {
        let children = self.children();
        for child in &children {
            if let Self::Labeled(found, subtree) = child
                && *found == label
            {
                return Find::Found(subtree);
            }
        }
        // Where each label stands against the one sought; an equal one
        // was found above.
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
        if absent { Find::Absent } else { Find::Unknown }
    }
}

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
        assert_eq!(
            found.leaves().collect::<Vec<_>>(),
            [b"one".as_slice(), b"two"],
            "leaves"
        );
        assert_eq!(tree.subtree(&[]), Some(&tree), "the root");
        assert_eq!(tree.subtree(&[b"z"]), None, "absent");
        assert_eq!(
            tree.subtree(&[b"b"]).unwrap().leaves().count(),
            0,
            "no leaves"
        );
        assert_eq!(HashTree::Leaf(b"x").leaves().count(), 0, "a bare leaf");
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
