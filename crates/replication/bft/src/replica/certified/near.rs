//! The keys a member has where a part of the state it takes lies, one by one.

use std::collections::BTreeMap;
use std::ops::Range;

use oleaph_crypto::merkle::{Digest, Twig};
use oleaph_storage::{Mend, StateLeaves};

/// How many leaves the subtrees are over at most that a member tells it has:
/// one that did not change lies in one of these, or in many of them.
const MOST: usize = 64;

/// The leaves of a member's own tree in some part of it, few enough to look at
/// each, and the small subtrees over them.
///
/// Its tree keeps the hashes of larger subtrees alone, one of which has some
/// fifty leaves: were only those told, all fifty would come for one that
/// changed.
#[derive(Debug)]
pub(crate) struct Near {
    /// The label of each, in order.
    labels: Vec<Vec<u8>>,
    /// The subtrees, by their hashes: which leaves each is over.
    twigs: BTreeMap<Digest, Range<usize>>,
}

/// Whether anything goes between a part of the state and the part before it:
/// of several parts, the last of what each says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Between {
    /// The member that takes the state has no key after the last of the part
    /// before, up to the last of this one, that is not in this one.
    Nothing,
    /// It is to look for such.
    Unsought,
}

impl Between {
    /// What makes the keys there `leaves`, parts between which and before which
    /// this goes.
    pub(crate) const fn mend(self, leaves: StateLeaves) -> Mend {
        match self {
            Self::Nothing => Mend::Hold(leaves),
            Self::Unsought => Mend::Are(leaves),
        }
    }
}

impl Near {
    /// Those of these `leaves`, each a label with the digest of its content,
    /// in order.
    pub(crate) fn of(leaves: Vec<(Vec<u8>, Digest)>) -> Self {
        let within = Twig::within(&leaves, MOST);
        let twigs = within.into_iter().map(|(of, hash)| (hash, of));
        Self {
            twigs: twigs.collect(),
            labels: leaves.into_iter().map(|(label, _)| label).collect(),
        }
    }

    /// The hashes of the subtrees over more than one leaf.
    pub(crate) fn tips(&self) -> impl Iterator<Item = Digest> + '_ {
        let twigs = self.twigs.iter();
        twigs.filter(|(_, of)| of.len() > 1).map(|(hash, _)| *hash)
    }

    /// Whether `twig` is one of the subtrees.
    pub(crate) fn holds(&self, twig: &Twig) -> bool {
        let of = self.twigs.get(&twig.hash());
        let labels = of.and_then(|of| self.labels.get(of.clone()));
        labels.is_some_and(|labels| {
            let ends = labels.first().zip(labels.last());
            let ends = ends.map(|(first, last)| (first.as_slice(), last.as_slice()));
            ends == Some((twig.first(), twig.last()))
        })
    }

    /// What goes between the part whose last label is `before` and the next, up
    /// to its last label, `last`: `is_in` says which labels that has.
    pub(crate) fn between(
        &self,
        before: &[u8],
        last: &[u8],
        is_in: impl Fn(&[u8]) -> bool,
    ) -> Between {
        let from = self
            .labels
            .partition_point(|label| label.as_slice() <= before);
        let to = self
            .labels
            .partition_point(|label| label.as_slice() <= last);
        let mut own = self.labels.get(from..to).into_iter().flatten();
        if from <= to && own.all(|label| is_in(label)) {
            Between::Nothing
        } else {
            Between::Unsought
        }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_codec::{Reader, put_bytes};
    use oleaph_crypto::merkle::{Digest, Twig};

    use super::{Between, Near};

    /// Leaves of these labels, all with one content.
    fn leaves(labels: impl IntoIterator<Item = u8>) -> Vec<(Vec<u8>, Digest)> {
        let labels = labels.into_iter();
        labels.map(|label| (vec![label], Digest::of(b""))).collect()
    }

    fn twig(labels: impl IntoIterator<Item = u8>) -> Twig {
        let leaves: Vec<(Vec<u8>, &str)> =
            labels.into_iter().map(|label| (vec![label], "")).collect();
        Twig::over(&leaves, |_| Some(Digest::of(b""))).unwrap()
    }

    #[test]
    fn it_has_the_small_subtrees_alone() {
        let near = Near::of(leaves(0..128));
        assert!(near.holds(&twig(0..64)) && near.holds(&twig(64..128)));
        assert!(near.holds(&twig(4..6)) && near.holds(&twig(7..8)));
        assert!(!near.holds(&twig(0..128)), "too large");
        assert!(!near.holds(&twig(5..7)), "none");
        assert!(!near.holds(&twig(128..130)), "elsewhere");
        for (first, last) in [(4_u8, 6_u8), (3, 5)] {
            let mut told = Vec::new();
            put_bytes(&mut told, &[first]).unwrap();
            put_bytes(&mut told, &[last]).unwrap();
            told.extend(twig(4..6).hash().as_bytes());
            let other = Twig::decode(&mut Reader::new(&told)).unwrap();
            assert!(!near.holds(&other), "it ends elsewhere");
        }
        // 2 of 64, 4 of 32 and so on, down to 64 of 2.
        assert_eq!(near.tips().count(), 126);
        assert!(near.tips().any(|hash| hash == twig(4..6).hash()));
        assert!(near.tips().all(|hash| hash != twig(7..8).hash()), "a leaf");
    }

    #[test]
    fn it_tells_whether_a_key_goes() {
        let near = Near::of(leaves([1, 3, 5, 7]));
        let between = |before: u8, last: u8, has: &[u8]| {
            near.between(&[before], &[last], |label| has.contains(&label[0]))
        };
        assert_eq!(between(1, 3, &[3]), Between::Nothing);
        assert_eq!(between(1, 4, &[2, 3, 4]), Between::Nothing);
        assert_eq!(between(1, 4, &[2, 4]), Between::Unsought, "3 goes");
        assert_eq!(between(0, 3, &[3]), Between::Unsought, "1 goes");
        assert_eq!(between(7, 9, &[9]), Between::Nothing);
        assert_eq!(between(5, 3, &[3]), Between::Unsought, "out of order");
    }
}
