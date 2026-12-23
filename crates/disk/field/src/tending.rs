//! Keeping a tree up to date with what its fields hold and what changed
//! since.

use std::num::NonZeroUsize;
use std::panic::resume_unwind;
use std::thread;

use oleaph_crypto::merkle::{Batch, Digest, Leaves, Plot, Tree};

use crate::{FieldError, Fields, Merged, Page};

/// What changed under a tree's keys since they were last merged into a
/// field: each key with the digest of what it holds now, or none for one
/// that holds nothing.
pub trait Changes: Sync {
    /// The changed keys from `start` on, in order.
    fn since(&self, start: &[u8]) -> impl Iterator<Item = (Vec<u8>, Option<Digest>)>;

    /// What `key`, one that changed, holds now.
    fn of(&self, key: &[u8]) -> Option<Digest>;
}

/// `changes` to the keys that belong in `plot`, whose leaves were those of
/// `page`, with those of `page` that no longer do as gone.
///
/// Keys that went may have left the plot smaller than the page, and others
/// written where they were since are leaves of their own.
fn own(plot: &Plot, page: &Page, changes: &impl Changes) -> Vec<(Vec<u8>, Option<Digest>)> {
    let reach = plot.stand().reach();
    let smallest = reach.smallest();
    let since = changes.since(&smallest);
    let mut own: Vec<_> = since.take_while(|(key, _)| reach.takes(key)).collect();
    let out = page.leaves().filter(|(key, _)| !reach.takes(key));
    own.extend(out.map(|(key, _)| (key.to_vec(), None)));
    own.sort_unstable();
    own
}

/// The leaves of `plot`, of a tree kept up to date by [`tend`] with
/// `fields` and `changes`: what its witnesses are made of.
///
/// # Errors
///
/// When the page of the plot cannot be read.
pub fn leaves(plot: &Plot, fields: &Fields, changes: &impl Changes) -> Result<Leaves, FieldError> {
    let page = fields.page(plot.place())?;
    let own = own(plot, &page, changes);
    Ok(page.digests(&borrowed(&own)))
}

/// `own`, as a [`Page`] takes them.
fn borrowed(own: &[(Vec<u8>, Option<Digest>)]) -> Vec<(&[u8], Option<Digest>)> {
    own.iter()
        .map(|(key, digest)| (key.as_slice(), *digest))
        .collect()
}

/// Keys written that lie side by side in one plot, or one in none.
struct Bed<'k> {
    key: &'k [u8],
    plot: Option<Plot>,
}

/// What a bed becomes.
enum Turned<'k> {
    /// This key, in no plot, holds this.
    Leaf(&'k [u8], Option<Digest>),
    /// The plot this key is in becomes this, or goes with its last leaf.
    Plot(&'k [u8], Option<Plot>),
}

impl<'k> Bed<'k> {
    /// The beds of `written`, keys in order, in `tree`.
    fn all(tree: &Tree, written: &'k [Vec<u8>]) -> Vec<Self> {
        let mut beds: Vec<Self> = Vec::new();
        for key in written {
            let last = beds.last().and_then(|bed| bed.plot.as_ref());
            if last.is_some_and(|plot| plot.stand().takes(key)) {
                continue;
            }
            let plot = tree.plot(key).cloned();
            beds.push(Self { key, plot });
        }
        beds
    }

    fn turned(self, fields: &Fields, changes: &impl Changes) -> Result<Turned<'k>, FieldError> {
        let Some(plot) = self.plot else {
            return Ok(Turned::Leaf(self.key, changes.of(self.key)));
        };
        let page = fields.page(plot.place())?;
        let own = own(&plot, &page, changes);
        let stand = page.becomes(&borrowed(&own));
        let becomes = stand.map(|stand| Plot::new(&stand, plot.place()));
        Ok(Turned::Plot(self.key, becomes))
    }
}

impl Turned<'_> {
    fn put(self, batch: &mut Batch<'_>) {
        match self {
            Self::Leaf(key, Some(digest)) => drop(batch.insert(key, digest)),
            Self::Leaf(key, None) => drop(batch.remove(key)),
            Self::Plot(key, Some(plot)) => drop(batch.turn(key, plot)),
            Self::Plot(key, None) => drop(batch.uproot(key)),
        }
    }
}

/// Brings `tree` up to date with `written`, some keys in order that
/// `changes` has. It reads the page of every plot they are in from
/// `fields`, in up to `hands` threads.
///
/// # Errors
///
/// When a page cannot be read: the tree is left as it was.
pub fn tend(
    tree: &mut Tree,
    (written, changes): (&[Vec<u8>], &impl Changes),
    fields: &Fields,
    hands: NonZeroUsize,
) -> Result<(), FieldError> {
    let mut beds = Bed::all(tree, written);
    let most = beds.len().div_ceil(hands.get()).max(1);
    let turned = thread::scope(|scope| {
        let mut shares = Vec::new();
        while !beds.is_empty() {
            let share = beds.split_off(beds.len().saturating_sub(most));
            shares.push(scope.spawn(|| {
                let turned = share.into_iter().map(|bed| bed.turned(fields, changes));
                turned.collect::<Result<Vec<_>, _>>()
            }));
        }
        // The last share was taken first.
        let turned = shares.into_iter().rev().map(|hand| match hand.join() {
            Ok(turned) => turned,
            Err(panic) => resume_unwind(panic),
        });
        turned.collect::<Result<Vec<_>, _>>()
    })?;
    let mut batch = tree.batch();
    turned
        .into_iter()
        .flatten()
        .for_each(|turned| turned.put(&mut batch));
    Ok(())
}

/// Has `tree` name the plots of `merged` in place of all it held within
/// their bounds.
///
/// They are to be [installed](Fields::install) in `fields` by then, and
/// `changes` to have only what changed since the merge started. The tree
/// holds the same after it, and has the same root.
///
/// # Errors
///
/// When a page cannot be read, or the tree would have another root: then
/// the fields do not hold what the state did, and the tree is of no use.
pub fn replant(
    tree: &mut Tree,
    merged: &Merged,
    (fields, changes): (&Fields, &impl Changes),
    hands: NonZeroUsize,
) -> Result<(), FieldError> {
    let (root, bounds) = (tree.root(), merged.bounds());
    let mut batch = tree.batch();
    batch.clear(bounds.start(), bounds.end());
    let planted = merged.plots().iter().all(|plot| batch.plant(plot.clone()));
    drop(batch);
    let written: Vec<Vec<u8>> = changes
        .since(bounds.start())
        .map(|(key, _)| key)
        .take_while(|key| {
            bounds
                .end()
                .is_none_or(|end| key.as_slice().cmp(end).is_lt())
        })
        .collect();
    tend(tree, (&written, changes), fields, hands)?;
    if planted && tree.root() == root {
        Ok(())
    } else {
        Err(FieldError::Stale)
    }
}
