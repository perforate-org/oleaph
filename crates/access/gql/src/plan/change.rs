//! What a step changes of the graph.

use lara_graph::{EdgeLabel, NodeLabel};
use oleaph_data::PropertyId;

use super::Slot;
use super::expr::Expr;

/// A change, made for all rows at once: whatever it computes is of the
/// graph before any row changed it.
#[derive(Debug, Clone)]
pub(crate) enum Change {
    /// A new vertex for each row.
    Node {
        /// Where the row has it from now on.
        slot: Slot,
        /// Its labels.
        labels: Vec<NodeLabel>,
        /// Its properties.
        properties: Vec<(PropertyId, Expr)>,
    },
    /// A new edge for each row.
    Edge {
        /// Where the row has it from now on.
        slot: Slot,
        /// The vertex it leaves.
        from: Slot,
        /// Its label.
        label: EdgeLabel,
        /// The vertex it enters.
        to: Slot,
        /// Its properties.
        properties: Vec<(PropertyId, Expr)>,
    },
    /// Other labels or properties for the vertices and edges in these places.
    Rewrite(Vec<(Slot, Rewrite)>),
    /// The vertices and edges in these places are gone.
    Delete(Vec<(Slot, Leaving)>),
}

/// What is written of one vertex or edge.
#[derive(Debug, Clone)]
pub(crate) enum Rewrite {
    /// A property; NULL takes it away.
    Property(PropertyId, Expr),
    /// All of its properties: it keeps no others.
    Properties(Vec<(PropertyId, Expr)>),
    /// A label it has from now on.
    Label(NodeLabel),
    /// A label it no longer has.
    Unlabel(NodeLabel),
}

/// What becomes of the edges of a vertex that goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leaving {
    /// They go with it.
    WithEdges,
    /// It may have none by then.
    Bare,
}
