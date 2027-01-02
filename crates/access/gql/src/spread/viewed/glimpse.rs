//! What someone sees of what was changed of a graph.

use std::sync::Arc;

use lara_graph::NodeLabel;
use oleaph_data::{PropertyId, Record};
use oleaph_graph::GlobalVertexId;

use super::{Held, Met, Names, Viewed};
use crate::catalog::permit::visible::Visible;
use crate::catalog::table::Rows;
use crate::row::element::{Edge, Owner};
use crate::run::Broken;
use crate::run::facts::Facts;
use crate::run::facts::glimpse::Glimpsed;
use crate::run::graph::Graph;

/// What was looked at, and what is visible.
struct Glimpse<'g> {
    met: &'g Met,
    visible: &'g Visible,
}

impl Glimpsed for Glimpse<'_> {
    fn labels(&self, vertex: GlobalVertexId) -> Option<Vec<NodeLabel>> {
        let node = self.met.node(vertex);
        let node = node.filter(|node| self.visible.has_node(node))?;
        Some(node.labels().to_vec())
    }

    fn has(&self, edge: Edge) -> bool {
        let label = edge.label();
        let is_seen = self.visible.always_has_edges(label) || self.met.edges.contains(&edge);
        let mut ends = [edge.from(), edge.to()].into_iter();
        is_seen && ends.all(|end| self.labels(end).is_some())
    }

    fn record(&self, owner: Owner, record: &Record) -> Record {
        let properties = record.iter().map(|(property, _)| property);
        let hidden =
            properties.filter(|property| !shows((self.met, self.visible), owner, *property));
        hidden.fold(record.clone(), |shown, property| shown.without(property))
    }
}

/// Whether `owner`, which is seen, shows what it has under `property`.
fn shows((met, visible): (&Met, &Visible), owner: Owner, property: PropertyId) -> bool {
    match owner {
        Owner::Node(vertex) => {
            let node = met.node(vertex);
            node.is_some_and(|node| visible.node_shows(node, property))
        }
        Owner::Edge(edge) => visible.edge_shows(edge.label(), property),
    }
}

impl<G: Graph> Viewed<'_, G> {
    /// What is known to whoever sees this, of a graph of which nothing was read
    /// for them: what they see of what was changed since.
    pub(crate) async fn glimpse(&self) -> Result<Facts, Broken<G::Error>> {
        let Names::Seen(view) = self.names else {
            return Err(Broken::Lost);
        };
        let Some(since) = self.since else {
            return Ok(Facts::keeping(view.catalog()));
        };
        let (vertices, edges) = since.changing();
        self.look(vertices).await.map_err(Broken::Unread)?;
        let mut asked = Held::new();
        for edge in edges {
            self.ask_of_edges(&mut asked, edge.label(), &std::iter::once(edge));
        }
        let held = self.held(asked).await?.into_values().flatten();
        let seen = held.filter_map(|owner| match owner {
            Owner::Node(_) => None,
            Owner::Edge(edge) => Some(edge),
        });
        let visible = self.visible;
        let mut seen = self.met(|met| {
            met.edges.extend(seen);
            since.seen_by(view.catalog(), &Glimpse { met, visible })
        });
        if !since.reactions().is_empty() {
            let shows = |rows: Rows, property| rows.are_shown(visible, property);
            seen = seen.reacting(Arc::new(since.reactions().seen(shows)));
        }
        Ok(seen)
    }

    /// Those labels of `vertex` that are seen, once it was looked at.
    pub(crate) async fn seen_labels(
        &self,
        vertices: impl IntoIterator<Item = GlobalVertexId>,
    ) -> Result<Vec<(GlobalVertexId, Vec<NodeLabel>)>, Broken<G::Error>> {
        let vertices: Vec<_> = vertices.into_iter().collect();
        let all = vertices.iter().copied().collect();
        self.look(all).await.map_err(Broken::Unread)?;
        self.sure()?;
        let labels = |met: &mut Met| {
            let each = vertices.into_iter().map(|vertex| {
                let labels = met.node(vertex).map(|node| node.labels().to_vec());
                (vertex, labels.unwrap_or_default())
            });
            each.collect()
        };
        Ok(self.met(labels))
    }

    /// Whether `owner`, which was looked at, shows what it has under `property`.
    pub(crate) fn shows(&self, owner: Owner, property: PropertyId) -> bool {
        self.met(|met| shows((met, self.visible), owner, property))
    }
}
