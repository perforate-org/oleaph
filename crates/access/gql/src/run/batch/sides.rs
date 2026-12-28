//! Where edges lead from many vertices, whichever ways a hop takes them.

use std::iter::once;

use lara_graph::EdgeLabel;
use oleaph_graph::{Fans, GlobalVertexId};

use crate::plan::Along;
use crate::run::facts::{Way, carrying, ways};
use crate::run::graph::Graph;

/// Each number that edges of `label` go by, with each way to take them `along`.
fn taken(label: EdgeLabel, along: Along) -> impl Iterator<Item = (EdgeLabel, Way)> {
    let numbers = once(label).chain(carrying(label));
    numbers.flat_map(move |number| ways(along).iter().map(move |way| (number, *way)))
}

/// Where the edges of a label lead from each of some vertices, one way after
/// another.
pub(super) struct Sides(Vec<(Way, Fans)>);

impl Sides {
    /// Those of `label` from each of `vertices`, taken `along`; `None` when
    /// one of these is not read.
    pub(super) async fn of<G: Graph>(
        graph: &G,
        vertices: &[GlobalVertexId],
        (label, along): (EdgeLabel, Along),
    ) -> Result<Option<Self>, G::Error> {
        let mut sides = Vec::new();
        for (number, way) in taken(label, along) {
            let fans = graph.fans(vertices, number, way.direction());
            let Some(fans) = fans.await? else {
                return Ok(None);
            };
            if !fans.others().is_empty() {
                sides.push((way, fans));
            }
        }
        Ok(Some(Self(sides)))
    }

    /// As many edges at most as there are from the vertex at `place`.
    pub(super) fn most(&self, place: usize) -> usize {
        let ends = self.0.iter().map(|(_, fans)| fans.at(place).len());
        ends.fold(0, usize::saturating_add)
    }

    /// Where those of `vertex`, the one at `place`, lead.
    pub(super) fn from(
        &self,
        (place, vertex): (usize, GlobalVertexId),
    ) -> impl Iterator<Item = GlobalVertexId> {
        self.0.iter().flat_map(move |(way, fans)| {
            let is_taken = move |other: &GlobalVertexId| match way {
                Way::Out | Way::In => true,
                Way::Back => *other != vertex,
            };
            fans.at(place).iter().copied().filter(is_taken)
        })
    }
}

/// How many edges of `label` there are from each of `vertices`, taken `along`;
/// `None` when one of these is not read. A loop may count for both ways.
pub(super) async fn degrees<G: Graph>(
    graph: &G,
    vertices: &[GlobalVertexId],
    (label, along): (EdgeLabel, Along),
) -> Result<Option<Vec<u64>>, G::Error> {
    let mut degrees = vec![0_u64; vertices.len()];
    for (number, way) in taken(label, along) {
        let some = graph.degrees(vertices, number, way.direction());
        let Some(some) = some.await? else {
            return Ok(None);
        };
        for (sum, degree) in degrees.iter_mut().zip(some) {
            *sum = sum.saturating_add(degree.into());
        }
    }
    Ok(Some(degrees))
}
