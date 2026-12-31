//! Where the tree over the keys is cut into the subtrees a state is handed
//! over by.
//!
//! How much the keys of a subtree take is to be looked up in the files they
//! are in, and there are more subtrees to ask it of the more keys a shard
//! holds, up to some thousands: too long to stand still for. So a checkpoint
//! cuts the tree where the one before it did, and the thread that writes the
//! state looks up how much each part came to ([`Cuts::learn`]), for the
//! checkpoints after it. Only parts that came to too much, or that no part
//! before covers, are looked up at once: as many as the writes between two
//! checkpoints make.
//!
//! Where a member cuts its tree is its own affair: the root names the same
//! keys.

use std::sync::Arc;

use oleaph_crypto::merkle::{Reach, Twig};
use parking_lot::Mutex;

use crate::replica::pieces::Grain;

/// What the keys of a part came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Came {
    /// To no more than goes together.
    Fit,
    /// To more.
    Over,
}

/// A part a tree was cut into, or is to be.
#[derive(Debug, Clone)]
struct Part {
    first: Vec<u8>,
    last: Vec<u8>,
    came: Came,
}

impl Part {
    fn reach(&self) -> Reach<'_> {
        Reach::new(&self.first, &self.last)
    }
}

/// The parts a checkpoint cut the tree over the keys into, side by side in
/// the order of their keys, for the next to go by: none to go by none. All
/// clones of it learn the same.
#[derive(Debug, Clone, Default)]
pub(crate) struct Cuts(Arc<Mutex<Vec<Part>>>);

impl Cuts {
    /// Goes by `twigs` from now on, whose keys took as much as `extent` says
    /// of the first and the last of some: two go together if they make a
    /// subtree that came to no more than `grain`.
    pub(crate) fn learn(&self, twigs: &[Twig], grain: Grain, extent: impl Fn(&[u8], &[u8]) -> u64) {
        let came = |first: &[u8], last: &[u8]| {
            if grain.is_less_than(extent(first, last)) {
                Came::Over
            } else {
                Came::Fit
            }
        };
        let each = |twig: &Twig| {
            vec![Part {
                first: twig.first().to_vec(),
                last: twig.last().to_vec(),
                came: came(twig.first(), twig.last()),
            }]
        };
        let join = |mut left: Vec<Part>, mut right: Vec<Part>| {
            if let ([one], [other]) = (left.as_mut_slice(), right.as_mut_slice())
                && (one.came, other.came) == (Came::Fit, Came::Fit)
                && came(&one.first, &other.last) == Came::Fit
            {
                one.last = std::mem::take(&mut other.last);
                return left;
            }
            left.append(&mut right);
            left
        };
        // Looked up before any checkpoint would wait for it.
        let parts = Twig::climb(twigs, each, join).unwrap_or_default();
        *self.0.lock() = parts;
    }

    /// Those to go by after `twigs`, which came to as much as they were to.
    pub(crate) fn after(twigs: &[Twig]) -> Self {
        let parts = twigs.iter().map(|twig| Part {
            first: twig.first().to_vec(),
            last: twig.last().to_vec(),
            came: Came::Fit,
        });
        Self(Arc::new(Mutex::new(parts.collect())))
    }

    /// The same, for a tree that goes its own way from now on.
    pub(super) fn apart(&self) -> Self {
        Self(Arc::new(Mutex::new(self.0.lock().clone())))
    }

    /// Whether to cut the subtree of the keys from `first` to `last`, which
    /// come to more than goes together if `is_over` says so.
    pub(crate) fn cut(
        &self,
        (first, last): (&[u8], &[u8]),
        is_over: impl FnOnce() -> bool,
    ) -> bool {
        let subtree = Reach::new(first, last);
        // Parts lie side by side: if any is below it or above, one of the two
        // around its first key is.
        let parts = self.0.lock();
        let after = parts.partition_point(|part| part.first.as_slice() <= first);
        let near = [after.checked_sub(1), Some(after)];
        let near = near.into_iter().flatten().filter_map(|at| parts.get(at));
        for part in near {
            let of = part.reach();
            match (subtree.covers(&of), of.covers(&subtree)) {
                (true, false) => return true,
                (_, true) if part.came == Came::Fit => return false,
                (_, true) | (false, false) => {}
            }
        }
        drop(parts);
        is_over()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    use oleaph_crypto::merkle::{Digest, Tree, Twig};
    use proptest::prelude::*;

    use super::Cuts;
    use crate::replica::pieces::Grain;

    type Ends = (Vec<u8>, Vec<u8>);

    /// What the keys from `first` to `last` of `keys` take. Up to 26 of those
    /// that start with a small byte go together, but no four of the others:
    /// fewer than a tree keeps side by side.
    fn extent(keys: &BTreeSet<Vec<u8>>, (first, last): (&[u8], &[u8])) -> u64 {
        let between = keys
            .iter()
            .filter(|key| (first..=last).contains(&key.as_slice()));
        let each = |key: &Vec<u8>| if key[0] < 128 { 10_000 } else { 80_000 };
        between.map(each).fold(0_u64, u64::saturating_add)
    }

    /// The twigs of the tree over `keys`, cut as `cuts` say, and those whose keys
    /// were looked up for it.
    fn cut(keys: &BTreeSet<Vec<u8>>, cuts: &Cuts) -> (Vec<Twig>, Vec<Ends>) {
        let mut tree = Tree::new();
        for key in keys {
            let _new = tree.insert(key, Digest::of(key));
        }
        let asked = RefCell::new(Vec::new());
        let ends = tree.ends(&[]).unwrap();
        let twigs = tree.twigs(ends, |first, last| {
            cuts.cut((first, last), || {
                asked.borrow_mut().push((first.to_vec(), last.to_vec()));
                Grain::of(0).is_less_than(extent(keys, (first, last)))
            })
        });
        (twigs.unwrap(), asked.into_inner())
    }

    fn keys() -> impl Strategy<Value = BTreeSet<Vec<u8>>> {
        let key = proptest::collection::vec(any::<u8>(), 1..4);
        proptest::collection::btree_set(key, 1..300)
    }

    fn learn(keys: &BTreeSet<Vec<u8>>, twigs: &[Twig]) -> Cuts {
        let cuts = Cuts::default();
        cuts.learn(twigs, Grain::of(0), |first, last| {
            extent(keys, (first, last))
        });
        cuts
    }

    #[test]
    fn with_none_to_go_by_all_is_looked_up() {
        let keys: BTreeSet<_> = (0..40_u8).map(|key| vec![key]).collect();
        let (twigs, asked) = cut(&keys, &Cuts::default());
        assert_eq!(asked.first(), Some(&(vec![0], vec![39])), "from the top");
        assert!(asked.len() >= twigs.len().saturating_sub(1), "each branch");
        assert!(twigs.len() > 1);
    }

    /// Subtrees that shrank go together again, though each was cut before.
    #[test]
    fn what_fits_goes_together_once_learned() {
        let keys: BTreeSet<_> = (0..100_u8).map(|key| vec![key]).collect();
        let mut tree = Tree::new();
        for key in &keys {
            let _new = tree.insert(key, Digest::of(key));
        }
        let ends = tree.ends(&[]).unwrap();
        let fine = tree.twigs(ends, |_, _| true).unwrap();
        let (whole, _) = cut(&keys, &Cuts::default());
        assert!(1 < whole.len() && whole.len() < fine.len());
        let (again, asked) = cut(&keys, &learn(&keys, &fine));
        assert_eq!((again, asked), (whole, Vec::new()));
    }

    proptest! {
        /// A tree that did not change is cut as before, and nothing of it is
        /// looked up.
        #[test]
        fn a_tree_is_cut_where_it_was(keys in keys()) {
            let (twigs, _) = cut(&keys, &Cuts::default());
            for cuts in [learn(&keys, &twigs), Cuts::after(&twigs)] {
                let (again, asked) = cut(&keys, &cuts);
                prop_assert_eq!(&again, &twigs);
                prop_assert_eq!(asked, Vec::<Ends>::new());
            }
        }

        /// However the keys change, the twigs are the whole tree's, and one
        /// checkpoint later as large as if all of it were looked up.
        #[test]
        fn a_tree_that_changed_is_cut_as_it_should_be_one_later(
            (before, after) in (keys(), keys()),
            stays in any::<bool>(),
        ) {
            let after: BTreeSet<_> = if stays { before.union(&after).cloned().collect() } else { after };
            let (twigs, _) = cut(&before, &Cuts::default());
            let (next, _) = cut(&after, &learn(&before, &twigs));
            let (whole, _) = cut(&after, &Cuts::default());
            prop_assert_eq!(Twig::root(&next), Twig::root(&whole));
            let (later, _) = cut(&after, &learn(&after, &next));
            prop_assert_eq!(later, whole);
        }
    }
}
