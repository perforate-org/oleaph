//! Vertices that rows have in one place.

use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;

use oleaph_data::PropertyId;
use oleaph_graph::{GlobalVertexId, Vgp};

use super::alike::{Alike, Spread, picked};
use crate::row::Held;
use crate::run::Broken;
use crate::run::eval::known::Known;
use crate::run::facts::gathered::weight::Weigh;
use crate::run::facts::together;
use crate::run::graph::Graph;

/// A vertex each.
#[derive(Debug, Clone)]
pub(super) struct Nodes {
    each: Vec<GlobalVertexId>,
    /// Worked out when first asked for: what the rows go through next asks for
    /// the same again.
    distinct: OnceLock<Distinct>,
}

impl PartialEq for Nodes {
    fn eq(&self, other: &Self) -> bool {
        self.each == other.each
    }
}

impl From<Vec<GlobalVertexId>> for Nodes {
    fn from(each: Vec<GlobalVertexId>) -> Self {
        Self {
            each,
            distinct: OnceLock::new(),
        }
    }
}

impl Weigh for Nodes {
    fn weight(&self) -> usize {
        size_of_val(self.each.as_slice())
    }
}

impl Nodes {
    /// That of each row.
    pub(super) fn each(&self) -> &[GlobalVertexId] {
        &self.each
    }

    /// The pages of the graph that they lie in.
    pub(super) fn pages(&self) -> BTreeSet<Vgp> {
        self.each.iter().map(|vertex| vertex.vgp()).collect()
    }

    /// That of the row at `row`.
    pub(super) fn of(&self, row: usize) -> Option<GlobalVertexId> {
        self.each.get(row).copied()
    }

    /// Those of the rows at `rows`, in the order of these.
    pub(super) fn at(&self, rows: &[u32]) -> Self {
        picked(&self.each, rows).into()
    }

    /// The rows, by which vertex they have.
    pub(super) fn alike(&self) -> Alike {
        Alike::by::<_, Spread>(self.each.iter())
    }

    /// How many vertices the rows of each of the `groups` groups have: `rows`
    /// are the rows, with the groups that they are in.
    pub(super) fn counted(
        &self,
        rows: impl Iterator<Item = (usize, usize)>,
        groups: usize,
    ) -> Vec<u64> {
        let mut seen = HashSet::<_, Spread>::default();
        let mut counts = vec![0_u64; groups];
        for (row, group) in rows {
            let node = self.each.get(row);
            let is_new = node.is_some_and(|node| seen.insert((group, *node)));
            if let Some(count) = counts.get_mut(group).filter(|_| is_new) {
                *count = count.saturating_add(1);
            }
        }
        counts
    }

    /// What that of each row has under each of `properties`.
    pub(super) async fn has<G: Graph>(
        &self,
        known: &mut Known<'_, G>,
        properties: &[PropertyId],
    ) -> Result<Vec<Vec<Held>>, Broken<G::Error>> {
        let distinct = self.distinct();
        let (graph, facts) = known.parts_mut();
        let values = together::of_vertices((graph, facts), &distinct.vertices, properties);
        let values = values.await?;
        // Several rows that have one vertex each get what that has.
        let weights = values.iter().flat_map(|values| {
            let weights = values.iter().map(Weigh::weight).collect();
            distinct.spread(weights)
        });
        let weight = weights.fold(0, usize::saturating_add);
        let _spread = known.facts().take(weight)?;
        let values = values.into_iter();
        Ok(values.map(|values| distinct.spread(values)).collect())
    }

    /// Them, each once.
    pub(super) fn distinct(&self) -> &Distinct {
        self.distinct.get_or_init(|| Distinct::of(&self.each))
    }

    /// Them, each once, if that is fewer than there are rows.
    pub(super) fn repeated(&self) -> Option<&Distinct> {
        Some(self.distinct()).filter(|distinct| distinct.vertices.len() < self.each.len())
    }
}

/// Vertices, each once and ascending, and which of them each row has.
#[derive(Debug, Clone)]
pub(super) struct Distinct {
    vertices: Vec<GlobalVertexId>,
    /// `None` where each row has the one in its own place.
    of: Option<Of>,
}

/// Where rows and vertices meet.
#[derive(Debug, Clone)]
struct Of {
    /// The place of the vertex that each row has.
    rows: Vec<u32>,
    /// The first row that has each vertex.
    firsts: Vec<u32>,
}

impl Distinct {
    /// Those of `nodes`.
    fn of(nodes: &[GlobalVertexId]) -> Self {
        if nodes.is_sorted_by(|one, next| one < next) {
            return Self {
                vertices: nodes.to_vec(),
                of: None,
            };
        }
        let alike = Alike::by::<_, Spread>(nodes.iter());
        let firsts = (0_u32..).zip(&alike.firsts).filter_map(|(group, first)| {
            let vertex = nodes.get(usize::try_from(*first).ok()?)?;
            Some((*vertex, group, *first))
        });
        let mut sorted: Vec<_> = firsts.collect();
        sorted.sort_unstable();
        let mut places = vec![0_u32; sorted.len()];
        for (place, (_, group, _)) in (0..).zip(&sorted) {
            let there = usize::try_from(*group).ok();
            if let Some(there) = there.and_then(|there| places.get_mut(there)) {
                *there = place;
            }
        }
        let place = |group: u32| {
            let there = usize::try_from(group).ok();
            there.and_then(|there| places.get(there)).copied()
        };
        let rows = alike.groups.into_iter();
        Self {
            vertices: sorted.iter().map(|(vertex, _, _)| *vertex).collect(),
            of: Some(Of {
                rows: rows.filter_map(place).collect(),
                firsts: sorted.iter().map(|(_, _, first)| *first).collect(),
            }),
        }
    }

    /// Them.
    pub(super) fn vertices(&self) -> &[GlobalVertexId] {
        &self.vertices
    }

    /// How many they are.
    pub(super) const fn len(&self) -> usize {
        self.vertices.len()
    }

    /// Them, one for each row.
    pub(super) fn nodes(&self) -> Nodes {
        self.vertices.clone().into()
    }

    /// The place of the vertex that the row at `row` has.
    pub(super) fn place(&self, row: usize) -> usize {
        self.of.as_ref().map_or(row, |of| {
            let place = of.rows.get(row);
            let place = place.and_then(|place| usize::try_from(*place).ok());
            place.unwrap_or(usize::MAX)
        })
    }

    /// The first row that has each of the vertices; `None` where each row has
    /// the one in its own place.
    pub(super) fn firsts(&self) -> Option<&[u32]> {
        self.of.as_ref().map(|of| of.firsts.as_slice())
    }

    /// What the rows have of `values`, one for each vertex.
    pub(super) fn spread<T: Clone>(&self, values: Vec<T>) -> Vec<T> {
        let Some(of) = &self.of else {
            return values;
        };
        let value = |place: &u32| values.get(usize::try_from(*place).ok()?).cloned();
        of.rows.iter().filter_map(value).collect()
    }
}

#[cfg(test)]
mod tests {
    use lara_graph::NodeId;
    use oleaph_graph::{GlobalVertexId, Vgp};

    use super::Nodes;

    fn nodes(each: &[u32]) -> Nodes {
        let vertex = |id: &u32| GlobalVertexId::new(Vgp::new(1), NodeId::new(*id));
        each.iter().map(vertex).collect::<Vec<_>>().into()
    }

    #[test]
    fn vertices_that_several_rows_have_are_there_once() {
        // The rows' vertices, those once each, and the first row with each.
        for (each, once, firsts) in [
            (vec![1, 2, 5], vec![1, 2, 5], None),
            (vec![1, 1, 2], vec![1, 2], Some(vec![0, 2])),
            (vec![5, 1, 5, 2], vec![1, 2, 5], Some(vec![1, 3, 0])),
        ] {
            let rows = nodes(&each);
            let distinct = rows.distinct();
            assert_eq!(distinct.nodes(), nodes(&once), "{each:?}");
            assert_eq!(distinct.firsts(), firsts.as_deref(), "{each:?}");
            assert_eq!(rows.repeated().is_some(), once.len() < each.len());
            let places = (0..each.len()).map(|row| once[distinct.place(row)]);
            assert_eq!(places.collect::<Vec<_>>(), each);
        }
        assert_ne!(nodes(&[1, 2]), nodes(&[2, 1]));
    }
}
