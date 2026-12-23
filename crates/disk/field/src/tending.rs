//! Keeping a tree up to date with what its fields hold and what changed
//! since.

use std::num::NonZeroUsize;
use std::panic::resume_unwind;
use std::thread;

use oleaph_crypto::merkle::{Batch, Digest, Leaves, Plot, Tree};

use crate::since::{Since, Written};
use crate::{Bounds, FieldError, Fields, Merged, Page};

/// `since`, what changed in `plot` since `page` was written, with the leaves
/// of `page` that no longer belong in `plot` as gone.
///
/// Keys that went may have left the plot smaller than the page, and others
/// written where they were since are leaves of their own.
fn own<'p>(plot: &Plot, page: &'p Page, since: &Since<'p>) -> Vec<(&'p [u8], Option<Digest>)> {
    let reach = plot.stand().reach();
    let out = page.leaves().filter(|(key, _)| !reach.takes(key));
    let mut own: Vec<_> = out.map(|(key, _)| (key, None)).collect();
    own.extend(since.iter());
    own.sort_unstable();
    own
}

/// The leaves of `plot`, of a tree kept up to date by [`tend`] with
/// `fields`: what its witnesses are made of.
///
/// They are those it had when it became this plot, whatever the tree made of
/// it after, for as long as `fields` have its page.
///
/// # Errors
///
/// When the page of the plot cannot be read.
pub fn leaves(plot: &Plot, fields: &Fields) -> Result<Leaves, FieldError> {
    let page = fields.page(plot.place())?;
    let since = Since::read(plot.note())?;
    Ok(page.digests(&own(plot, &page, &since)))
}

/// How many pages are read in one thread at least: fewer take less time than
/// starting another.
const FEW: usize = 16;

/// Keys written that lie side by side in one plot, or one in none.
struct Bed<'k> {
    first: &'k Written,
    /// The plot, and those after the first in it.
    plot: Option<(Plot, &'k [Written])>,
}

/// What a bed becomes.
enum Turned<'k> {
    /// This key, in no plot, holds this.
    Leaf(&'k Written),
    /// The plot this key is in becomes this, or goes with its last leaf.
    Plot(&'k [u8], Option<Plot>),
}

impl<'k> Bed<'k> {
    /// The beds of `written`, keys in order, in `tree`.
    fn all(tree: &Tree, written: &'k [Written]) -> Vec<Self> {
        let mut beds: Vec<Self> = Vec::new();
        let mut left = written;
        while let Some((first, after)) = left.split_first() {
            let plot = tree.plot(&first.0).map(|plot| {
                let within = after.partition_point(|(key, _)| plot.stand().takes(key));
                (plot.clone(), after.get(..within).unwrap_or_default())
            });
            let taken = plot.as_ref().map_or(0, |(_, within)| within.len());
            left = after.get(taken..).unwrap_or_default();
            beds.push(Self { first, plot });
        }
        beds
    }

    fn turned(self, fields: &Fields) -> Result<Turned<'k>, FieldError> {
        let Some((plot, within)) = self.plot else {
            return Ok(Turned::Leaf(self.first));
        };
        let page = fields.page(plot.place())?;
        let written = std::iter::once(self.first).chain(within);
        let since = Since::read(plot.note())?.with(written);
        let stand = page.becomes(&own(&plot, &page, &since));
        let becomes = stand
            .map(|stand| {
                let note = since.note(&stand.reach())?;
                Ok::<_, FieldError>(Plot::new(&stand, plot.place()).noted(note))
            })
            .transpose()?;
        Ok(Turned::Plot(&self.first.0, becomes))
    }
}

impl Turned<'_> {
    fn put(self, batch: &mut Batch<'_>) {
        match self {
            Self::Leaf((key, Some(digest))) => drop(batch.insert(key, *digest)),
            Self::Leaf((key, None)) => drop(batch.remove(key)),
            Self::Plot(key, Some(plot)) => drop(batch.turn(key, plot)),
            Self::Plot(key, None) => drop(batch.uproot(key)),
        }
    }
}

/// Brings `tree` up to date with `written`, keys in order, each with the
/// digest of what it holds now, or none for one that holds nothing.
///
/// It reads the page of every plot they are in from `fields`, in up to
/// `hands` threads.
///
/// Each plot notes what changed in it since its page was written, so nothing
/// but the tree need remember that.
///
/// # Errors
///
/// When a page cannot be read: the tree is left as it was.
pub fn tend(
    tree: &mut Tree,
    written: &[Written],
    fields: &Fields,
    hands: NonZeroUsize,
) -> Result<(), FieldError> {
    let mut beds = Bed::all(tree, written);
    let most = beds.len().div_ceil(hands.get()).max(FEW);
    let turned = thread::scope(|scope| {
        let mut shares = Vec::new();
        while beds.len() > most {
            let share = beds.split_off(beds.len().saturating_sub(most));
            shares.push(scope.spawn(|| turned(share, fields)));
        }
        let first = turned(beds, fields);
        // The last share was taken first.
        let others = shares.into_iter().rev().map(|hand| match hand.join() {
            Ok(turned) => turned,
            Err(panic) => resume_unwind(panic),
        });
        std::iter::once(first)
            .chain(others)
            .collect::<Result<Vec<_>, _>>()
    })?;
    let mut batch = tree.batch();
    turned
        .into_iter()
        .flatten()
        .for_each(|turned| turned.put(&mut batch));
    Ok(())
}

/// What each of `beds` becomes.
fn turned<'k>(beds: Vec<Bed<'k>>, fields: &Fields) -> Result<Vec<Turned<'k>>, FieldError> {
    beds.into_iter().map(|bed| bed.turned(fields)).collect()
}

/// Has `tree` name `plots`, all those of the keys within `bounds`, in place
/// of all it held there.
fn put(tree: &mut Tree, bounds: &Bounds, plots: Vec<Plot>) -> Result<(), FieldError> {
    let mut batch = tree.batch();
    batch.clear(bounds.start(), bounds.end());
    if plots.into_iter().all(|plot| batch.plant(plot)) {
        Ok(())
    } else {
        Err(FieldError::Stale)
    }
}

/// Has `tree` name the plots of `fields`, read from their files, in place of
/// all it held within their bounds.
///
/// Then it brings it up to date with `since`, every key within those that
/// changed since they were written, as [`tend`] does.
///
/// # Errors
///
/// When a file cannot be read, or the plots do not lie side by side in
/// `tree`: it is then of no use.
pub fn plant(
    tree: &mut Tree,
    (fields, since): (&Fields, &[Written]),
    hands: NonZeroUsize,
) -> Result<(), FieldError> {
    put(tree, fields.span(), fields.plots()?)?;
    tend(tree, since, fields, hands)
}

/// Has `tree` name the plots of `merged` in place of all it held within
/// their bounds.
///
/// They are to be [installed](Fields::install) in `fields` by then, and
/// `since` to be the keys within their bounds that changed since the merge
/// started, as [`tend`] takes them. The tree holds the same after it, and has
/// the same root.
///
/// # Errors
///
/// When a page cannot be read, or the tree would have another root: then
/// the fields do not hold what the state did, and the tree is of no use.
pub fn replant(
    tree: &mut Tree,
    merged: &Merged,
    (fields, since): (&Fields, &[Written]),
    hands: NonZeroUsize,
) -> Result<(), FieldError> {
    let root = tree.root();
    put(tree, merged.bounds(), merged.plots().to_vec())?;
    tend(tree, since, fields, hands)?;
    if tree.root() == root {
        Ok(())
    } else {
        Err(FieldError::Stale)
    }
}
