//! Which labels of a graph there are for someone.

use oleaph_gql::{Allowed, Catalog, Permit, Right, Selected};

/// How much of a graph someone may see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "there is no third")]
pub enum Glimpse {
    /// Nothing, whatever there is.
    Nothing,
    /// Something, if there is any.
    Something,
}

/// The names of the labels that someone may see something of, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Labels {
    glimpse: Glimpse,
    nodes: Vec<String>,
    edges: Vec<String>,
}

impl Labels {
    /// Those of `catalog` that one sees something of who sees what is
    /// `allowed`, or all of them.
    pub(super) fn of(catalog: &Catalog, allowed: Option<&Allowed>) -> Self {
        let sees = |is_of: &dyn Fn(&Selected) -> bool| {
            allowed.is_none_or(|allowed| shown(allowed).any(is_of))
        };
        let nodes = catalog.node_labels().filter(|(label, _)| {
            sees(&|of| match of {
                Selected::AllNodes => true,
                Selected::Nodes(name) => catalog.node_label(name) == Some(*label),
                Selected::AllEdges | Selected::Edges(_) => false,
            })
        });
        let edges = catalog.edge_labels().filter(|(label, _)| {
            sees(&|of| match of {
                Selected::AllEdges => true,
                Selected::Edges(name) => catalog.edge_label(name) == Some(*label),
                Selected::AllNodes | Selected::Nodes(_) => false,
            })
        });
        let mut nodes: Vec<_> = nodes.map(|(_, name)| name.to_string()).collect();
        let mut edges: Vec<_> = edges.map(|(_, name)| name.to_string()).collect();
        nodes.sort_unstable();
        edges.sort_unstable();
        let glimpse = match allowed {
            Some(allowed) if shown(allowed).next().is_none() => Glimpse::Nothing,
            Some(_) | None => Glimpse::Something,
        };
        Self {
            glimpse,
            nodes,
            edges,
        }
    }

    /// How much of the graph they may see, though it may have no labels.
    #[must_use]
    pub const fn glimpse(&self) -> Glimpse {
        self.glimpse
    }

    /// Those of nodes.
    #[must_use]
    pub fn nodes(&self) -> &[String] {
        &self.nodes
    }

    /// Those of edges.
    #[must_use]
    pub fn edges(&self) -> &[String] {
        &self.edges
    }
}

/// What one sees something of who is `allowed` this.
fn shown(allowed: &Allowed) -> impl Iterator<Item = &Selected> {
    let shows = allowed
        .iter()
        .filter(|permit| matches!(permit.right(), Right::See | Right::Select(_)));
    shows.map(Permit::of)
}
