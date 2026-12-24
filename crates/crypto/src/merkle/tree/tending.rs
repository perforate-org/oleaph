//! Many changes to a tree at once, in several threads.
//!
//! The tree is parted at its topmost branches, where the most keys change,
//! into subtrees side by side. Each is changed on its own, as a tree is,
//! beside the nodes it is made of ([`Beside`]), by whichever thread is free;
//! then one thread puts all that changed in, and hashes the branches above
//! the subtrees again.
//!
//! A subtree holds the keys that share its first bits. A key written that
//! belongs in none of those with the most changes, as it parts from the keys
//! of a branch above them, is left to the end: then it finds its place as in
//! any batch. Which subtrees there are shows in no hash.

use std::num::NonZeroUsize;
use std::panic::resume_unwind;
use std::sync::{Mutex, PoisonError};
use std::thread;

use super::aside::{Beside, Changed};
use super::{Batch, Place, Root, Tree};
use crate::merkle::arena::{At, Nodes as _};
use crate::merkle::bits::{Position, Side, side, split};
use crate::merkle::{Digest, Plot};

/// A key that was written, with the digest of what it holds since: none for
/// one that holds nothing.
pub type Written = (Vec<u8>, Option<Digest>);

/// How many subtrees each thread takes on average: with more than one, those
/// that end sooner take over from the others.
const SHARES: usize = 4;

/// How often the tree is parted at most, for each subtree wanted: keys that
/// make it deep part it into one large subtree and many small ones.
const PARTINGS: usize = 8;

/// A subtree, and the keys written that belong in it.
struct Share<'w> {
    root: (Place, Digest),
    written: &'w [Written],
}

/// A branch above the subtrees, and what is on its sides.
struct Top {
    node: At,
    left: Hung,
    right: Hung,
}

/// What is on a side of a branch above the subtrees.
#[derive(Clone, Copy)]
enum Hung {
    /// The subtree of this number.
    Share(usize),
    /// The branch above subtrees of this number.
    Top(usize),
}

/// A tree parted into subtrees.
struct Parted<'w> {
    shares: Vec<Share<'w>>,
    /// Each before those below it.
    tops: Vec<Top>,
    /// The keys written that belong in none of the subtrees.
    others: Vec<&'w [Written]>,
}

/// What a thread made of a subtree.
struct Grown {
    share: usize,
    root: Root,
    /// How many keys the subtree has more than before, and how many fewer.
    more: usize,
    fewer: usize,
    changed: Changed,
}

/// `hands`, or fewer if `written` is not `few` keys for each: too little work
/// to be worth starting a thread for.
pub(super) fn enough(hands: NonZeroUsize, written: &[Written], few: NonZeroUsize) -> NonZeroUsize {
    let worth = NonZeroUsize::new(written.len().div_ceil(few.get()));
    worth.map_or(NonZeroUsize::MIN, |worth| worth.min(hands))
}

/// As [`Tree::tend`] says, in `hands` threads, however few keys there are.
pub(super) fn tend<E: Send>(
    tree: &mut Tree,
    written: &[Written],
    hands: NonZeroUsize,
    turn: &(impl Fn(&Plot, &[Written]) -> Result<Option<Plot>, E> + Sync),
) -> Result<(), E> {
    let hands = hands.get();
    let parted = Parted::of(tree, written, hands.saturating_mul(SHARES));
    let Some(parted) = parted.filter(|parted| hands > 1 && parted.shares.len() > 1) else {
        return write(&mut tree.batch(), written, turn);
    };
    let grown = parted.grow(tree, hands, turn)?;
    parted.join(tree, grown);
    let mut batch = tree.batch();
    for others in parted.others {
        write(&mut batch, others, turn)?;
    }
    Ok(())
}

/// Has each key of `written` hold what is beside it.
fn write<E>(
    batch: &mut Batch<'_>,
    written: &[Written],
    turn: &impl Fn(&Plot, &[Written]) -> Result<Option<Plot>, E>,
) -> Result<(), E> {
    let mut left = written;
    while let Some(((key, digest), after)) = left.split_first() {
        let Some(plot) = batch.plot(key).filter(|plot| plot.stand().takes(key)) else {
            let _was = match digest {
                Some(digest) => batch.insert(key, *digest),
                None => batch.remove(key),
            };
            left = after;
            continue;
        };
        let of_plot = left.partition_point(|(other, _)| plot.stand().takes(other));
        let (within, beyond) = left.split_at(of_plot);
        let _was = match turn(plot, within)? {
            Some(plot) => batch.turn(key, plot),
            None => batch.uproot(key),
        };
        left = beyond;
    }
    Ok(())
}

/// `written` before those that share the first bits of `key` up to `at`,
/// those, and the rest.
fn around<'w>(
    written: &'w [Written],
    key: &[u8],
    at: Position,
) -> (&'w [Written], &'w [Written], &'w [Written]) {
    let is_apart = |other: &[u8]| split(other, key).is_some_and(|parts| parts < at);
    let start = written.partition_point(|(other, _)| is_apart(other) && other.as_slice() < key);
    let (before, rest) = written.split_at(start);
    let end = rest.partition_point(|(other, _)| !is_apart(other));
    let (within, after) = rest.split_at(end);
    (before, within, after)
}

impl<'w> Parted<'w> {
    /// `tree` parted into up to about `wanted` subtrees, to take `written`:
    /// `None` when it holds nothing.
    fn of(tree: &Tree, written: &'w [Written], wanted: usize) -> Option<Self> {
        let whole = Share {
            root: tree.root?,
            written,
        };
        let mut parted = Self {
            shares: vec![whole],
            tops: Vec::new(),
            others: Vec::new(),
        };
        // Where the share of each number hangs.
        let mut hangs: Vec<Option<(usize, Side)>> = vec![None];
        let most = written.len().checked_div(wanted)?.max(1);
        for _ in 0..wanted.saturating_mul(PARTINGS) {
            let largest = parted.shares.iter().enumerate();
            let largest = largest
                .filter(|(_, share)| matches!(share.root.0, Place::Fork(_)))
                .max_by_key(|(_, share)| share.written.len());
            let Some((share, _)) = largest.filter(|(_, share)| share.written.len() > most) else {
                break;
            };
            parted.part(tree, share, &mut hangs)?;
        }
        Some(parted)
    }

    /// Parts subtree `share` in two at the branch at its top: the left takes
    /// its number.
    fn part(
        &mut self,
        tree: &Tree,
        share: usize,
        hangs: &mut Vec<Option<(usize, Side)>>,
    ) -> Option<()> {
        let parted = self.shares.get_mut(share)?;
        let Place::Fork(node) = parted.root.0 else {
            return None;
        };
        let fork = tree.forks.get(node)?;
        let known = tree
            .beds
            .get(fork.left.node.edge())?
            .outermost(Side::Left)?;
        let (before, within, after) = around(parted.written, known, fork.at);
        let to_left = within.partition_point(|(key, _)| side(key, fork.at) == Side::Left);
        let (to_left, to_right) = within.split_at(to_left);
        *parted = Share {
            root: (fork.left.node.place(), fork.left.hash),
            written: to_left,
        };
        let right = self.shares.len();
        self.shares.push(Share {
            root: (fork.right.node.place(), fork.right.hash),
            written: to_right,
        });
        let others = [before, after].into_iter();
        self.others
            .extend(others.filter(|others| !others.is_empty()));
        let top = self.tops.len();
        self.tops.push(Top {
            node,
            left: Hung::Share(share),
            right: Hung::Share(right),
        });
        if let Some((above, went)) = hangs.get(share).copied().flatten() {
            let above = self.tops.get_mut(above)?;
            match went {
                Side::Left => above.left = Hung::Top(top),
                Side::Right => above.right = Hung::Top(top),
            }
        }
        *hangs.get_mut(share)? = Some((top, Side::Left));
        hangs.push(Some((top, Side::Right)));
        Some(())
    }

    /// What the subtrees become, those with keys written, in `hands`
    /// threads.
    fn grow<E: Send>(
        &self,
        tree: &Tree,
        hands: usize,
        turn: &(impl Fn(&Plot, &[Written]) -> Result<Option<Plot>, E> + Sync),
    ) -> Result<Vec<Grown>, E> {
        let shares = self.shares.iter().enumerate();
        let shares = Mutex::new(shares.filter(|(_, share)| !share.written.is_empty()));
        let next = || {
            let mut shares = shares.lock().unwrap_or_else(PoisonError::into_inner);
            shares.next()
        };
        let work = || {
            let grown = std::iter::from_fn(next).map(|(at, share)| share.grow(tree, at, turn));
            grown.collect::<Result<Vec<_>, E>>()
        };
        thread::scope(|scope| {
            let others: Vec<_> = (1..hands).map(|_| scope.spawn(work)).collect();
            let mut grown = work()?;
            for hand in others {
                grown.extend(hand.join().unwrap_or_else(|panic| resume_unwind(panic))?);
            }
            Ok(grown)
        })
    }

    /// Puts what the subtrees became in `tree`, below the branches above
    /// them.
    fn join(&self, tree: &mut Tree, all: Vec<Grown>) {
        let now = tree.generation;
        let mut shares: Vec<Root> = self.shares.iter().map(|share| Some(share.root)).collect();
        for grown in all {
            let (place, hash) = grown.root.unzip();
            let nodes = (&mut tree.beds, &mut tree.forks);
            let place = grown.changed.put_in(nodes, now, place);
            tree.len = tree.len.saturating_add(grown.more);
            tree.len = tree.len.saturating_sub(grown.fewer);
            if let Some(share) = shares.get_mut(grown.share) {
                *share = place.zip(hash);
            }
        }
        // Those below come first.
        let mut tops: Vec<Root> = vec![None; self.tops.len()];
        for (at, top) in self.tops.iter().enumerate().rev() {
            let hung = |hung: Hung| match hung {
                Hung::Share(share) => shares.get(share).copied().flatten(),
                Hung::Top(below) => tops.get(below).copied().flatten(),
            };
            let joined = tree.joined(top.node, (hung(top.left), hung(top.right)));
            if let Some(known) = tops.get_mut(at) {
                *known = joined;
            }
        }
        tree.root = tops.first().copied().flatten();
    }
}

impl Share<'_> {
    /// What the subtree, the share of number `at` of `tree`, becomes.
    fn grow<E>(
        &self,
        tree: &Tree,
        at: usize,
        turn: &impl Fn(&Plot, &[Written]) -> Result<Option<Plot>, E>,
    ) -> Result<Grown, E> {
        let mut beside = Beside::new((&tree.beds, &tree.forks));
        let (mut root, mut len) = (Some(self.root), tree.len);
        let mut batch = beside.batch((&mut root, &mut len), tree.generation);
        write(&mut batch, self.written, turn)?;
        drop(batch);
        Ok(Grown {
            share: at,
            root,
            more: len.saturating_sub(tree.len),
            fewer: tree.len.saturating_sub(len),
            changed: beside.into_changed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, VecDeque};
    use std::convert::Infallible;
    use std::num::NonZeroUsize;
    use std::ops::Bound;

    use proptest::prelude::*;

    use super::{Parted, Written, around, enough, tend};
    use crate::merkle::bits::split;
    use crate::merkle::{Digest, Leaves, Plot, Stand, Tree};

    type Model = BTreeMap<Vec<u8>, Digest>;

    /// Keys that are often close to one another, some of them each other's
    /// beginning.
    fn key() -> impl Strategy<Value = Vec<u8>> {
        proptest::collection::vec(prop_oneof![0u8..4, any::<u8>()], 0..5)
    }

    fn written() -> impl Strategy<Value = Vec<Written>> {
        let digest = proptest::option::weighted(0.6, any::<u8>());
        let digest = digest.prop_map(|content| content.map(|content| Digest::of(&[content])));
        proptest::collection::btree_map(key(), digest, 0..120)
            .prop_map(|written| written.into_iter().collect())
    }

    /// Writes `written` to `tree`, whose plots hold what `model` says, in
    /// `hands` threads; and to `model`.
    fn write(tree: &mut Tree, model: &mut Model, written: &[Written], hands: usize) {
        let turn = |plot: &Plot, within: &[Written]| {
            let stand = plot.stand();
            let mut leaves: Model = model
                .iter()
                .filter(|(key, _)| stand.takes(key))
                .map(|(key, digest)| (key.clone(), *digest))
                .collect();
            assert!(!within.is_empty(), "a plot turns by a key in it");
            hold(&mut leaves, within);
            Ok::<_, Infallible>(plot_of(&leaves.into_iter().collect::<Leaves>()))
        };
        let hands = NonZeroUsize::new(hands).unwrap();
        tend(tree, written, hands, &turn).unwrap();
        hold(model, written);
    }

    fn hold(model: &mut Model, written: &[Written]) {
        for (key, digest) in written {
            let _was = match digest {
                Some(digest) => model.insert(key.clone(), *digest),
                None => model.remove(key),
            };
        }
    }

    fn plot_of(leaves: &Leaves) -> Option<Plot> {
        let leaves = leaves.iter().map(|(key, digest)| Stand::leaf(key, *digest));
        Some(Plot::new(&Stand::over(leaves)?, 0))
    }

    /// The tree of `model`, its keys that start with `planted` in one plot.
    fn tree_of(model: &Model, planted: Option<u8>) -> Tree {
        let mut tree = Tree::new();
        let is_planted = |key: &[u8]| planted.is_some() && key.first().copied() == planted;
        let (within, others): (Leaves, Leaves) = model
            .iter()
            .map(|(key, digest)| (key.clone(), *digest))
            .partition(|(key, _)| is_planted(key));
        for (key, digest) in others {
            let _new = tree.insert(&key, digest);
        }
        if let Some(plot) = plot_of(&within) {
            assert!(tree.batch().plant(plot), "no other key is there");
        }
        tree
    }

    const ALL: (Bound<&[u8]>, Bound<&[u8]>) = (Bound::Unbounded, Bound::Unbounded);

    proptest! {
        /// However many threads change a tree, it holds what was written, as
        /// one made afresh of that does; the seals before show what it held
        /// then.
        #[test]
        fn a_tree_is_the_same_however_many_threads_tend_it(
            held in written(),
            rounds in proptest::collection::vec((written(), 1usize..5), 1..6),
        ) {
            let mut model = Model::new();
            hold(&mut model, &held);
            let mut tree = tree_of(&model, None);
            let mut seals = VecDeque::from([(tree.seal(), model.clone())]);
            for (written, hands) in rounds {
                write(&mut tree, &mut model, &written, hands);
                prop_assert_eq!(tree.root(), tree_of(&model, None).root(), "the same");
                prop_assert_eq!(tree.len(), model.len(), "as many keys");
                for (sealed, then) in &seals {
                    let witness = tree.witness_at(sealed, ALL).unwrap();
                    let shown = witness.verify(sealed.root(), ALL).unwrap();
                    let then = then.iter().map(|(key, digest)| (key.as_slice(), *digest));
                    prop_assert_eq!(shown, then.collect::<Vec<_>>(), "as it was");
                }
                seals.push_back((tree.seal(), model.clone()));
                if seals.len() > 3 {
                    let _oldest = seals.pop_front();
                    tree.release(&seals[0].0);
                }
            }
            // Every branch still finds the keys at its ends.
            let ends = model.first_key_value().zip(model.last_key_value());
            let ends = ends.map(|((first, _), (last, _))| (first.as_slice(), last.as_slice()));
            prop_assert_eq!(tree.ends(&[]), ends, "its ends");
        }

        #[test]
        fn plots_turn_alike_however_many_threads_tend_them(
            held in written(),
            rounds in proptest::collection::vec((written(), 1usize..5), 1..4),
            planted in 0u8..4,
        ) {
            let mut model = Model::new();
            hold(&mut model, &held);
            let mut tree = tree_of(&model, Some(planted));
            for (written, hands) in rounds {
                write(&mut tree, &mut model, &written, hands);
                prop_assert_eq!(tree.root(), tree_of(&model, None).root(), "the same");
                prop_assert_eq!(tree.len(), model.len(), "as many keys");
            }
        }

        #[test]
        fn the_keys_around_one_part_from_it_before_the_place(
            written in written(),
            key in key(),
            other in key(),
        ) {
            let Some(at) = split(&key, &other) else {
                return Ok(());
            };
            let (before, within, after) = around(&written, &key, at);
            let is_within = |near: &Written| split(&near.0, &key).is_none_or(|parts| parts >= at);
            prop_assert!(within.iter().all(is_within), "alike up to there");
            prop_assert!(!before.iter().chain(after).any(is_within), "not alike");
            prop_assert_eq!([before, within, after].concat(), written, "all of them");
        }
    }

    #[test]
    fn a_tree_parts_into_subtrees_that_take_alike() {
        let digest = Digest::of(b"");
        let written: Vec<Written> = (0..4096_u16)
            .map(|key| (key.to_be_bytes().to_vec(), Some(digest)))
            .collect();
        let mut tree = Tree::new();
        for (key, _) in &written {
            let _new = tree.insert(key, digest);
        }
        let parted = Parted::of(&tree, &written, 16).unwrap();
        assert_eq!(parted.shares.len(), 16, "as many as were wanted");
        assert!(parted.others.is_empty(), "each is in one");
        for share in &parted.shares {
            assert_eq!(share.written.len(), 256, "alike");
        }
    }

    #[test]
    fn few_keys_take_few_threads() {
        let count = |count| NonZeroUsize::new(count).unwrap();
        let threads = |keys| enough(count(4), &vec![(Vec::new(), None); keys], count(16)).get();
        assert_eq!(
            [0, 1, 16, 17, 48, 49, 1000].map(threads),
            [1, 1, 1, 2, 3, 4, 4]
        );
    }

    #[test]
    fn a_failed_turn_fails_the_whole() {
        let mut model = Model::new();
        let leaves = (0..64_u8).map(|key| (vec![1, key], Some(Digest::of(&[key]))));
        let leaves: Vec<Written> = leaves.collect();
        hold(&mut model, &leaves);
        for hands in 1..3 {
            let mut tree = tree_of(&model, Some(1));
            let written = [vec![(vec![0], Some(Digest::of(b"0")))], leaves.clone()].concat();
            let failed = tend(
                &mut tree,
                &written,
                NonZeroUsize::new(hands).unwrap(),
                &|_: &Plot, _: &[Written]| Err("unread"),
            );
            assert_eq!(failed, Err("unread"));
        }
    }
}
