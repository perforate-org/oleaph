//! How much the keys of a [`Strata`](super::Strata) take, and which key
//! they reach a size at, from the tallies that its pages and its maps in
//! memory keep: no walk over the keys.

use std::borrow::Cow;
use std::ops::Bound;

use oleaph_cow::Weight;

use super::Layers;
use super::range::{Piece, bounds, pieces};
use crate::state::medium::{Measure, PagedError};

impl<'a> Layers<'a> {
    /// The bytes and values of the keys between two bounds; how many keys
    /// there are [`Layers::count`] tells.
    ///
    /// Memory alone tells for a resident span. Elsewhere it is what the
    /// pages hold, less what they hold of the keys that changed, and those
    /// as memory holds them.
    pub(super) fn weigh(self, between: (Bound<&[u8]>, Bound<&[u8]>)) -> Result<Weight, PagedError> {
        let mut sum = Weight::ZERO;
        for piece in pieces(self.resident, between) {
            let within = bounds(piece.keys());
            sum = sum.plus(self.memory.weigh(within));
            if matches!(piece, Piece::Pages(_)) {
                let kept = self.pages.weigh(within)?;
                sum = sum.plus(kept.minus(self.changed.weigh(within)));
            }
        }
        Ok(sum)
    }

    /// How many keys there are, with a value or not: a walk over those that
    /// changed, as only they tell which the pages hold.
    pub(super) fn count(self) -> Result<u64, PagedError> {
        let mut sum = 0_u64;
        for piece in pieces(self.resident, (Bound::Unbounded, Bound::Unbounded)) {
            let within = bounds(piece.keys());
            sum = sum.saturating_add(self.memory.weigh(within).keys());
            if matches!(piece, Piece::Pages(_)) {
                let kept = self.pages.weigh(within)?.keys();
                sum = sum.saturating_add(kept.saturating_sub(self.changed.held(within)));
            }
        }
        Ok(sum)
    }

    /// The first key with which the keys up to it measure `target`, one at
    /// least; `None` when all of them measure less.
    ///
    /// The keys of the pages, changed or not, are the marks to look
    /// between: a search by halves finds the first at which the keys up to
    /// it measure enough. Between two of them, one after the other, all
    /// keys are in memory, whose tallies tell the one.
    pub(super) fn reaching(
        self,
        measure: Measure,
        target: u64,
    ) -> Result<Option<Cow<'a, [u8]>>, PagedError> {
        let target = target.max(1);
        let everything = (Bound::Unbounded, Bound::Unbounded);
        let (mut low, mut high) = (0, measure.of(self.pages.weigh(everything)?));
        // Before the first mark, nothing; past the last, none.
        let (mut before, mut mark) = (None, None);
        while low < high {
            let middle = low.midpoint(high);
            // The mark past `middle`, which is there: they measure more.
            let Some(key) = self.pages.reaching_by(measure, middle.saturating_add(1))? else {
                break;
            };
            let upto = measure.of(self.weigh((Bound::Unbounded, Bound::Included(&key)))?);
            if upto < target {
                low = middle.saturating_add(1);
                before = Some((key, upto));
            } else {
                high = middle;
                mark = Some(key);
            }
        }
        let (counted, skipped) = match &before {
            None => (0, 0),
            Some((key, upto)) => {
                let skipped = self.memory.weigh((Bound::Unbounded, Bound::Included(key)));
                (*upto, measure.of(skipped))
            }
        };
        let missing = target.saturating_sub(counted);
        let changed = self
            .memory
            .reaching_by(measure, skipped.saturating_add(missing));
        Ok(match (changed, mark) {
            (Some(changed), Some(mark)) if changed <= mark.as_slice() => {
                Some(Cow::Borrowed(changed))
            }
            (_, Some(mark)) => Some(Cow::Owned(mark)),
            (Some(changed), None) => Some(Cow::Borrowed(changed)),
            (None, None) => None,
        })
    }
}
