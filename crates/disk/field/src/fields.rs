//! The fields of a state, side by side.

use std::ops::{Bound, Range};
use std::path::Path;
use std::sync::Arc;

use oleaph_codec::Order;
use oleaph_crypto::merkle::Plot;

use crate::bounds::Bounds;
use crate::field::{Field, FieldId, Leaf};
use crate::leaves::{Leaves, which};
use crate::merge::{Merged, Merging};
use crate::naming::Naming;
use crate::nursery::Nursery;
use crate::{FieldError, Page};

/// Files that hold what a state held under its keys within some bounds: as
/// it was, but for what changed since a part of them was last
/// [merged](Fields::merging), which is kept elsewhere.
///
/// A clone is the same fields as they are now, whatever is installed after.
/// Files stay in the directory until [`Fields::sweep`] takes them out.
#[derive(Debug, Clone)]
pub struct Fields {
    nursery: Nursery,
    bounds: Bounds,
    /// In the order of their keys: each ends where the next starts, and
    /// together they are of every key within the bounds, unless there are
    /// none.
    held: Arc<[Arc<Field>]>,
}

impl Fields {
    /// The fields `ids` of the files in `dir`, in the order of their keys:
    /// `dir` may hold others too. Together they are of
    /// the keys within `bounds`, or there are none yet. `naming` names what
    /// they hold, those written later too.
    ///
    /// # Errors
    ///
    /// When a file is not there or cannot be read, or the fields are not of
    /// every key within `bounds`.
    pub fn open(
        dir: &Path,
        bounds: Bounds,
        ids: &[FieldId],
        naming: Naming,
    ) -> Result<Self, FieldError> {
        Self::opened(Nursery::open(dir, naming)?, bounds, ids)
    }

    /// Others of the files in the same directory, `ids`, of keys within the
    /// same bounds, whose contents `naming` names: none, for no `ids`. What
    /// is written of either is numbered apart from the other's.
    ///
    /// # Errors
    ///
    /// As [`Fields::open`].
    pub fn beside(&self, ids: &[FieldId], naming: Naming) -> Result<Self, FieldError> {
        Self::opened(self.nursery.named(naming), self.bounds.clone(), ids)
    }

    /// The fields `ids` whose files are in `nursery`, as [`Fields::open`]
    /// says.
    fn opened(nursery: Nursery, bounds: Bounds, ids: &[FieldId]) -> Result<Self, FieldError> {
        let held = ids
            .iter()
            .map(|&id| Ok(Arc::new(nursery.opened(id)?)))
            .collect::<Result<_, FieldError>>()?;
        let fields = Self {
            nursery,
            bounds,
            held,
        };
        if fields.held.is_empty() || fields.bounds.are_all_of(fields.bounds()) {
            Ok(fields)
        } else {
            Err(FieldError::Order)
        }
    }

    /// Whether there are none yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    /// Their numbers, in the order of their keys: what [`Fields::open`]
    /// takes.
    pub fn ids(&self) -> impl Iterator<Item = FieldId> {
        self.held.iter().map(|field| field.id())
    }

    /// The bounds of each, in the order of their keys.
    pub fn bounds(&self) -> impl Iterator<Item = Bounds> {
        self.held.iter().map(|field| field.bounds().clone())
    }

    /// The bounds of all of them together.
    #[must_use]
    pub const fn span(&self) -> &Bounds {
        &self.bounds
    }

    /// Their plots, in the order of their keys, read from the files.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub fn plots(&self) -> Result<Vec<Plot>, FieldError> {
        let mut plots = Vec::new();
        for field in &*self.held {
            plots.extend(field.plots()?);
        }
        Ok(plots)
    }

    /// Which of them is of `key`, unless there are none.
    #[must_use]
    pub fn of(&self, key: &[u8]) -> Option<usize> {
        which(&self.held, key)
    }

    /// About how many bytes the plots of the keys from `first` to `last`
    /// take in the files.
    #[must_use]
    pub fn extent(&self, first: &[u8], last: &[u8]) -> u64 {
        let from = self.of(first).unwrap_or_default();
        let fields = self.of(last).and_then(|to| self.held.get(from..=to));
        let fields = fields.into_iter().flatten();
        fields.map(|field| field.extent(first, last)).sum()
    }

    /// What they hold under `key`.
    ///
    /// # Errors
    ///
    /// When the file cannot be read.
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, FieldError> {
        let field = self.of(key).and_then(|at| self.held.get(at));
        field.map_or(Ok(None), |field| field.get(key))
    }

    /// The page of the plot at `place`, one of theirs.
    ///
    /// # Errors
    ///
    /// When none of them has it, or the file cannot be read.
    pub fn page(&self, place: u64) -> Result<Page, FieldError> {
        let id = FieldId::holding(place);
        let mut held = self.held.iter();
        let field = held.find(|field| field.id() == id);
        field
            .ok_or_else(|| FieldError::Missing {
                path: self.nursery.path(id),
                place,
            })?
            .read(place)
    }

    /// Every leaf from `start` on, in the order of their keys, each a key
    /// with what it holds.
    #[must_use]
    pub fn leaves(&self, start: Bound<&[u8]>) -> Leaves {
        self.walk(Order::Ascending, start)
    }

    /// Every leaf from `first` on, in `order`, as [`Fields::leaves`] gives
    /// them.
    #[must_use]
    pub fn walk(&self, order: Order, first: Bound<&[u8]>) -> Leaves {
        Leaves::new(Arc::clone(&self.held), order, first)
    }

    /// Those at `which`, counted in the order of their keys, to write anew
    /// with the changes since: all there are, for none of `which`.
    #[must_use]
    pub fn merging(&self, which: Range<usize>) -> Merging {
        let which = self.held.get(which).filter(|which| !which.is_empty());
        let old = which.map_or_else(|| Arc::clone(&self.held), Arc::from);
        Merging::new(self.nursery.clone(), old, &self.bounds)
    }

    /// Puts what a merge wrote in place of the fields it was of.
    ///
    /// # Errors
    ///
    /// [`FieldError::Stale`] when some of those are no longer there.
    pub fn install(&mut self, merged: &Merged) -> Result<(), FieldError> {
        self.held = merged.in_place(&self.held).ok_or(FieldError::Stale)?;
        Ok(())
    }

    /// Leaves none of them, as before the first was written.
    pub fn clear(&mut self) {
        self.held = Arc::default();
    }

    /// Moves the leaves at or after `at` into `into`, fields of as many
    /// keys in another directory, which are none yet. Only the field `at`
    /// is in is written anew: the files after it are linked.
    ///
    /// # Errors
    ///
    /// When a file cannot be read, linked or written, or `into` has fields:
    /// both are left as they were.
    pub fn split_off(&mut self, at: &[u8], into: &mut Self) -> Result<(), FieldError> {
        if !into.held.is_empty() || into.bounds != self.bounds {
            return Err(FieldError::Order);
        }
        let Some((cut, field)) = self.at(at) else {
            return Ok(());
        };
        let after = self.held.get(cut..).and_then(<[_]>::split_first);
        let after = after.map_or(&[][..], |(_, after)| after);
        let (_, right) = halves(&field, at)?;

        into.nursery.sweep(&[])?;
        // Linked first, so that the one written is numbered after them.
        let mut moved = Vec::with_capacity(after.len().saturating_add(1));
        for whole in after {
            moved.push(Arc::new(into.nursery.adopt(&self.nursery, whole.id())?));
        }
        let first = into.sown(self.bounds.start(), field.bounds().end(), &right)?;
        moved.insert(0, first);
        into.nursery.sync()?;
        self.truncate(at)?;
        into.held = moved.into();
        Ok(())
    }

    /// Leaves the keys before `at` alone: the field `at` is in is written
    /// anew, and the files of it and of those after stay in the directory.
    ///
    /// # Errors
    ///
    /// When a file cannot be read or written: they are left as they were.
    pub fn truncate(&mut self, at: &[u8]) -> Result<(), FieldError> {
        let Some((cut, field)) = self.at(at) else {
            return Ok(());
        };
        let (left, _) = halves(&field, at)?;
        let last = self.sown(field.bounds().start(), self.bounds.end(), &left)?;
        self.nursery.sync()?;
        let before = self.held.get(..cut).unwrap_or_default();
        self.held = [before, &[last]].concat().into();
        Ok(())
    }

    /// The field that is of `key`, and which of them it is.
    fn at(&self, key: &[u8]) -> Option<(usize, Arc<Field>)> {
        let of = self.of(key)?;
        Some((of, Arc::clone(self.held.get(of)?)))
    }

    /// A new field of the keys from `start` on to before `end`, which holds
    /// `leaves`.
    fn sown(
        &self,
        start: &[u8],
        end: Option<&[u8]>,
        leaves: &[Leaf],
    ) -> Result<Arc<Field>, FieldError> {
        let bounds = Bounds::new(start.to_vec(), end.map(<[u8]>::to_vec));
        Ok(Arc::new(self.nursery.write(&bounds, leaves)?.0))
    }

    /// Takes the files of the fields `gone`, none of its own, out of the
    /// directory, as [`Fields::sweep`] does.
    ///
    /// # Errors
    ///
    /// When a file cannot be taken out.
    pub fn remove(&self, gone: &[FieldId]) -> Result<(), FieldError> {
        Ok(self.nursery.remove(gone)?)
    }

    /// Takes the files out of the directory that are neither theirs nor of
    /// `kept`, such as those of the last checkpoint. One still read by a
    /// clone goes from the disk as the clone is dropped.
    ///
    /// # Errors
    ///
    /// When the directory cannot be read or a file cannot be taken out.
    pub fn sweep(&self, kept: &[FieldId]) -> Result<(), FieldError> {
        let kept: Vec<FieldId> = self.ids().chain(kept.iter().copied()).collect();
        Ok(self.nursery.sweep(&kept)?)
    }
}

/// The leaves of `field` before `at`, and those from there on.
fn halves(field: &Arc<Field>, at: &[u8]) -> Result<(Vec<Leaf>, Vec<Leaf>), FieldError> {
    let alone = Leaves::new(
        Arc::from([Arc::clone(field)]),
        Order::Ascending,
        Bound::Unbounded,
    );
    let mut left = alone.collect::<Result<Vec<_>, _>>()?;
    let right = left.split_off(left.partition_point(|(key, _)| key.as_slice() < at));
    Ok((left, right))
}
