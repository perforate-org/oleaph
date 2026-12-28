//! Vertices that rows have in one place.

use std::sync::OnceLock;

use oleaph_graph::GlobalVertexId;

use super::alike::Alike;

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

impl Nodes {
    /// That of each row.
    pub(super) fn each(&self) -> &[GlobalVertexId] {
        &self.each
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
    pub vertices: Vec<GlobalVertexId>,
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
        let alike = Alike::nodes(nodes);
        let firsts = (0_u32..).zip(&alike.firsts).filter_map(|(group, first)| {
            let vertex = nodes.get(usize::try_from(*first).ok()?)?;
            Some((*vertex, group, *first))
        });
        let mut sorted: Vec<_> = firsts.collect();
        sorted.sort_unstable();
        let mut places = vec![0_u32; sorted.len()];
        for (place, (_, group, _)) in (0..).zip(&sorted) {
            let there = usize::try_from(*group).ok();
            if let Some(there) = there.and_then(|group| places.get_mut(group)) {
                *there = place;
            }
        }
        let place = |group: u32| {
            let place = usize::try_from(group).ok();
            place.and_then(|group| places.get(group)).copied()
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

    /// The place of the vertex that the row at `row` has.
    pub(super) fn place(&self, row: usize) -> usize {
        match &self.of {
            None => row,
            Some(of) => {
                let place = of.rows.get(row);
                let place = place.and_then(|place| usize::try_from(*place).ok());
                place.unwrap_or(usize::MAX)
            }
        }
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
