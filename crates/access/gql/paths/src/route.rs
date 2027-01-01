//! One way between two vertices, as the vertices it passes.

use std::convert::Infallible;
use std::hash::Hash;
use std::iter;

use lara_graph::Direction;

use super::{Kept, Lead, Shortest, Side};

/// A search for one of the shortest ways from a vertex to another.
///
/// ```
/// use lara_graph::Direction;
/// use oleaph_paths::Route;
///
/// let edges = [(1, 2), (2, 3), (1, 4), (4, 5), (5, 3)];
/// let mut route = Route::between(1, 3, Direction::Outgoing);
/// while let Some((direction, vertices)) = route.wanted() {
///     let neighbors = vertices.iter().map(|vertex| match direction {
///         Direction::Outgoing => edges.iter().filter(|e| e.0 == *vertex).map(|e| e.1).collect(),
///         _ => edges.iter().filter(|e| e.1 == *vertex).map(|e| e.0).collect(),
///     });
///     let neighbors: Vec<Vec<_>> = neighbors.collect();
///     route.found(neighbors);
/// }
/// assert_eq!(route.vertices(), Some(vec![1, 2, 3]));
/// ```
#[derive(Debug)]
pub struct Route<V> {
    ends: (V, V),
    /// The way it takes edges.
    direction: Direction,
    /// An edge is the vertex that the way comes to by it.
    search: Shortest<V, V>,
}

impl<V: Copy + Ord + Hash> Route<V> {
    /// A search from `begin` to `end` that takes edges in `direction`.
    #[must_use]
    pub fn between(begin: V, end: V, direction: Direction) -> Self {
        Self {
            ends: (begin, end),
            direction,
            search: Shortest::new([(begin, end)], Kept::One, None),
        }
    }

    /// The vertices whose neighbors are to be known next, and in which
    /// direction. None when it is over.
    #[must_use]
    pub fn wanted(&self) -> Option<(Direction, Vec<V>)> {
        let (side, vertices) = self.next()?;
        let direction = match (side, self.direction) {
            (Side::End, Direction::Outgoing) => Direction::Incoming,
            (Side::End, Direction::Incoming) => Direction::Outgoing,
            (Side::Begin | Side::End, direction) => direction,
        };
        Some((direction, vertices))
    }

    /// The vertices that are wanted next, and on which side.
    fn next(&self) -> Option<(Side, Vec<V>)> {
        let sides = [Side::Begin, Side::End].into_iter();
        let wanted = sides.map(|side| (side, self.search.wanted(side)));
        let (side, vertices) = wanted.into_iter().find(|(_, wanted)| !wanted.is_empty())?;
        Some((side, vertices.into_iter().collect()))
    }

    /// Goes on with the neighbors of each vertex that was wanted, in their
    /// order.
    pub fn found(&mut self, neighbors: impl IntoIterator<Item = Vec<V>>) {
        let Some((side, vertices)) = self.next() else {
            return;
        };
        let lead = vertices.into_iter().zip(neighbors);
        let lead = lead.map(|(near, far)| {
            let steps = far.into_iter().map(|far| match side {
                Side::Begin => (far, far),
                Side::End => (near, far),
            });
            (near, steps.collect())
        });
        let lead: Lead<V, V> = lead.collect();
        let none = Lead::new();
        let (begin, end) = match side {
            Side::Begin => (&lead, &none),
            Side::End => (&none, &lead),
        };
        let Ok(()) = self.search.found(begin, end, |_| Ok::<_, Infallible>(()));
    }

    /// The vertices of the way, both ends among them, once the search is
    /// over; none if there is no way.
    #[must_use]
    pub fn vertices(&self) -> Option<Vec<V>> {
        let way = self.search.ways(self.ends, 1).into_iter().next()?;
        Some(iter::once(self.ends.0).chain(way).collect())
    }
}
