//! Stretches none of which meet: which one a place is in takes a single look.
//!
//! Most of what is watched lies apart, as the names of a space do.

use std::collections::BTreeMap;

use super::{Ids, Left, WatchId};
use crate::stretch::{Place, Stretch, Until, is_past};

/// What became of a stretch to be kept with those that meet none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Kept<P> {
    Here,
    /// It meets another: it is given back.
    Meets(Stretch<P>),
}

/// Stretches that some watch, each by its start, none of which meet.
#[derive(Debug)]
pub(super) struct Apart<P>(BTreeMap<P, (Until<P>, Ids)>);

impl<P> Default for Apart<P> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<P: Place> Apart<P> {
    /// Adds that `id` watches `stretch`, unless that meets another.
    pub(super) fn add(&mut self, stretch: Stretch<P>, id: WatchId) -> Kept<P> {
        if let Some(ids) = self.find(&stretch) {
            ids.add(id);
            return Kept::Here;
        }
        if self.meeting(&stretch).next().is_some() {
            return Kept::Meets(stretch);
        }
        let (start, end) = stretch.into_parts();
        let _none = self.0.insert(start, (end, Ids::One(id)));
        Kept::Here
    }

    /// Whether it is here that `id` watches `stretch`.
    pub(super) fn has(&mut self, stretch: &Stretch<P>, id: WatchId) -> bool {
        self.find(stretch).is_some_and(|ids| ids.has(id))
    }

    pub(super) fn remove(&mut self, stretch: &Stretch<P>, id: WatchId) {
        let ids = self.find(stretch);
        if ids.is_some_and(|ids| ids.remove(id) == Left::Nothing) {
            let _gone = self.0.remove(stretch.start());
        }
    }

    pub(super) fn at(&self, place: &P, found: &mut Vec<WatchId>) {
        if let Some((_, (end, ids))) = self.0.range(..=place).next_back()
            && is_past(end, place)
        {
            found.extend(ids.each());
        }
    }

    pub(super) fn within(&self, stretch: &Stretch<P>, found: &mut Vec<WatchId>) {
        found.extend(self.meeting(stretch).flat_map(Ids::each));
    }

    /// Who watches exactly `stretch`.
    fn find(&mut self, stretch: &Stretch<P>) -> Option<&mut Ids> {
        let (end, ids) = self.0.get_mut(stretch.start())?;
        (end == stretch.end()).then_some(ids)
    }

    /// Who watches those that meet `stretch`, the last first: of those that
    /// start before its end, all but the last end before the last starts.
    fn meeting(&self, stretch: &Stretch<P>) -> impl Iterator<Item = &Ids> {
        let before = match stretch.end() {
            Until::Before(end) => self.0.range(..end),
            Until::Last => self.0.range::<P, _>(..),
        };
        let meets = |(_, (end, _)): &(&P, &(Until<P>, Ids))| is_past(end, stretch.start());
        before.rev().take_while(meets).map(|(_, (_, ids))| ids)
    }
}

#[cfg(test)]
mod tests {
    use super::{Apart, Kept, WatchId};
    use crate::stretch::{Stretch, Until};

    type Key = Box<[u8]>;

    fn stretch(start: u8, end: u8) -> Stretch<Key> {
        Stretch::new([start].into(), Until::Before([end].into()))
    }

    #[test]
    fn only_what_meets_no_other_is_kept() {
        let mut apart = Apart::default();
        let (one, other) = (WatchId::new(1), WatchId::new(2));
        assert_eq!(apart.add(stretch(2, 4), one), Kept::Here);
        assert_eq!(apart.add(stretch(2, 4), other), Kept::Here);
        for meets in [stretch(1, 3), stretch(3, 5), stretch(2, 3), stretch(1, 9)] {
            assert_eq!(apart.add(meets.clone(), one), Kept::Meets(meets));
        }
        assert_eq!(apart.add(stretch(0, 2), one), Kept::Here, "right before");
        assert_eq!(apart.add(stretch(4, 5), one), Kept::Here, "right after");

        assert!(apart.has(&stretch(4, 5), one));
        assert!(!apart.has(&stretch(4, 5), other));
        apart.remove(&stretch(2, 4), one);
        assert!(apart.has(&stretch(2, 4), other));
        apart.remove(&stretch(2, 4), other);
        assert_eq!(apart.add(stretch(3, 4), one), Kept::Here, "in its place");
    }
}
