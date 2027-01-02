//! Which of the lists of steps in a plan one is.

use std::collections::BTreeSet;
use std::io;

use oleaph_codec::{DecodeError, Reader, put_count};

use crate::plan::{Slot, Step};
use crate::spread::returned::before;

/// The way to a list of steps from the outermost: which step of each list
/// on the way it is within, and which of the lists within that.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Place(Vec<(u32, u32)>);

impl Place {
    /// The list `nth` of those within step `at` of this one.
    pub(crate) fn within(&self, at: u32, nth: u32) -> Self {
        let mut way = self.0.clone();
        way.push((at, nth));
        Self(way)
    }

    /// The list, out of the outermost; empty when it is not there.
    pub(crate) fn of(&self, outermost: Vec<Step>) -> Vec<Step> {
        let mut steps = outermost;
        for (at, nth) in &self.0 {
            let at = usize::try_from(*at).ok();
            let step = at.and_then(|at| steps.get_mut(at));
            let mut lists = step.map(Step::within).into_iter().flatten().zip(0..);
            let list = lists.find(|(_, number)| number == nth);
            steps = list
                .map(|(list, _)| std::mem::take(list))
                .unwrap_or_default();
        }
        steps
    }

    /// The places of the rows after the list whose elements may be in the
    /// places `after` the `outermost` steps, as they are.
    pub(crate) fn returned(&self, outermost: &mut [Step], after: BTreeSet<Slot>) -> BTreeSet<Slot> {
        returned(&self.0, outermost, after)
    }

    /// Appends it: `count u32 (u32(at) u32(nth))*`.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> io::Result<()> {
        put_count(out, self.0.len())?;
        for part in self.0.iter().flat_map(|(at, nth)| [at, nth]) {
            out.extend_from_slice(&part.to_le_bytes());
        }
        Ok(())
    }

    /// Reads what [`Self::encode`] wrote.
    pub(crate) fn decode(reader: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let way = (0..reader.read::<u32>()?)
            .map(|_| Ok((reader.read()?, reader.read()?)))
            .collect::<Result<_, DecodeError>>()?;
        Ok(Self(way))
    }
}

/// The places of the rows after the list that `way` leads to from `steps`,
/// whose elements may be in the places `after` these.
fn returned(way: &[(u32, u32)], steps: &mut [Step], after: BTreeSet<Slot>) -> BTreeSet<Slot> {
    let Some(((outer, nth), way)) = way.split_first() else {
        return after;
    };
    let outer = usize::try_from(*outer).unwrap_or(usize::MAX);
    let rest = steps.get(outer.saturating_add(1)..).unwrap_or_default();
    let after = before(rest, after);
    let Some(step) = steps.get_mut(outer) else {
        return BTreeSet::new();
    };
    let after = if let Step::Combine { columns, .. } = step {
        let theirs = columns.iter().filter(|(here, _)| after.contains(here));
        theirs.map(|(_, there)| *there).collect()
    } else if let Step::Leading(leading) = step
        && *nth == 0
    {
        // What takes the next rows of an index is followed by what becomes
        // of them.
        before(&leading.steps, after)
    } else if let Step::Fixpoint(fixpoint) = step {
        // More rows are made of every column.
        let columns = fixpoint.columns.iter();
        let place = |places: &[Slot; 2]| if *nth == 0 { places[0] } else { places[1] };
        columns.map(|(_, places)| place(places)).collect()
    } else {
        after
    };
    let mut lists = step.within().into_iter().zip(0..);
    let list = lists.find(|(_, number)| number == nth);
    list.map_or_else(BTreeSet::new, |(list, _)| returned(way, list, after))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::returned;
    use crate::plan::expr::Expr;
    use crate::plan::{Fixpoint, Grown, Leading, Repeats, Slot, Step};

    #[test]
    fn what_takes_the_next_rows_is_followed_by_what_becomes_of_them() {
        let (here, there) = (Slot::FIRST, Slot::FIRST.next());
        let moved = Step::Project(vec![(there, Expr::Bound(here))], Repeats::Kept);
        let leading = Leading {
            more: Vec::new(),
            rest: there.next(),
            steps: vec![moved],
            by: Vec::new(),
            most: 1,
        };
        let mut steps = [Step::Leading(Box::new(leading))];
        let mut after = |nth| returned(&[(0, nth)], &mut steps, BTreeSet::from([there]));
        assert_eq!(after(0), BTreeSet::from([here]));
        assert_eq!(after(1), BTreeSet::from([there]));
    }

    #[test]
    fn what_makes_more_rows_of_the_newest_is_followed_by_all_columns() {
        let (found, column) = (Slot::FIRST, Slot::FIRST.next());
        let fixpoint = Fixpoint {
            first: Vec::new(),
            step: Vec::new(),
            columns: vec![("n".to_owned(), [found, column])],
            newest: column.next(),
            kept: Grown::Every,
        };
        let mut steps = [Step::Fixpoint(Box::new(fixpoint))];
        let mut after = |nth| returned(&[(0, nth)], &mut steps, BTreeSet::new());
        assert_eq!(after(0), BTreeSet::from([found]));
        assert_eq!(after(1), BTreeSet::from([column]));
    }
}
