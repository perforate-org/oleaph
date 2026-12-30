//! What a query does to a graph, in order, for whoever is to do the same to
//! another that has more in it.

use std::collections::{BTreeMap, BTreeSet};

use lara_graph::NodeLabel;
use oleaph_data::{PropertyId, Record};
use oleaph_graph::{EdgeValue, GlobalVertexId};

use crate::row::element::{Edge, Owner};

/// Something that a query did.
#[derive(Debug, Clone)]
pub(crate) enum Deed {
    /// It added a vertex.
    Node {
        /// What it goes by.
        vertex: GlobalVertexId,
        /// Its labels, ascending.
        labels: Vec<NodeLabel>,
        /// What it has.
        record: Record,
        /// What of that is there by default.
        presets: BTreeSet<PropertyId>,
        /// The vertices that were held as it was added.
        near: Vec<GlobalVertexId>,
    },
    /// It added an edge.
    Edge {
        /// What it goes by.
        edge: Edge,
        /// What it has.
        record: Record,
        /// What of that is there by default.
        presets: BTreeSet<PropertyId>,
        /// What it carries for the program that numbered its label.
        value: Option<EdgeValue>,
    },
    /// It wrote something of vertices and edges, all at once.
    Rewrite(Vec<(Owner, Asked)>),
    /// It deleted all of this.
    Delete {
        /// The vertices.
        vertices: BTreeSet<GlobalVertexId>,
        /// The edges, those of the vertices that it saw among them.
        edges: BTreeSet<Edge>,
    },
}

/// What is written of a vertex or an edge, whether or not it was so before.
#[derive(Debug, Clone, Default)]
pub(crate) struct Asked {
    /// The labels it is to have.
    pub given: BTreeSet<NodeLabel>,
    /// Those it is not to have.
    pub taken: BTreeSet<NodeLabel>,
    /// What properties are to be: the bytes of a value, or nothing.
    pub properties: BTreeMap<PropertyId, Option<Vec<u8>>>,
    /// What it has by default, where it has nothing.
    pub presets: BTreeMap<PropertyId, Option<Vec<u8>>>,
}

/// What was done, if anyone wants to know.
#[derive(Debug, Clone, Default)]
pub(super) enum Deeds {
    /// Nobody does.
    #[default]
    Unnoted,
    /// All of it, in order.
    Noted(Vec<Deed>),
}

impl Deeds {
    /// Notes `deed`, if anyone wants to know.
    pub(super) fn note(&mut self, deed: impl FnOnce() -> Deed) {
        if let Self::Noted(deeds) = self {
            deeds.push(deed());
        }
    }
}
