//! What some fields hold of one.

use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use oleaph_codec::{DecodeError, Reader};
use oleaph_crypto::merkle::{Digest, Plot, Reach};

use crate::bounds::Bounds;
use crate::field::{Content, Dated, Field, FieldId, Leaf};
use crate::{FieldError, Page};

/// What names a strip among the files of a directory: a field, and what is
/// left of it unless it is whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StripName {
    field: FieldId,
    left: Option<Left>,
}

/// What is left of a field.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Left {
    bounds: Bounds,
    /// Which of its plots show, counted from 0.
    shown: Range<usize>,
}

/// All of a field.
impl From<FieldId> for StripName {
    fn from(field: FieldId) -> Self {
        Self { field, left: None }
    }
}

impl StripName {
    /// The field it is of.
    #[must_use]
    pub const fn field(&self) -> FieldId {
        self.field
    }

    /// Adds it to `out`: `field u32 | left u8`, and if that is 1 `bounds |
    /// first plot u32 | plots end u32`.
    ///
    /// # Errors
    ///
    /// When a key is too long for its prefix.
    pub fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&self.field.get().to_le_bytes());
        out.push(u8::from(self.left.is_some()));
        let Some(Left { bounds, shown }) = &self.left else {
            return Ok(());
        };
        bounds.write(out)?;
        for plot in [shown.start, shown.end] {
            let plot = u32::try_from(plot).map_err(io::Error::other)?;
            out.extend_from_slice(&plot.to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`StripName::encode`] wrote.
    ///
    /// # Errors
    ///
    /// When the bytes are none it writes.
    pub fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let field = FieldId::new(reader.read()?);
        let left = match reader.read::<u8>()? {
            0 => None,
            1 => {
                let bounds = Bounds::read(reader)?;
                let mut plot = || {
                    let plot = reader.read::<u32>()?;
                    usize::try_from(plot).map_err(|_| DecodeError::Invalid)
                };
                let shown = plot()?..plot()?;
                Some(Left { bounds, shown })
            }
            tag => return Err(DecodeError::Tag(tag)),
        };
        Ok(Self { field, left })
    }
}

/// A field, or what is left of one: it is of the keys within its bounds, and
/// holds those in the plots that show.
#[derive(Debug, Clone)]
pub(crate) struct Strip {
    field: Arc<Field>,
    /// The keys the field is of: those it holds and every other within them.
    whole: Bounds,
    left: Option<Left>,
}

impl Strip {
    /// All of `field`, which is of the keys within `whole`.
    pub(crate) fn new(field: Field, whole: Bounds) -> Self {
        Self {
            field: Arc::new(field),
            whole,
            left: None,
        }
    }

    /// What `name` says of this, all of its field: none if that has fewer
    /// plots.
    pub(crate) fn named(self, name: &StripName) -> Option<Self> {
        let left = name.left.clone();
        let shown = left.as_ref().map_or(0..0, |left| left.shown.clone());
        let is_there = shown.start <= shown.end && shown.end <= self.field.count();
        is_there.then_some(Self { left, ..self })
    }

    /// What names it.
    pub(crate) fn name(&self) -> StripName {
        StripName {
            field: self.id(),
            left: self.left.clone(),
        }
    }

    /// The page of the plot at `place` of its field, whether it shows or not.
    pub(crate) fn page(&self, place: u64) -> Result<Page, FieldError> {
        self.field.read(place)
    }

    /// The same, whose file is at `path` too: linked from `from`, or copied if
    /// its name there is gone.
    pub(crate) fn link(&self, from: &Path, path: &Path) -> Result<Self, FieldError> {
        Ok(Self {
            field: Arc::new(self.field.link(from, path)?),
            ..self.clone()
        })
    }

    /// The number of the field it is of.
    pub(crate) fn id(&self) -> FieldId {
        self.field.id()
    }

    /// The keys it is of.
    pub(crate) fn bounds(&self) -> &Bounds {
        let left = self.left.as_ref();
        left.map_or(&self.whole, |left| &left.bounds)
    }

    /// Which plots of the field show.
    fn shown(&self) -> Range<usize> {
        let left = self.left.as_ref();
        left.map_or_else(|| 0..self.field.count(), |left| left.shown.clone())
    }

    /// The same of the keys within `bounds`, with the plots `shown`.
    fn left(&self, bounds: Bounds, shown: Range<usize>) -> Self {
        Self {
            left: Some(Left { bounds, shown }),
            ..self.clone()
        }
    }

    /// The same, but of the keys from `start` on.
    pub(crate) fn starting(&self, start: &[u8]) -> Self {
        let end = self.bounds().end().map(<[u8]>::to_vec);
        self.left(Bounds::new(start.to_vec(), end), self.shown())
    }

    /// The same, but of the keys up to before `end`, or to the last of all.
    pub(crate) fn ending(&self, end: Option<&[u8]>) -> Self {
        let start = self.bounds().start().to_vec();
        self.left(Bounds::new(start, end.map(<[u8]>::to_vec)), self.shown())
    }

    /// How many plots it has.
    pub(crate) fn count(&self) -> usize {
        self.shown().len()
    }

    /// Its plots, in the order of their keys: it reads them.
    pub(crate) fn plots(&self) -> Result<Vec<Plot>, FieldError> {
        let mut plots = self.field.plots()?;
        let shown = self.shown();
        plots.truncate(shown.end);
        Ok(plots.split_off(shown.start.min(plots.len())))
    }

    /// The leaves of its plot `plot`, counted from 0, each a key with what
    /// it holds.
    pub(crate) fn leaves(&self, plot: usize) -> Result<Vec<Leaf>, FieldError> {
        self.field.leaves(self.shown().start.saturating_add(plot))
    }

    /// The same, for another field: see [`Field::contents`].
    pub(crate) fn contents(
        &self,
        plot: usize,
    ) -> Result<Vec<(Vec<u8>, Content<'static>)>, FieldError> {
        self.field.contents(self.shown().start.saturating_add(plot))
    }

    /// The fields that laid the sheaves it has contents in.
    pub(crate) fn sheaves(&self) -> impl Iterator<Item = FieldId> {
        self.field.sheaves()
    }

    /// The leaves of its plot `plot`, counted from 0, each a key with the
    /// digest of what it holds.
    pub(crate) fn digests(&self, plot: usize) -> Result<Vec<(Vec<u8>, Digest)>, FieldError> {
        self.field.digests(self.shown().start.saturating_add(plot))
    }

    /// The keys of its leaves that have a date, in order, each with it.
    pub(crate) fn dated(&self) -> Result<Vec<Dated>, FieldError> {
        let shown = self.shown();
        let mut dated = self.field.dated()?;
        dated.retain(|(key, _)| {
            self.field
                .plot(key)
                .is_some_and(|plot| shown.contains(&plot))
        });
        Ok(dated)
    }

    /// The last of its plots that does not start after `key`, counted from
    /// 0, if one does not.
    pub(crate) fn plot(&self, key: &[u8]) -> Option<usize> {
        let shown = self.shown();
        let last = shown.len().checked_sub(1)?;
        let at = self.field.plot(key)?.checked_sub(shown.start)?;
        Some(at.min(last))
    }

    /// About how many bytes its plots from that of `first` to that of `last`
    /// take, as they are before they are packed.
    pub(crate) fn extent(&self, first: &[u8], last: &[u8]) -> u64 {
        let of = |plot: usize| self.shown().start.saturating_add(plot);
        let from = of(self.plot(first).unwrap_or_default());
        let to = self.plot(last).map(of);
        to.map_or(0, |to| self.field.extent(from..=to))
    }

    /// About how many bytes writing its field anew takes, but for what changes.
    pub(crate) fn size(&self) -> u64 {
        self.field.size()
    }

    /// What it holds under `key`.
    pub(crate) fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, FieldError> {
        let plot = self.field.plot(key);
        let Some(plot) = plot.filter(|plot| self.shown().contains(plot)) else {
            return Ok(None);
        };
        self.field.within(plot, key)
    }

    /// Itself in two: the keys before `at`, one of those it is of, and those
    /// from there on. It reads a page or two, and writes nothing.
    ///
    /// Of the plot that keys on both sides belong in, if there is one, neither
    /// shows: it gives its leaves too.
    pub(crate) fn cut(&self, at: &[u8]) -> Result<([Self; 2], Vec<Leaf>), FieldError> {
        let shown = self.shown();
        let starts_before = |plot: &usize| self.field.first(*plot).is_some_and(|key| key < at);
        let near = self.field.plot(at).unwrap_or_default();
        let near = near.clamp(shown.start, shown.end);
        // The first that starts there or after.
        let next = shown
            .end
            .min(near.saturating_add(usize::from(starts_before(&near))));
        let (mut before, mut after) = (shown.start..next, next..shown.end);
        let mut across = Vec::new();
        for plot in next.saturating_sub(1).max(shown.start)..next.saturating_add(1).min(shown.end) {
            let leaves = self.field.leaves(plot)?;
            let ends = leaves.first().zip(leaves.last());
            if ends.is_some_and(|((first, _), (last, _))| is_across(first, last, at)) {
                before.end = plot;
                after.start = plot.saturating_add(1);
                across = leaves;
            }
        }
        let bounds = self.bounds();
        let end = bounds.end().map(<[u8]>::to_vec);
        let first = Bounds::new(bounds.start().to_vec(), Some(at.to_vec()));
        let second = Bounds::new(at.to_vec(), end);
        Ok(([self.left(first, before), self.left(second, after)], across))
    }
}

/// Whether keys before `at` and keys from there on belong in the subtree
/// whose keys run from `first` to `last`.
pub(crate) fn is_across(first: &[u8], last: &[u8], at: &[u8]) -> bool {
    let reach = Reach::new(first, last);
    reach.takes(at) && reach.smallest().as_slice() < at
}

#[cfg(test)]
mod tests {
    use super::is_across;

    #[test]
    fn a_subtree_is_across_the_keys_after_its_smallest() {
        // Those that start with `a` and one of `@` to `G` belong in it.
        let (first, last) = (b"aA".as_slice(), b"aD".as_slice());
        assert!(!is_across(first, last, b"a@"), "all are from there on");
        assert!(is_across(first, last, b"aA"), "one may come before");
        assert!(is_across(first, last, b"aG"));
        assert!(!is_across(first, last, b"aH"), "all are before");
        assert!(!is_across(first, last, b"b"));
        assert!(!is_across(first, last, b"a"), "far before");
        assert!(!is_across(first, first, first), "of one key");
    }
}
