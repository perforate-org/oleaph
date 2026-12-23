//! The fields of a state, side by side.

use std::ops::{Bound, Range};
use std::path::Path;
use std::sync::Arc;

use oleaph_crypto::merkle::Plot;

use crate::bounds::Bounds;
use crate::field::{Field, FieldId, Leaf};
use crate::leaves::Leaves;
use crate::merge::{Merged, Merging};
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
    /// The fields `ids` of the files in `dir`, in the order of their keys,
    /// with their plots: `dir` may hold others too. Together they are of
    /// the keys within `bounds`, or there are none yet.
    ///
    /// # Errors
    ///
    /// When a file is not there or cannot be read, or the fields are not of
    /// every key within `bounds`.
    pub fn open(
        dir: &Path,
        bounds: Bounds,
        ids: &[FieldId],
    ) -> Result<(Self, Vec<Plot>), FieldError> {
        let nursery = Nursery::open(dir)?;
        let (mut held, mut plots) = (Vec::new(), Vec::new());
        for &id in ids {
            let (field, its) = Field::open(&nursery.path(id), id)?;
            held.push(Arc::new(field));
            plots.extend(its);
        }
        if !held.is_empty() && !are_all(&held, &bounds) {
            return Err(FieldError::Order);
        }
        let held = held.into();
        let fields = Self {
            nursery,
            bounds,
            held,
        };
        Ok((fields, plots))
    }

    /// Their numbers, in the order of their keys: what [`Fields::open`]
    /// takes.
    pub fn ids(&self) -> impl Iterator<Item = FieldId> {
        self.held.iter().map(|field| field.id())
    }

    /// The bounds of each, in the order of their keys.
    pub fn bounds(&self) -> impl Iterator<Item = &Bounds> {
        self.held.iter().map(|field| field.bounds())
    }

    /// Which of them is of `key`, unless there are none.
    #[must_use]
    pub fn of(&self, key: &[u8]) -> Option<usize> {
        self.held
            .partition_point(|field| field.bounds().start() <= key)
            .checked_sub(1)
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
    pub fn leaves(
        &self,
        start: Bound<&[u8]>,
    ) -> impl Iterator<Item = Result<Leaf, FieldError>> + use<> {
        let (Bound::Included(from) | Bound::Excluded(from)) = start else {
            return Leaves::new(Arc::clone(&self.held), (0, 0)).skip_while(before(start));
        };
        let field = self.of(from).unwrap_or_default();
        let plot = self.held.get(field).and_then(|field| field.plot(from));
        let next = (field, plot.unwrap_or_default());
        Leaves::new(Arc::clone(&self.held), next).skip_while(before(start))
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

/// Whether a leaf is before those from `start` on.
fn before(start: Bound<&[u8]>) -> impl FnMut(&Result<Leaf, FieldError>) -> bool + use<> {
    let start = start.map(<[u8]>::to_vec);
    move |leaf| match (leaf, &start) {
        (Ok((key, _)), Bound::Included(start)) => key < start,
        (Ok((key, _)), Bound::Excluded(start)) => key <= start,
        (Ok(_), Bound::Unbounded) | (Err(_), _) => false,
    }
}

/// Whether `fields` lie side by side and are of every key within `whole`.
fn are_all(fields: &[Arc<Field>], whole: &Bounds) -> bool {
    let mut next = Some(whole.start().to_vec());
    let side_by_side = fields.iter().all(|field| {
        let bounds = field.bounds();
        let was = std::mem::replace(&mut next, bounds.end().map(<[u8]>::to_vec));
        was.as_deref() == Some(bounds.start())
    });
    side_by_side && next.as_deref() == whole.end()
}
