//! Near what the vertices that changes add belong.

use std::collections::BTreeMap;

use oleaph_graph::{Ends, GlobalVertexId};

use super::Numbers;
use crate::run::facts::changed::Changes;

/// The vertices that a query adds, each with those that its new edges lead
/// to or from, or that the query held when there are none.
#[derive(Debug)]
pub struct Newcomers {
    /// In the order they are numbered in.
    vertices: Vec<GlobalVertexId>,
    /// Of each of them.
    neighbors: BTreeMap<GlobalVertexId, Vec<GlobalVertexId>>,
}

impl Newcomers {
    /// Those of `changes`.
    #[must_use]
    pub fn of(changes: &Changes) -> Self {
        let vertices = changes.added.iter().map(|added| added.vertex);
        let linked = changes.linked.iter().map(|linked| linked.ends);
        let mut among = Self::among(vertices.collect(), linked);
        for added in &changes.added {
            among.or_near(added.vertex, &added.near);
        }
        among
    }

    /// Has the new `vertex` go near `others` if none of its edges says better.
    fn or_near(&mut self, vertex: GlobalVertexId, others: &[GlobalVertexId]) {
        if let Some(near) = self.neighbors.get_mut(&vertex)
            && near.is_empty()
        {
            near.extend_from_slice(others);
        }
    }

    /// `vertices`, some of which edges `linked` lead to or from.
    fn among(vertices: Vec<GlobalVertexId>, linked: impl Iterator<Item = Ends>) -> Self {
        let mut neighbors: BTreeMap<_, _> = vertices
            .iter()
            .map(|vertex| (*vertex, Vec::new()))
            .collect();
        let both = linked.flat_map(|ends| [(ends.from(), ends.to()), (ends.to(), ends.from())]);
        for (vertex, other) in both.filter(|(vertex, other)| vertex != other) {
            if let Some(near) = neighbors.get_mut(&vertex) {
                near.push(other);
            }
        }
        Self {
            vertices,
            neighbors,
        }
    }

    /// Each of them, by what it goes by before it has a number.
    pub fn vertices(&self) -> impl Iterator<Item = GlobalVertexId> {
        self.vertices.iter().copied()
    }

    /// The neighbors of `vertex` that have a number, new ones as `numbers`
    /// has it.
    pub fn near(
        &self,
        vertex: GlobalVertexId,
        numbers: &Numbers,
    ) -> impl Iterator<Item = GlobalVertexId> {
        let near = self.neighbors.get(&vertex).into_iter().flatten();
        near.filter_map(|other| {
            if self.neighbors.contains_key(other) {
                numbers.get(other).copied()
            } else {
                Some(*other)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::{EdgeLabel, NodeId};
    use oleaph_graph::{Ends, GlobalVertexId, Vgp};

    use super::{Newcomers, Numbers};

    #[test]
    fn a_vertex_goes_near_the_others_that_have_a_number() {
        let vertex = |vgp, number| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(number));
        let [one, two] = [0, 1].map(|number| vertex(Vgp::NOWHERE.get(), number));
        let old = vertex(3, 7);
        let links = [(one, two), (one, one), (old, two), (two, old)];
        let links = links.map(|(from, to)| Ends::new(from, EdgeLabel::new(2), to));
        let newcomers = Newcomers::among(vec![one, two], links.into_iter());
        assert!(newcomers.vertices().eq([one, two]), "in their order");
        let near = |new, numbers: &Numbers| newcomers.near(new, numbers).collect::<Vec<_>>();
        let nothing = Numbers::new();
        assert_eq!(near(one, &nothing), [], "nor is it near itself");
        assert_eq!(near(two, &nothing), [old, old]);
        let numbered = vertex(5, 9);
        let numbers = Numbers::from([(one, numbered)]);
        assert_eq!(near(one, &numbers), []);
        assert_eq!(near(two, &numbers), [numbered, old, old]);
    }

    #[test]
    fn a_vertex_without_edges_goes_near_what_the_query_held() {
        let vertex = |vgp, number| GlobalVertexId::new(Vgp::new(vgp), NodeId::new(number));
        let [one, two] = [0, 1].map(|number| vertex(Vgp::NOWHERE.get(), number));
        let [old, held] = [3, 4].map(|vgp| vertex(vgp, 7));
        let mut near = Newcomers::among(vec![one, two], [].into_iter());
        let _new = near.neighbors.insert(two, vec![old]);
        near.or_near(two, &[held]);
        near.or_near(one, &[held]);
        near.or_near(old, &[held]);
        let near = |new| near.near(new, &Numbers::new()).collect::<Vec<_>>();
        assert_eq!([one, two, old].map(near), [vec![held], vec![old], vec![]]);
    }
}
