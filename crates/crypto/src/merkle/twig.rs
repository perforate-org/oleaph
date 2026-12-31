//! Handing a tree over a part at a time: a [`Twig`] names a subtree, a
//! [`Path`] says which one it is, and either several twigs or the leaves
//! themselves show what is below it.
//!
//! One who knows the hash of a subtree checks whatever comes for it by that
//! hash alone, from whomever it comes. How a subtree is cut into twigs is
//! up to the one who hands it over: twigs that make the hash are of the
//! tree, however many they are. The keys a twig says it runs from and to
//! are not covered by its hash, and are only as good as their sender: they
//! help to find the same subtree elsewhere, and are not needed to ask for
//! it.

use std::io::{self, Write};
use std::ops::Range;

use oleaph_codec::{DecodeError, Reader, put_bytes};

use crate::merkle::bits::Side;
use crate::merkle::stand::{Stand, grow, halves};
use crate::merkle::{Digest, empty, fork};

/// A subtree of a [`Tree`](super::Tree), by its hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Twig {
    first: Vec<u8>,
    last: Vec<u8>,
    hash: Digest,
}

impl Twig {
    /// The subtree from the key `first` to `last` whose hash is `hash`.
    pub(super) fn new((first, last): (&[u8], &[u8]), hash: Digest) -> Self {
        Self {
            first: first.to_vec(),
            last: last.to_vec(),
            hash,
        }
    }

    /// The subtree over `leaves`, each a key with its content, in the order
    /// of their keys, where `digest` gives the digest of a content, unless it
    /// is none: `None` when there are no leaves, one holds no content, or they
    /// are out of order.
    #[must_use]
    pub fn over<K: AsRef<[u8]>, C: AsRef<[u8]>>(
        leaves: &[(K, C)],
        digest: impl Fn(&[u8]) -> Option<Digest>,
    ) -> Option<Self> {
        let leaves = leaves.iter();
        let stands = leaves
            .map(|(key, content)| Some(Stand::leaf(key.as_ref(), digest(content.as_ref())?)))
            .collect::<Option<Vec<_>>>()?;
        Stand::over(stands).as_ref().map(Self::from)
    }

    /// The subtrees over `most` of `leaves` at most, each a key with the
    /// digest of its content, in the order of their keys: which of them each
    /// is over, with its hash, those below one before it. None when two beside
    /// one another tell of one key.
    #[must_use]
    pub fn within<K: AsRef<[u8]>>(
        leaves: &[(K, Digest)],
        most: usize,
    ) -> Vec<(Range<usize>, Digest)> {
        let mut within = Vec::new();
        let mut note = |of: Range<usize>, hash: Digest| {
            if of.len() <= most {
                within.push((of.clone(), hash));
            }
            (of, hash)
        };
        let each = leaves.iter().enumerate().map(|(at, (key, digest))| {
            let key = key.as_ref();
            let hash = Stand::leaf(key, *digest).hash();
            ((key, key), (at..at.saturating_add(1), hash))
        });
        let each: Vec<_> = each
            .map(|(ends, (of, hash))| (ends, note(of, hash)))
            .collect();
        let whole = grow(each, |at, (left, one), (right, other)| {
            note(left.start..right.end, fork(at, one, other))
        });
        if whole.is_none() {
            within.clear();
        }
        within
    }

    /// Its smallest key.
    #[must_use]
    pub fn first(&self) -> &[u8] {
        &self.first
    }

    /// Its largest key.
    #[must_use]
    pub fn last(&self) -> &[u8] {
        &self.last
    }

    /// Its hash.
    #[must_use]
    pub const fn hash(&self) -> Digest {
        self.hash
    }

    /// The hash of the subtree over `twigs`, side by side in the order of
    /// their keys, and the way to each from its top: `None` when they are
    /// less than two, or two beside one another tell of one key.
    ///
    /// Only the hash tells whether what they say is so.
    #[must_use]
    pub fn unfold(twigs: &[Self]) -> Option<(Digest, Vec<Path>)> {
        if twigs.len() < 2 {
            return None;
        }
        // From each twig up, as they are put together.
        let parts = twigs.iter().map(|twig| {
            let ends = (twig.first.as_slice(), twig.last.as_slice());
            (ends, (twig.hash, vec![Path::TOP]))
        });
        let (hash, mut ways) = grow(parts, |at, left, right| {
            let ((left, mut ways), (right, mut others)) = (left, right);
            for way in &mut ways {
                way.0.push(Side::Left);
            }
            for way in &mut others {
                way.0.push(Side::Right);
            }
            ways.append(&mut others);
            (fork(at, left, right), ways)
        })?;
        for way in &mut ways {
            way.0.reverse();
        }
        Some((hash, ways))
    }

    /// Builds something of the tree over `twigs`, side by side in the order
    /// of their keys, from its twigs up: `each` makes that of a twig, and
    /// `join` that of a branch from those of its two sides. `None` when there
    /// are none, or two beside one another tell of one key.
    pub fn climb<T>(
        twigs: &[Self],
        mut each: impl FnMut(&Self) -> T,
        mut join: impl FnMut(T, T) -> T,
    ) -> Option<T> {
        let parts = twigs.iter().map(|twig| {
            let ends = (twig.first.as_slice(), twig.last.as_slice());
            (ends, each(twig))
        });
        grow(parts, |_, left, right| join(left, right))
    }

    /// The root of the tree that `twigs` are all of, side by side in the
    /// order of their keys: that of an empty one for none, and `None` when
    /// two beside one another tell of one key.
    #[must_use]
    pub fn root(twigs: &[Self]) -> Option<Digest> {
        match twigs {
            [] => Some(empty()),
            twigs => Self::whole(twigs).map(|twig| twig.hash),
        }
    }

    /// `twigs`, side by side in the order of their keys, put together until
    /// there are `most` at most, each of about as many: or fewer.
    #[must_use]
    pub fn bundle(twigs: &[Self], most: usize) -> Vec<Self> {
        let mut runs = vec![twigs];
        while runs.len() < most {
            let longest = runs.iter().enumerate().max_by_key(|(_, run)| run.len());
            let Some((at, run)) = longest else {
                break;
            };
            let Some((_, left)) = halves(run, |twig| twig.first()) else {
                break;
            };
            let _run = runs.splice(at..=at, <[_; 2]>::from(run.split_at(left)));
        }
        runs.into_iter().filter_map(Self::whole).collect()
    }

    /// The subtree over `twigs`.
    fn whole(twigs: &[Self]) -> Option<Self> {
        let parts = twigs.iter().map(|twig| {
            let ends = (twig.first.as_slice(), twig.last.as_slice());
            (ends, twig.hash)
        });
        Some(Self {
            first: twigs.first()?.first.clone(),
            last: twigs.last()?.last.clone(),
            hash: grow(parts, fork)?,
        })
    }

    /// Writes its smallest and largest key, each with its length, and its
    /// hash.
    ///
    /// # Errors
    ///
    /// When `out` fails or a key is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        put_bytes(out, &self.first)?;
        put_bytes(out, &self.last)?;
        out.write_all(self.hash.as_bytes())
    }

    /// Reads what [`Twig::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            first: reader.bytes()?.to_vec(),
            last: reader.bytes()?.to_vec(),
            hash: Digest::new(reader.read()?),
        })
    }
}

impl From<&Stand<'_>> for Twig {
    fn from(stand: &Stand<'_>) -> Self {
        Self::new((stand.first(), stand.last()), stand.hash())
    }
}

/// The way from the top of a tree down to a subtree: the side to take at
/// each branch.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Path(Vec<Side>);

impl Path {
    /// To the whole tree.
    pub const TOP: Self = Self(Vec::new());

    /// The way there, and on along `rest`.
    #[must_use]
    pub fn then(&self, rest: &Self) -> Self {
        Self([self.0.as_slice(), &rest.0].concat())
    }

    /// Follows it down the tree over `parts`, which are in the order of
    /// their keys as `key` tells them: the parts below where it leads, and
    /// what is left of the way once it is down to one.
    pub fn follow<'p, T>(&self, parts: &'p [T], key: impl Fn(&T) -> &[u8]) -> (&'p [T], Self) {
        let mut run = parts;
        let mut sides = self.0.iter();
        while let Some((_, left)) = halves(run, &key) {
            let Some(side) = sides.next() else {
                break;
            };
            let (left, right) = run.split_at(left);
            run = match side {
                Side::Left => left,
                Side::Right => right,
            };
        }
        (run, Self(sides.copied().collect()))
    }

    /// Whether it leads nowhere further.
    #[must_use]
    pub const fn is_done(&self) -> bool {
        self.0.is_empty()
    }

    /// Writes how many branches it passes, `u32`, and the side of each, a
    /// bit, the first the lowest of the first byte: 1 for the right.
    ///
    /// # Errors
    ///
    /// When `out` fails or it is too long for its prefix.
    pub fn encode(&self, out: &mut dyn Write) -> io::Result<()> {
        let len = u32::try_from(self.0.len()).map_err(io::Error::other)?;
        out.write_all(&len.to_le_bytes())?;
        self.0.chunks(8).try_for_each(|sides| {
            let byte = sides.iter().rfold(0_u8, |byte, side| {
                let bit = u8::from(*side == Side::Right);
                byte.wrapping_mul(2).wrapping_add(bit)
            });
            out.write_all(&[byte])
        })
    }

    /// Reads what [`Path::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes end early, or have bits past the last branch.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let len = usize::try_from(reader.read::<u32>()?).map_err(|_| DecodeError::Truncated)?;
        let bytes = reader.take(len.div_ceil(8))?;
        let bits = bytes
            .iter()
            .flat_map(|byte| (0..u8::BITS).map(move |bit| byte.checked_shr(bit).unwrap_or(0) & 1));
        let mut sides: Vec<Side> = bits
            .map(|bit| if bit == 1 { Side::Right } else { Side::Left })
            .collect();
        if sides.drain(len..).any(|side| side == Side::Right) {
            return Err(DecodeError::Invalid);
        }
        Ok(Self(sides))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oleaph_codec::Reader;
    use proptest::prelude::*;

    use super::{Path, Twig};
    use crate::merkle::bits::Side;
    use crate::merkle::{Digest, Tree, cut};

    type Leaf = (Vec<u8>, Vec<u8>);

    fn leaves() -> impl Strategy<Value = Vec<Leaf>> {
        let key = proptest::collection::vec(0u8..3, 0..5);
        let content = proptest::collection::vec(any::<u8>(), 0..3);
        let held = proptest::collection::btree_map(key, content, 1..60);
        held.prop_map(|held: BTreeMap<_, _>| held.into_iter().collect())
    }

    /// A twig for each of `leaves`.
    fn singles(leaves: &[Leaf]) -> Vec<Twig> {
        let each = leaves.chunks(1);
        each.map(|leaf| grown(leaf).unwrap()).collect()
    }

    fn root(leaves: &[Leaf]) -> Digest {
        let mut tree = Tree::new();
        for (key, content) in leaves {
            let _new = tree.insert(key, Digest::of(content));
        }
        tree.root()
    }

    /// The subtree of `leaves`, each named by its whole content.
    fn grown<K: AsRef<[u8]>, C: AsRef<[u8]>>(leaves: &[(K, C)]) -> Option<Twig> {
        Twig::over(leaves, |content| Some(Digest::of(content)))
    }

    #[test]
    fn a_leaf_without_a_name_makes_no_subtree() {
        let named = |content: &[u8]| (content != b"x").then(|| Digest::of(content));
        assert!(Twig::over(&[("a", ""), ("b", "y")], named).is_some());
        assert_eq!(Twig::over(&[("a", ""), ("b", "x")], named), None);
    }

    #[test]
    fn leaves_out_of_order_or_none_make_no_twig() {
        assert_eq!(grown::<&[u8], &[u8]>(&[]), None, "none");
        assert_eq!(grown(&[("b", ""), ("a", "")]), None, "out of order");
    }

    #[test]
    fn a_twig_alone_unfolds_nothing() {
        let one = grown(&[("a", "")]).unwrap();
        assert_eq!(Twig::unfold(&[]), None, "none");
        assert_eq!(Twig::unfold(std::slice::from_ref(&one)), None, "one");
        assert_eq!(Twig::root(&[one.clone(), one.clone()]), None, "no tree");
        assert_eq!(Twig::root(&[]), Some(Tree::new().root()), "the empty one");
        assert_eq!(Twig::unfold(&[one.clone(), one]), None, "twice the same");
    }

    #[test]
    fn leaves_of_one_key_make_no_subtrees() {
        let leaf = |key: &'static str| (key, Digest::of(b""));
        assert_eq!(Twig::within(&[leaf("a"), leaf("b")], 2).len(), 3);
        assert_eq!(Twig::within(&[leaf("a"), leaf("b")], 1).len(), 2);
        assert_eq!(Twig::within(&[leaf("a"), leaf("a")], 2), []);
        assert_eq!(Twig::within::<&str>(&[], 2), []);
    }

    #[test]
    fn a_way_is_done_once_it_leads_nowhere_further() {
        assert!(Path::TOP.is_done());
        assert!(!Path(vec![Side::Left]).is_done());
    }

    #[test]
    fn a_way_with_bits_past_its_end_does_not_read() {
        let read = |bytes: &[u8]| Path::decode(&mut Reader::new(bytes)).is_ok();
        assert!(read(&[1, 0, 0, 0, 1]), "one to the right");
        assert!(!read(&[1, 0, 0, 0, 2]), "a bit past it");
        assert!(!read(&[9, 0, 0, 0, 1]), "cut short");
    }

    proptest! {
        /// Each is the subtree over the leaves it says, and none is missing.
        #[test]
        fn the_subtrees_within_leaves_are_theirs(leaves in leaves(), most in 1_usize..70) {
            let named: Vec<_> = leaves.iter()
                .map(|(key, content)| (key, Digest::of(content))).collect();
            let within = Twig::within(&named, most);
            for (of, hash) in &within {
                prop_assert!(of.len() <= most);
                prop_assert_eq!(grown(&leaves[of.clone()]).unwrap().hash(), *hash);
            }
            let mut all = Vec::new();
            let mut pending: Vec<_> = std::iter::once(0..leaves.len()).collect();
            while let Some(run) = pending.pop() {
                if let Some(left) = crate::merkle::parting(&leaves[run.clone()], |(key, _)| key) {
                    let middle = run.start.saturating_add(left);
                    pending.extend([run.start..middle, middle..run.end]);
                }
                if run.len() <= most {
                    all.push(run);
                }
            }
            let by_ends = |one: &std::ops::Range<usize>| (one.start, one.end);
            all.sort_by_key(by_ends);
            let mut told: Vec<_> = within.into_iter().map(|(of, _)| of).collect();
            told.sort_by_key(by_ends);
            prop_assert_eq!(told, all);
        }

        /// What is built over the twigs of a tree goes by its branches.
        #[test]
        fn a_tree_is_climbed_by_its_branches(leaves in leaves(), most in 2_usize..12) {
            let twigs = Twig::bundle(&singles(&leaves), most);
            let ends = |twig: &Twig| (twig.first().to_vec(), twig.last().to_vec());
            let mut parted = Vec::new();
            let whole = Twig::climb(&twigs, ends, |left, right| {
                parted.push((left.1, right.0));
                (left.0, right.1)
            });
            let (first, last) = (leaves.first().unwrap(), leaves.last().unwrap());
            prop_assert_eq!(whole, Some((first.0.clone(), last.0.clone())));
            prop_assert_eq!(parted.len().saturating_add(1), twigs.len());
            let at = crate::merkle::parting(&leaves, |(key, _)| key);
            let top = at.map(|at| (leaves[at.saturating_sub(1)].0.clone(), leaves[at].0.clone()));
            prop_assert_eq!(parted.last().cloned(), top, "the top joins last");
        }

        /// However a tree is cut, its twigs make its root, and the way to
        /// each leads there from the top.
        #[test]
        fn twigs_make_the_root_and_are_found_again(leaves in leaves(), most in 2usize..12) {
            let singles = singles(&leaves);
            let twigs = Twig::bundle(&singles, most);
            prop_assert!(twigs.len() <= most, "no more than asked for");
            prop_assert_eq!(twigs.len() < most, twigs.len() == leaves.len().min(most) && leaves.len() < most);
            prop_assert_eq!(grown(&leaves).unwrap().hash(), root(&leaves));
            let Some((hash, ways)) = Twig::unfold(&twigs) else {
                prop_assert_eq!(leaves.len(), 1);
                return Ok(());
            };
            prop_assert_eq!(hash, root(&leaves));
            prop_assert_eq!(ways.len(), twigs.len());
            for (twig, way) in twigs.iter().zip(&ways) {
                let (below, rest) = way.follow(&leaves, |(key, _)| key);
                prop_assert!(rest.is_done(), "led all the way");
                prop_assert_eq!(&grown(below).unwrap(), twig);
                // Over larger parts the way ends in one of them.
                let (part, left) = way.follow(&twigs, Twig::first);
                prop_assert_eq!(part, std::slice::from_ref(twig));
                prop_assert!(left.is_done(), "to the twig itself");
            }
        }

        /// A tree cuts itself into its subtrees, and finds each again.
        #[test]
        fn a_tree_is_cut_into_twigs(leaves in leaves(), most in 1usize..20) {
            let mut tree = Tree::new();
            for (key, content) in &leaves {
                let _new = tree.insert(key, Digest::of(content));
            }
            let held = |first: &[u8], last: &[u8]| {
                let keys = leaves.iter().map(|(key, _)| key.as_slice());
                keys.filter(|key| (first..=last).contains(key)).count()
            };
            let whole = grown(&leaves).unwrap();
            let ends = (whole.first(), whole.last());
            prop_assert_eq!(tree.twigs(ends, |_, _| false), Some(vec![whole.clone()]));
            let twigs = tree.twigs(ends, |first, last| held(first, last) > most).unwrap();
            let hash = Twig::unfold(&twigs).map_or_else(|| whole.hash(), |(hash, _)| hash);
            prop_assert_eq!(hash, whole.hash());
            // A bunch stays whole.
            prop_assert!(twigs.iter().all(|twig| held(&twig.first, &twig.last) <= most.max(8)));
            for twig in singles(&leaves).iter().chain(&twigs) {
                let again = tree.twigs((twig.first(), twig.last()), |_, _| false);
                prop_assert_eq!(again, Some(vec![twig.clone()]));
            }
            prop_assert_eq!(tree.twigs((&[9], &[9]), |_, _| false), None);
            prop_assert_eq!(Twig::root(&twigs), Some(tree.root()));
            let near = leaves.iter().flat_map(|(key, _)| [key.clone(), [key, &[0][..]].concat()]);
            for key in near.chain([Vec::new(), vec![9]]) {
                let next = leaves.iter().map(|(next, _)| next.as_slice()).find(|next| key[..] < **next);
                prop_assert_eq!(tree.after(&key), next, "after {:?}", key);
            }
            // Small subtrees, that all of the keys are in, and those inside
            // of a range alone.
            let small = cut(&leaves, |(key, _)| key, |run| run.len() <= 8);
            let small: Vec<Twig> = small.into_iter().filter_map(grown).collect();
            for (at, from) in small.iter().enumerate() {
                for to in &small[at..] {
                    let within = small.iter().filter(|twig| from.first <= twig.first && twig.last <= to.last);
                    let within: Vec<Digest> = within.map(Twig::hash).collect();
                    prop_assert_eq!(tree.tips(&from.first, &to.last), within);
                }
                prop_assert!(!tree.tips(&[from.first(), &[0]].concat(), whole.last()).contains(&from.hash()));
            }
            for prefix in [&[][..], &[0], &[1], &[2], &[1, 0], &[2, 2], &[9]] {
                let under = leaves.iter().map(|(key, _)| key.as_slice());
                let mut under = under.filter(|key| key.starts_with(prefix));
                let first = under.next();
                let both = first.map(|first| (first, under.next_back().unwrap_or(first)));
                prop_assert_eq!(tree.ends(prefix), both, "under {:?}", prefix);
                let part = both.map(|both| tree.twigs(both, |_, _| false).is_some());
                prop_assert!(part.unwrap_or(true), "a subtree");
            }
        }

        /// A way into a part goes on inside it.
        #[test]
        fn a_way_is_followed_part_by_part(leaves in leaves(), most in 2usize..6) {
            let singles = singles(&leaves);
            let twigs = Twig::bundle(&singles, most);
            let Some((_, ways)) = Twig::unfold(&singles) else {
                return Ok(());
            };
            for (single, way) in singles.iter().zip(&ways) {
                let (part, rest) = way.follow(&twigs, Twig::first);
                let [part] = part else {
                    return Err(TestCaseError::fail("more than one part"));
                };
                let within = |leaf: &&Leaf| (part.first()..=part.last()).contains(&leaf.0.as_slice());
                let inside: Vec<Leaf> = leaves.iter().filter(within).cloned().collect();
                let (leaf, over) = rest.follow(&inside, |(key, _)| key);
                prop_assert!(over.is_done(), "nothing left");
                prop_assert_eq!(&grown(leaf).unwrap(), single);
            }
        }

        #[test]
        fn what_is_written_reads_back(leaves in leaves()) {
            let twig = grown(&leaves).unwrap();
            let mut bytes = Vec::new();
            twig.encode(&mut bytes).unwrap();
            prop_assert_eq!(Twig::decode(&mut Reader::new(&bytes)).unwrap(), twig);
            let singles = singles(&leaves);
            for way in Twig::unfold(&singles).map(|(_, ways)| ways).unwrap_or_default() {
                let mut sides = Vec::new();
                way.encode(&mut sides).unwrap();
                let mut reader = Reader::new(&sides);
                prop_assert_eq!(&Path::decode(&mut reader).unwrap(), &way);
                prop_assert!(reader.finish().is_ok(), "all of it");
                prop_assert_eq!(Path::TOP.then(&way), way.clone());
            }
        }
    }
}
