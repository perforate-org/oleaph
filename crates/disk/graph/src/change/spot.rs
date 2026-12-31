//! Where a read looks and a change shows, as places in one order: whoever
//! keeps what a read found learns from them whether a change may have changed
//! it.
//!
//! What a read of a vertex looks at is next to what other reads of the same
//! vertex do, and all of a vertex is one run of spots. So are the vertices of
//! a label, by their names, and all vertices:
//!
//! ```text
//! 127       120 119     112 111           96 95     32 31           0
//! | LISTED    | 0         | label, 1 up    | vertex  | 0            |
//! | OF_VERTEX | 0         | 0              | vertex  | facet        |
//! ```

use std::ops::RangeInclusive;

use lara_graph::{Direction, NodeLabel};

use crate::id::{GlobalVertexId, Step};
use crate::read::{GraphRead, Roster};

/// What of a vertex a read looks at: its labels, one of its properties, or
/// its edges of one label in one direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Facet(u32);

const PROPERTY: u32 = 1 << 24;
const EDGES: u32 = 2 << 24;

impl Facet {
    const FIRST: Self = Self::LABELS;
    const LABELS: Self = Self(0);
    const LAST: Self = Self(u32::MAX);

    const fn property(id: u16) -> Self {
        Self(PROPERTY | widened(id))
    }

    const fn properties() -> RangeInclusive<Self> {
        Self::property(0)..=Self::property(u16::MAX)
    }

    const fn edges(step: Step) -> Self {
        let direction = match step.direction() {
            Direction::Outgoing => 0,
            Direction::Incoming => 1 << 16,
            Direction::Undirected => 2 << 16,
        };
        Self(EDGES | direction | widened(step.label().id()))
    }
}

/// `id`, wider.
const fn widened(id: u16) -> u32 {
    let [low, high] = id.to_le_bytes();
    u32::from_le_bytes([low, high, 0, 0])
}

/// One place a read of a graph looks at, and a change of it shows at. What
/// reads and changes tell are runs of them: a change may change what a read
/// found if theirs overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Spot(u128);

/// Some spots, one after another.
pub type Spots = RangeInclusive<Spot>;

const LISTED: u128 = 1 << 120;

impl Spot {
    /// The spot after it; `None` after the last there may be.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }

    fn of(vertex: GlobalVertexId, facet: Facet) -> Self {
        Self(u128::from(vertex.to_bits()) << 32 | u128::from(facet.0))
    }

    /// Where `vertex` is listed among those with `label`, or among all.
    fn listed(label: Option<NodeLabel>, vertex: GlobalVertexId) -> Self {
        let label = label.map_or(0, |label| widened(label.id()).saturating_add(1));
        Self(LISTED | u128::from(label) << 96 | u128::from(vertex.to_bits()) << 32)
    }

    /// The one spot of `vertex` where an edge along `step` shows.
    pub(crate) fn at_edges(vertex: GlobalVertexId, step: Step) -> Spots {
        only(Self::of(vertex, Facet::edges(step)))
    }

    /// The one where its property `id` does.
    pub(crate) fn at_property(vertex: GlobalVertexId, id: u16) -> Spots {
        only(Self::of(vertex, Facet::property(id)))
    }

    /// The one where its labels do.
    pub(crate) fn at_labels(vertex: GlobalVertexId) -> Spots {
        only(Self::of(vertex, Facet::LABELS))
    }

    /// The one where `vertex` is listed among those with `label`, or among
    /// all.
    pub(crate) fn at_list(label: Option<NodeLabel>, vertex: GlobalVertexId) -> Spots {
        only(Self::listed(label, vertex))
    }

    /// All of `vertex`.
    pub(crate) fn at_all(vertex: GlobalVertexId) -> Spots {
        within(vertex, Facet::FIRST..=Facet::LAST)
    }
}

const fn only(spot: Spot) -> Spots {
    spot..=spot
}

fn within(vertex: GlobalVertexId, facets: RangeInclusive<Facet>) -> Spots {
    Spot::of(vertex, *facets.start())..=Spot::of(vertex, *facets.end())
}

impl GraphRead {
    /// Where the read looks: what it found stands until a change shows there.
    /// `None` for one that looks at more than changes tell of.
    #[must_use]
    pub fn spots(&self) -> Option<Spots> {
        Some(match self {
            Self::Neighbors(of) | Self::Edges(of) | Self::Degree(of) => {
                Spot::at_edges(of.vertex(), Step::new(of.label(), of.direction()))
            }
            Self::Between(ends) => {
                let step = Step::new(ends.label(), Direction::Outgoing);
                Spot::at_edges(ends.from(), step)
            }
            Self::Property(vertex, property) => Spot::at_property(*vertex, property.id()),
            Self::Properties(vertex) => within(*vertex, Facet::properties()),
            Self::Labels(vertex) => Spot::at_labels(*vertex),
            Self::Incident(vertex, _) => within(*vertex, Facet(EDGES)..=Facet::LAST),
            Self::Room(_) => return None,
        })
    }
}

impl Roster {
    /// Where the roster looks, as [`GraphRead::spots`] says of a read.
    #[must_use]
    pub fn spots(&self) -> Spots {
        let vertices = self.vertices();
        let of = |vertex: &GlobalVertexId| Spot::listed(self.label(), *vertex);
        of(vertices.start())..=of(vertices.end())
    }

    /// Where it looked to list `page`: no further than its last, if that is as
    /// many as it wants.
    #[must_use]
    pub fn spots_to(&self, page: &[GlobalVertexId]) -> Spots {
        let spots = self.spots();
        let last = page.last().filter(|_| page.len() >= self.most());
        let end = last.map_or(*spots.end(), |last| Spot::listed(self.label(), *last));
        *spots.start()..=end
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId};

    use super::*;
    use crate::id::Vgp;
    use crate::value::AnyProperty;

    fn overlap(one: &Spots, other: &Spots) -> bool {
        one.start() <= other.end() && other.start() <= one.end()
    }

    #[test]
    fn a_read_looks_only_at_what_it_reads() {
        let vertex = |node| GlobalVertexId::new(Vgp::new(3), NodeId::new(node));
        let [v, w] = [1, 2].map(vertex);
        let step = |label, direction| Step::new(EdgeLabel::new(label), direction);
        let knows = step(7, Direction::Outgoing);
        let property = |id| GraphRead::Property(v, AnyProperty::new(id));
        let changes = [
            Spot::at_labels(v),
            Spot::at_property(v, 7),
            Spot::at_property(v, u16::MAX),
            Spot::at_edges(v, knows),
            Spot::at_edges(v, step(u16::MAX, Direction::Undirected)),
            Spot::at_list(None, v),
            Spot::at_list(Some(NodeLabel::new(0)), v),
            Spot::at_all(w),
        ];
        let seen = |spots: &Spots| -> Vec<usize> {
            let seen = changes.iter().enumerate();
            seen.filter(|(_, change)| overlap(spots, change))
                .map(|(at, _)| at)
                .collect()
        };
        let along = |step: Step| crate::read::Neighbors::along(v, step);
        for (read, sees) in [
            (GraphRead::Labels(v), vec![0]),
            (property(7), vec![1]),
            (property(8), vec![]),
            (GraphRead::Properties(v), vec![1, 2]),
            (GraphRead::Neighbors(along(knows)), vec![3]),
            (
                GraphRead::Degree(along(step(7, Direction::Incoming))),
                vec![],
            ),
            (GraphRead::Incident(v, 1), vec![3, 4]),
            (GraphRead::Incident(w, 1), vec![7]),
        ] {
            assert_eq!(seen(&read.spots().unwrap()), sees, "{read:?}");
        }
        assert_eq!(GraphRead::Room(Vgp::new(3)).spots(), None);
        let roster = |label| Roster::new(label, Vgp::new(3)..=Vgp::new(3), 1).spots();
        assert_eq!(seen(&roster(None)), [5]);
        assert_eq!(seen(&roster(Some(NodeLabel::new(0)))), [6]);
        assert_eq!(seen(&roster(Some(NodeLabel::new(1)))), [0_usize; 0]);
        assert_eq!(seen(&Spot::at_all(v)), [0, 1, 2, 3, 4]);
        let every = Roster::new(None, Vgp::new(3)..=Vgp::new(3), 1);
        let before = vertex(0);
        for (page, sees) in [(&[][..], vec![5]), (&[before], vec![]), (&[v], vec![5])] {
            assert_eq!(seen(&every.spots_to(page)), sees, "{page:?}");
        }
        let two = Roster::new(None, Vgp::new(3)..=Vgp::new(3), 2);
        assert_eq!(seen(&two.spots_to(&[before])), [5], "it wants more");
    }

    #[test]
    fn the_next_spot_is_one_on() {
        let spot = Spot(4);
        assert_eq!(spot.next(), Some(Spot(5)));
        assert_eq!(Spot(u128::MAX).next(), None);
    }
}
