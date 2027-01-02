//! The fields of a state, side by side.

use std::ops::{Bound, Range};
use std::path::Path;
use std::sync::Arc;

use oleaph_codec::Order;
use oleaph_crypto::merkle::{Batch, Digest, Plot};
use oleaph_hands::{most, split};

use crate::bounds::Bounds;
use crate::dates::Dated;
use crate::field::{FieldId, Leaf};
use crate::leaves::{Leaves, which};
use crate::merge::{Merged, Merging};
use crate::naming::Naming;
use crate::nursery::Nursery;
use crate::strip::{Strip, StripName};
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
    held: Arc<[Arc<Strip>]>,
}

impl Fields {
    /// The fields `names` of the files in `dir`, in the order of their keys:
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
        names: &[StripName],
        naming: Naming,
    ) -> Result<Self, FieldError> {
        Self::opened(Nursery::open(dir, naming)?, bounds, names)
    }

    /// Others of the files in the same directory, `names`, of keys within the
    /// same bounds, whose contents `naming` names: none, for no `names`. What
    /// is written of either is numbered apart from the other's.
    ///
    /// # Errors
    ///
    /// As [`Fields::open`].
    pub fn beside(&self, names: &[StripName], naming: Naming) -> Result<Self, FieldError> {
        Self::opened(self.nursery.named(naming), self.bounds.clone(), names)
    }

    /// The fields `names` whose files are in `nursery`, as [`Fields::open`]
    /// says.
    fn opened(nursery: Nursery, bounds: Bounds, names: &[StripName]) -> Result<Self, FieldError> {
        let open = |name| Ok::<_, FieldError>(Arc::new(nursery.opened(name)?));
        let held = split(names.iter().collect(), most(), open)?.into();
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

    /// Their names, in the order of their keys: what [`Fields::open`]
    /// takes.
    pub fn names(&self) -> impl Iterator<Item = StripName> {
        self.held.iter().map(|strip| strip.name())
    }

    /// The numbers of their files, in the order of their keys.
    pub fn ids(&self) -> impl Iterator<Item = FieldId> {
        self.held.iter().map(|strip| strip.id())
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

    /// Takes out of the tree of `batch` all that it holds within their bounds.
    pub(crate) fn uproot(&self, batch: &mut Batch<'_>) {
        batch.clear(self.bounds.start(), self.bounds.end());
    }

    /// Those of the keys of all of them from `at` on.
    pub(crate) fn rest(&self, at: &[u8]) -> Bounds {
        Bounds::new(at.to_vec(), self.bounds.end().map(<[u8]>::to_vec))
    }

    /// Their plots, in the order of their keys, read from the files.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub fn plots(&self) -> Result<Vec<Plot>, FieldError> {
        let fields = self.held.iter().collect();
        let plots = split(fields, most(), |field: &Arc<Strip>| field.plots())?;
        Ok(plots.into_iter().flatten().collect())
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

    /// About how many bytes the plots of the field at `at` take in its file,
    /// counted in the order of their keys.
    #[must_use]
    pub fn size(&self, at: usize) -> u64 {
        self.held.get(at).map_or(0, |strip| strip.size())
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
            .page(place)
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
        Leaves::new(Arc::clone(&self.held), (order, first), Strip::leaves)
    }

    /// Every leaf from `first` on, in the order of their keys, each a key
    /// with the digest by which the tree names what it holds: it reads no
    /// long content.
    #[must_use]
    pub fn digests(&self, first: Bound<&[u8]>) -> Leaves<Digest> {
        let from = (Order::Ascending, first);
        Leaves::new(Arc::clone(&self.held), from, Strip::digests)
    }

    /// The keys of the leaves whose contents have a [date](Naming::dated), in
    /// order, each with it: it reads no page.
    ///
    /// # Errors
    ///
    /// When a file cannot be read.
    pub fn dated(&self) -> Result<Vec<Dated>, FieldError> {
        let mut dated = Vec::new();
        for field in &*self.held {
            dated.extend(field.dated()?);
        }
        Ok(dated)
    }

    /// Those at `which`, counted in the order of their keys, to write anew
    /// with the changes since: all there are, for none of `which`.
    #[must_use]
    pub fn merging(&self, which: Range<usize>) -> Merging {
        let which = self.held.get(which).filter(|which| !which.is_empty());
        let old = which.map_or_else(|| Arc::clone(&self.held), Arc::from);
        Merging::new(self.nursery.clone(), old, &self.bounds)
    }

    /// What writes fields of the keys within `bounds`, whatever these hold
    /// there: for [others](Fields::sown) to take the place of these whole.
    #[must_use]
    pub fn sowing(&self, bounds: &Bounds) -> Merging {
        Merging::new(self.nursery.clone(), Arc::default(), bounds)
    }

    /// The fields that `sown` wrote side by side, in the order of their keys, as
    /// those of all the keys these are of, and the plots of all of them.
    ///
    /// # Errors
    ///
    /// When they are not of every key together.
    pub fn sown(&self, sown: Vec<Merged>) -> Result<(Self, Vec<Plot>), FieldError> {
        let bounds = sown.iter().map(|merged| merged.bounds().clone());
        if !self.bounds.are_all_of(bounds) {
            return Err(FieldError::Order);
        }
        let (held, plots): (Vec<_>, Vec<_>) = sown.into_iter().map(Merged::into_fields).unzip();
        let fields = Self {
            held: held.into_iter().flatten().collect(),
            ..self.clone()
        };
        Ok((fields, plots.into_iter().flatten().collect()))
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

    /// Hands on what they are of from `at` on, as fields of as many keys
    /// whose files are in the same directory yet: they are to
    /// [move](Fields::moved) to one of their own before this one is next
    /// [swept](Fields::sweep). It writes nothing, and reads a page or two.
    ///
    /// Of a plot that keys on both sides belong in, neither holds the leaves
    /// any more: it gives those too.
    ///
    /// # Errors
    ///
    /// When a file cannot be read: they are left as they were.
    pub fn split_off(&mut self, at: &[u8]) -> Result<(Self, Vec<Leaf>), FieldError> {
        let which = self.of(at).unwrap_or_default();
        let (before, from) = self.held.split_at_checked(which).unwrap_or_default();
        let Some((strip, after)) = from.split_first() else {
            return Ok((self.clone(), Vec::new()));
        };
        let ([last, first], across) = strip.cut(at)?;
        // Together each side is of every key still, and has none on the
        // other.
        let last = Arc::new(last.ending(self.bounds.end()));
        let first = Arc::new(first.starting(self.bounds.start()));
        let right = Self {
            nursery: self.nursery.clone(),
            bounds: self.bounds.clone(),
            held: [&[first], after].concat().into(),
        };
        self.held = [before, &[last]].concat().into();
        Ok((right, across))
    }

    /// The same fields in the directory `dir`, where none are: their files
    /// are linked there.
    ///
    /// # Errors
    ///
    /// When a file cannot be linked or read.
    pub fn moved(&self, dir: &Path) -> Result<Self, FieldError> {
        let nursery = Nursery::open(dir, self.nursery.naming())?;
        nursery.sweep(&[])?;
        self.kept_in(nursery)
    }

    /// The same fields in the directory of `home`, which has none yet, as
    /// [`Fields::moved`] says.
    ///
    /// # Errors
    ///
    /// As [`Fields::moved`].
    pub fn joining(&self, home: &Self) -> Result<Self, FieldError> {
        self.kept_in(home.nursery.clone())
    }

    /// The same fields, whose files are linked in `nursery`.
    fn kept_in(&self, nursery: Nursery) -> Result<Self, FieldError> {
        let strips = self.held.iter();
        let held = strips
            .map(|strip| Ok(Arc::new(nursery.adopt(&self.nursery, strip)?)))
            .collect::<Result<_, FieldError>>()?;
        nursery.sync()?;
        Ok(Self {
            nursery,
            bounds: self.bounds.clone(),
            held,
        })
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
