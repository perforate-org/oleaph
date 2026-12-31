//! Places in order, and runs of them.

use std::fmt::Debug;
use std::ops::Bound;

use oleaph_graph::{Spot, Spots};
use oleaph_storage::{End, Span};

/// Something a read looks at: a key, or a spot of the graph.
pub(crate) trait Place: Ord + Clone + Debug {
    /// The place next after it, between which and it there is none; `None`
    /// after the last.
    fn next(&self) -> Option<Self>;

    /// About how many bytes it takes.
    fn size(&self) -> usize;
}

impl Place for Box<[u8]> {
    fn next(&self) -> Option<Self> {
        Some([self, [0].as_slice()].concat().into())
    }

    fn size(&self) -> usize {
        size_of::<Self>().saturating_add(self.len())
    }
}

impl Place for Spot {
    fn next(&self) -> Option<Self> {
        Self::next(*self)
    }

    fn size(&self) -> usize {
        size_of::<Self>()
    }
}

/// Where a stretch ends.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Until<P> {
    /// Before this place.
    Before(P),
    /// After every place.
    Last,
}

/// Every place from `start` on until `end`: at least one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Stretch<P> {
    start: P,
    end: Until<P>,
}

impl<P: Place> Stretch<P> {
    /// `place` alone.
    pub(crate) fn of(place: P) -> Self {
        let end = place.next().map_or(Until::Last, Until::Before);
        Self { start: place, end }
    }

    /// That from `start` until `end`, which is past it.
    pub(crate) const fn new(start: P, end: Until<P>) -> Self {
        Self { start, end }
    }

    pub(crate) const fn start(&self) -> &P {
        &self.start
    }

    pub(crate) const fn end(&self) -> &Until<P> {
        &self.end
    }

    pub(crate) fn into_parts(self) -> (P, Until<P>) {
        (self.start, self.end)
    }

    /// Whether `place` is in it.
    pub(crate) fn has(&self, place: &P) -> bool {
        self.start <= *place && is_past(&self.end, place)
    }

    /// About how many bytes it takes.
    pub(crate) fn size(&self) -> usize {
        let end = match &self.end {
            Until::Before(end) => end.size(),
            Until::Last => 0,
        };
        self.start.size().saturating_add(end)
    }
}

/// Whether `end` is past `place`.
pub(crate) fn is_past<P: Ord>(end: &Until<P>, place: &P) -> bool {
    match end {
        Until::Before(end) => place < end,
        Until::Last => true,
    }
}

impl Stretch<Box<[u8]>> {
    /// The keys from `start` to `end`, if there may be some.
    pub(crate) fn between(start: Bound<&[u8]>, end: Bound<&[u8]>) -> Option<Self> {
        let after = |key: &[u8]| -> Box<[u8]> { [key, &[0]].concat().into() };
        let start = match start {
            Bound::Included(start) => start.into(),
            Bound::Excluded(start) => after(start),
            Bound::Unbounded => Box::default(),
        };
        let end = match end {
            Bound::Included(end) => Until::Before(after(end)),
            Bound::Excluded(end) => Until::Before(end.into()),
            Bound::Unbounded => Until::Last,
        };
        is_past(&end, &start).then_some(Self { start, end })
    }
}

impl From<&Span> for Stretch<Box<[u8]>> {
    fn from(span: &Span) -> Self {
        let end = match span.end() {
            End::Before(end) => Until::Before(end.as_slice().into()),
            End::Unbounded | _ => Until::Last,
        };
        let start = span.start().into();
        Self { start, end }
    }
}

impl From<&Spots> for Stretch<Spot> {
    fn from(spots: &Spots) -> Self {
        let end = spots.end().next().map_or(Until::Last, Until::Before);
        let start = *spots.start();
        Self { start, end }
    }
}

#[cfg(test)]
mod tests {
    use oleaph_graph::{GlobalVertexId, GraphRead, Spot, Vgp};

    use super::{Place as _, Stretch, Until};

    #[test]
    fn a_stretch_takes_the_room_of_both_its_ends() {
        let key = |length| vec![0_u8; length].into_boxed_slice();
        let short = Stretch::new(key(1), Until::Last).size();
        assert!(short > 1);
        assert_eq!(Stretch::new(key(9), Until::Last).size(), short + 8);
        let both = Stretch::new(key(1), Until::Before(key(1)));
        assert_eq!(both.size(), 2 * short);

        let vertex = GlobalVertexId::new(Vgp::new(1), lara_graph::NodeId::new(1));
        let spots = Spot::read_by(&GraphRead::Labels(vertex)).unwrap();
        assert_eq!(spots.start().size(), size_of::<Spot>());
    }
}
