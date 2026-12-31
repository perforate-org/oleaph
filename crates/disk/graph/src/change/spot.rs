//! Where a read looks and a change shows, as places in one order: whoever
//! keeps what a read found learns from them whether a change may have changed
//! it.
//!
//! What a read of a vertex looks at is next to what other reads of the same
//! vertex do, and all of a vertex is one run of spots. So are the vertices of
//! a label, by their names, and all vertices, and a property of all of them:
//!
//! ```text
//! 127       120 119     112 111           96 95     32 31           0
//! | 0         | 0         | 0              | vertex  | facet        |
//! | 1, listed | 0, of all | 0              | vertex  | 0            |
//! | 1, listed | 1, of one | label          | vertex  | 0            |
//! | 2, valued | 0         | property       | vertex  | 0            |
//! ```

use std::ops::RangeInclusive;

use lara_graph::{Direction, NodeLabel};

use crate::id::{GlobalVertexId, Step, Vgp};
use crate::read::{GraphRead, Roster};
use crate::value::Bounds;

/// What of a vertex a read looks at: its labels, one of its properties, or
/// its edges of one label in one direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Facet(u32);

impl Facet {
    const FIRST: Self = Self::LABELS;
    const LABELS: Self = Self(0);
    const FIRST_EDGES: Self = Self::laid(2, 0, 0);
    const LAST: Self = Self(u32::MAX);

    const fn property(id: u16) -> Self {
        Self::laid(1, 0, id)
    }

    const fn properties() -> RangeInclusive<Self> {
        Self::property(0)..=Self::property(u16::MAX)
    }

    const fn edges(step: Step) -> Self {
        let direction = match step.direction() {
            Direction::Outgoing => 0,
            Direction::Incoming => 1,
            Direction::Undirected => 2,
        };
        Self::laid(2, direction, step.label().id())
    }

    const fn laid(kind: u8, direction: u8, id: u16) -> Self {
        let [low, high] = id.to_le_bytes();
        Self(u32::from_le_bytes([low, high, direction, kind]))
    }
}

/// One place a read of a graph looks at, and a change of it shows at. What
/// reads and changes tell are runs of them: a change may change what a read
/// found if theirs overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Spot(u128);

/// Some spots, one after another.
pub type Spots = RangeInclusive<Spot>;

impl Spot {
    /// The spot after it; `None` after the last there may be.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }

    /// Where `read` looks: what it found stands until a change shows there.
    /// `None` for one that looks at more than changes tell of.
    #[must_use]
    pub fn read_by(read: &GraphRead) -> Option<Spots> {
        Some(match read {
            GraphRead::Neighbors(of) | GraphRead::Edges(of) | GraphRead::Degree(of) => {
                Self::at_edges(of.vertex(), Step::new(of.label(), of.direction()))
            }
            GraphRead::Between(ends) => {
                let step = Step::new(ends.label(), Direction::Outgoing);
                Self::at_edges(ends.from(), step)
            }
            GraphRead::Property(vertex, property) => Self::at_property(*vertex, property.id()),
            GraphRead::Properties(vertex) => within(*vertex, Facet::properties()),
            GraphRead::Labels(vertex) => Self::at_labels(*vertex),
            GraphRead::Incident(vertex, _) => within(*vertex, Facet::FIRST_EDGES..=Facet::LAST),
            GraphRead::Room(_) => return None,
        })
    }

    /// Where `roster` looks, as [`Self::read_by`] says of a read.
    #[must_use]
    pub fn counted_by(roster: &Roster) -> Spots {
        let vertices = roster.vertices();
        let of = |vertex: &GlobalVertexId| Self::listed(roster.label(), *vertex);
        of(vertices.start())..=of(vertices.end())
    }

    /// Where `roster` looked to list `page`: no further than its last, if that
    /// is as many as it wants.
    #[must_use]
    pub fn listed_by(roster: &Roster, page: &[GlobalVertexId]) -> Spots {
        let (start, end) = Self::counted_by(roster).into_inner();
        let last = page.last().filter(|_| page.len() >= roster.most());
        start..=last.map_or(end, |last| Self::listed(roster.label(), *last))
    }

    /// Where a read looks that lists the vertices with `label` but for some
    /// that have a value that one of `bounds` rules out, as
    /// [`Self::read_by`] says of a read: at the values of those too that it
    /// leaves out.
    pub fn sifted_by(label: NodeLabel, bounds: &[Bounds]) -> impl Iterator<Item = Spots> {
        let every = Roster::new(Some(label), Vgp::FIRST..=Vgp::NOWHERE, Roster::MOST);
        let listed = Self::counted_by(&every);
        let values = bounds.iter().map(move |of| {
            let id = of.property().id();
            let vertices = every.vertices();
            Self::valued(id, *vertices.start())..=Self::valued(id, *vertices.end())
        });
        std::iter::once(listed).chain(values)
    }

    fn of(vertex: GlobalVertexId, facet: Facet) -> Self {
        Self::laid([0; 4], vertex, facet)
    }

    /// What `kind` says of `facet` of `vertex`.
    fn laid(kind: [u8; 4], vertex: GlobalVertexId, facet: Facet) -> Self {
        let mut bytes = [0; 16];
        let parts = kind.into_iter().chain(vertex.to_bits().to_be_bytes());
        let parts = parts.chain(facet.0.to_be_bytes());
        bytes
            .iter_mut()
            .zip(parts)
            .for_each(|(to, from)| *to = from);
        Self(u128::from_be_bytes(bytes))
    }

    /// Where `vertex` is listed among those with `label`, or among all.
    fn listed(label: Option<NodeLabel>, vertex: GlobalVertexId) -> Self {
        let label = label.map(|label| label.id().to_be_bytes());
        let kind = label.map_or([1, 0, 0, 0], |[high, low]| [1, 1, high, low]);
        Self::laid(kind, vertex, Facet::FIRST)
    }

    /// Where the property `id` of `vertex` is among those of all vertices.
    fn valued(id: u16, vertex: GlobalVertexId) -> Self {
        let [high, low] = id.to_be_bytes();
        Self::laid([2, 0, high, low], vertex, Facet::FIRST)
    }

    /// The one spot of `vertex` where an edge along `step` shows.
    pub(crate) fn at_edges(vertex: GlobalVertexId, step: Step) -> Spots {
        only(Self::of(vertex, Facet::edges(step)))
    }

    /// The one where its property `id` does.
    pub(crate) fn at_property(vertex: GlobalVertexId, id: u16) -> Spots {
        only(Self::of(vertex, Facet::property(id)))
    }

    /// The one where that property does among those of all vertices.
    pub(crate) fn at_value(vertex: GlobalVertexId, id: u16) -> Spots {
        only(Self::valued(id, vertex))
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

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId};

    use super::*;
    use crate::value::{AnyProperty, PropertyValue};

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
            Spot::at_value(w, 7),
            Spot::at_edges(v, step(7, Direction::Incoming)),
            Spot::at_edges(v, step(7, Direction::Undirected)),
        ];
        let seen = |spots: &Spots| -> Vec<usize> {
            let seen = changes.iter().enumerate();
            seen.filter(|(_, change)| overlap(spots, change))
                .map(|(at, _)| at)
                .collect()
        };
        let along = |way: Step| crate::read::Neighbors::along(v, way);
        for (read, sees) in [
            (GraphRead::Labels(v), vec![0]),
            (property(7), vec![1]),
            (property(8), vec![]),
            (GraphRead::Properties(v), vec![1, 2]),
            (GraphRead::Neighbors(along(knows)), vec![3]),
            (
                GraphRead::Degree(along(step(7, Direction::Incoming))),
                vec![9],
            ),
            (GraphRead::Incident(v, 1), vec![3, 4, 9, 10]),
            (GraphRead::Incident(w, 1), vec![7]),
        ] {
            assert_eq!(seen(&Spot::read_by(&read).unwrap()), sees, "{read:?}");
        }
        assert_eq!(Spot::read_by(&GraphRead::Room(Vgp::new(3))), None);
        let roster = |label| Spot::counted_by(&Roster::new(label, Vgp::new(3)..=Vgp::new(3), 1));
        assert_eq!(seen(&roster(None)), [5]);
        assert_eq!(seen(&roster(Some(NodeLabel::new(0)))), [6]);
        assert_eq!(seen(&roster(Some(NodeLabel::new(1)))), [0_usize; 0]);
        assert_eq!(seen(&Spot::at_all(v)), [0, 1, 2, 3, 4, 9, 10]);
        let every = Roster::new(None, Vgp::new(3)..=Vgp::new(3), 1);
        let before = vertex(0);
        for (page, sees) in [(&[][..], vec![5]), (&[before], vec![]), (&[v], vec![5])] {
            assert_eq!(seen(&Spot::listed_by(&every, page)), sees, "{page:?}");
        }
        let two = Roster::new(None, Vgp::new(3)..=Vgp::new(3), 2);
        assert_eq!(
            seen(&Spot::listed_by(&two, &[before])),
            [5],
            "it wants more"
        );
    }

    #[test]
    fn a_sifted_list_looks_at_the_values_of_all_vertices() {
        let [v, w] = [0, u32::MAX].map(|node| GlobalVertexId::new(Vgp::new(3), NodeId::new(node)));
        let [label, other] = [1, 2].map(NodeLabel::new);
        let value = PropertyValue::of(&5_u32).unwrap();
        let bounds = [7, 9].map(|id| Bounds::new(AnyProperty::new(id), value, value));
        let looks =
            |change: &Spots| Spot::sifted_by(label, &bounds).any(|spots| overlap(&spots, change));
        for vertex in [v, w] {
            assert!(looks(&Spot::at_list(Some(label), vertex)));
            assert!(looks(&Spot::at_value(vertex, 7)));
            assert!(looks(&Spot::at_value(vertex, 9)));
            assert!(!looks(&Spot::at_list(Some(other), vertex)));
            assert!(!looks(&Spot::at_value(vertex, 8)));
            assert!(!looks(&Spot::at_property(vertex, 7)));
        }
    }

    #[test]
    fn the_next_spot_is_one_on() {
        let spot = Spot(4);
        assert_eq!(spot.next(), Some(Spot(5)));
        assert_eq!(Spot(u128::MAX).next(), None);
    }
}
