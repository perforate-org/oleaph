//! Keeping a tree up to date with what its fields hold and what changed
//! since.

use std::num::NonZeroUsize;

use oleaph_crypto::merkle::{Batch, Leaves, Plot, Tree, Written, tend as tend_tree};

use crate::since::Since;
use crate::strip::is_across;
use crate::{Bounds, FieldError, Fields, Merged};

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
    Ok(Since::of(plot)?.leaves(plot, &page))
}

/// Brings `tree` up to date with `written`, keys in order, each with the
/// digest of what it holds now, or none for one that holds nothing.
///
/// Each plot notes what changed in it since its page was written, so nothing
/// but the tree need remember that, and the hashes beside. So this reads the
/// page of a plot from `fields`, in up to `hands` threads, only for a key
/// that did not change since, or one that comes or goes.
///
/// # Errors
///
/// When a page cannot be read: the tree is then of no use.
pub fn tend(
    tree: &mut Tree,
    written: &[Written],
    fields: &Fields,
    hands: NonZeroUsize,
) -> Result<(), FieldError> {
    tend_tree(tree, written, hands, |plot, written| {
        let since = Since::of(plot)?;
        if let Some(turned) = since.turned(plot, written)? {
            return Ok(Some(turned));
        }
        let page = fields.page(plot.place())?;
        since.redrawn(plot, &page, written)
    })
}

/// Has no plot of `tree` lie across `at`: the leaves of one that does are
/// leaves of the tree itself from then on.
fn open(tree: &mut Tree, at: &[u8], fields: &Fields) -> Result<(), FieldError> {
    let around = tree.plot(at).filter(|plot| {
        let stand = plot.stand();
        is_across(stand.first(), stand.last(), at)
    });
    let Some(plot) = around else {
        return Ok(());
    };
    let leaves = leaves(plot, fields)?;
    let mut batch = tree.batch();
    let _plot = batch.uproot(at);
    for (key, digest) in leaves {
        let _new = batch.insert(&key, digest);
    }
    Ok(())
}

/// Takes out of `tree` all it held within the bounds of `fields` from `at`
/// on, once they were [split](Fields::split_off) there, and gives the tree
/// of that. It takes no longer for many keys.
///
/// # Errors
///
/// When a page cannot be read: the tree is then of no use.
pub fn cut(tree: &mut Tree, at: &[u8], fields: &Fields) -> Result<Tree, FieldError> {
    open(tree, at, fields)?;
    let rest = fields.rest(at);
    Ok(tree.split_off(rest.start(), rest.end()))
}

/// Has `tree` name `plots`, all those of the keys within `bounds`, in place
/// of all it held there.
fn put(tree: &mut Tree, bounds: &Bounds, plots: Vec<Plot>) -> Result<(), FieldError> {
    let mut batch = tree.batch();
    batch.clear(bounds.start(), bounds.end());
    fill(batch, plots)
}

/// Has the tree of `batch` name `plots` too, where it holds nothing.
fn fill(mut batch: Batch<'_>, plots: Vec<Plot>) -> Result<(), FieldError> {
    if plots.into_iter().all(|plot| batch.plant(plot)) {
        Ok(())
    } else {
        Err(FieldError::Stale)
    }
}

/// Has `tree` name `plots`, those of `fields`, in place of all it held within
/// their bounds.
///
/// # Errors
///
/// When the plots do not lie side by side in `tree`: it is then of no use.
pub fn sow(tree: &mut Tree, fields: &Fields, plots: Vec<Plot>) -> Result<(), FieldError> {
    let mut batch = tree.batch();
    fields.uproot(&mut batch);
    fill(batch, plots)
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
    sow(tree, fields, fields.plots()?)?;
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
    if let Some(end) = merged.bounds().end() {
        open(tree, end, fields)?;
    }
    put(tree, merged.bounds(), merged.plots().to_vec())?;
    tend(tree, since, fields, hands)?;
    if tree.root() == root {
        Ok(())
    } else {
        Err(FieldError::Stale)
    }
}
