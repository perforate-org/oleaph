//! What a row holds of the graph: its vertices, its edges, and the walks
//! along them, as values of their own kind among a query's other values.

use std::any::Any;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash as _, Hasher};
use std::sync::Arc;

use lara_graph::EdgeLabel;
use leaph_gql::Value;
use leaph_gql::value::ExtensionValue;
use oleaph_graph::{Ends, GlobalVertexId};

/// An edge: its ends, its label, and which of the edges alike it is. They
/// carry nothing yet that tells them apart, so any order of them will do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Edge {
    from: GlobalVertexId,
    to: GlobalVertexId,
    label: EdgeLabel,
    nth: usize,
}

impl Edge {
    /// The `nth` of the edges `ends`, from zero.
    pub(crate) const fn new(ends: Ends, nth: usize) -> Self {
        Self {
            from: ends.from(),
            to: ends.to(),
            label: ends.label(),
            nth,
        }
    }

    /// The vertex it leaves.
    pub(crate) const fn from(self) -> GlobalVertexId {
        self.from
    }

    /// The vertex it enters.
    pub(crate) const fn to(self) -> GlobalVertexId {
        self.to
    }

    /// Its label.
    pub(crate) const fn label(self) -> EdgeLabel {
        self.label
    }

    /// The end of it across from `vertex`: itself, for a loop.
    pub(crate) fn across(self, vertex: GlobalVertexId) -> GlobalVertexId {
        if vertex == self.from {
            self.to
        } else {
            self.from
        }
    }
}

/// A walk through the graph: a vertex, then edge after edge, each with the
/// vertex it leads to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Walk {
    start: GlobalVertexId,
    hops: Vec<(Edge, GlobalVertexId)>,
}

impl Walk {
    /// The walk that stays at `start`.
    pub(crate) const fn at(start: GlobalVertexId) -> Self {
        Self {
            start,
            hops: Vec::new(),
        }
    }

    /// This walk and then `edge`.
    pub(crate) fn along(&self, edge: Edge) -> Self {
        let mut hops = self.hops.clone();
        hops.push((edge, edge.across(self.end())));
        Self {
            start: self.start,
            hops,
        }
    }

    /// How many edges it takes.
    pub(crate) const fn len(&self) -> usize {
        self.hops.len()
    }

    /// The vertex it comes to.
    pub(crate) fn end(&self) -> GlobalVertexId {
        self.hops.last().map_or(self.start, |(_, vertex)| *vertex)
    }

    /// Its edges, in order.
    pub(crate) fn edges(&self) -> impl Iterator<Item = Edge> {
        self.hops.iter().map(|(edge, _)| *edge)
    }

    /// Its vertices, in order: one more than its edges.
    pub(crate) fn vertices(&self) -> impl DoubleEndedIterator<Item = GlobalVertexId> {
        let reached = self.hops.iter().map(|(_, vertex)| *vertex);
        std::iter::once(self.start).chain(reached)
    }

    /// Its vertices and edges by turns, as values.
    pub(crate) fn elements(&self) -> Vec<Value> {
        let hops = self
            .hops
            .iter()
            .flat_map(|(edge, vertex)| [Element::Edge(*edge), Element::Node(*vertex)]);
        std::iter::once(Element::Node(self.start))
            .chain(hops)
            .map(Element::into_value)
            .collect()
    }
}

/// A part of the graph, as a value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Element {
    /// A vertex.
    Node(GlobalVertexId),
    /// An edge.
    Edge(Edge),
    /// A walk.
    Walk(Arc<Walk>),
}

impl Element {
    /// The value a row holds for it.
    pub(crate) fn into_value(self) -> Value {
        Value::Extension(Box::new(self))
    }

    /// The part of the graph `value` is, if it is one.
    pub(crate) fn of(value: &Value) -> Option<&Self> {
        if let Value::Extension(held) = value {
            held.as_any().downcast_ref()
        } else {
            None
        }
    }

    /// The vertex `value` is, if it is one.
    pub(crate) fn node(value: &Value) -> Option<GlobalVertexId> {
        if let Some(Self::Node(vertex)) = Self::of(value) {
            Some(*vertex)
        } else {
            None
        }
    }
}

impl fmt::Display for Element {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Node(vertex) => write!(f, "({vertex})"),
            Self::Edge(edge) => write!(f, "({})-[]->({})", edge.from, edge.to),
            Self::Walk(walk) => write!(f, "a walk of {} edges", walk.len()),
        }
    }
}

impl ExtensionValue for Element {
    fn type_name(&self) -> &str {
        match self {
            Self::Node(_) => "NODE",
            Self::Edge(_) => "EDGE",
            Self::Walk(_) => "PATH",
        }
    }

    fn clone_box(&self) -> Box<dyn ExtensionValue> {
        Box::new(self.clone())
    }

    fn eq_ext(&self, other: &dyn ExtensionValue) -> bool {
        other.as_any().downcast_ref() == Some(self)
    }

    fn cmp_ext(&self, other: &dyn ExtensionValue) -> Option<Ordering> {
        Some(self.cmp(other.as_any().downcast_ref()?))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn hash_join_key(&self, mut hasher: &mut dyn Hasher) {
        self.hash(&mut hasher);
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::Hasher as _;
    use std::sync::Arc;

    use lara_graph::EdgeLabel;
    use leaph_gql::Value;
    use leaph_gql::value::ExtensionValue as _;
    use oleaph_graph::{Ends, GlobalVertexId};

    use super::{Edge, Element, Walk};

    fn parts() -> [Element; 3] {
        let [one, other] = [1, 2].map(|bits| GlobalVertexId::from_bits(bits).unwrap());
        let edge = Edge::new(Ends::new(one, EdgeLabel::new(3), other), 0);
        let walk = Walk::at(one).along(edge);
        [
            Element::Node(one),
            Element::Edge(edge),
            Element::Walk(Arc::new(walk)),
        ]
    }

    #[test]
    fn a_part_of_the_graph_says_what_it_is() {
        let kinds = parts().map(|part| part.type_name().to_owned());
        assert_eq!(kinds, ["NODE", "EDGE", "PATH"]);
        let [node, edge, walk] = parts().map(|part| part.into_value().to_string());
        assert!(edge.contains(&node), "{edge} begins at {node}");
        assert!(walk.contains("1 edge"), "{walk}");
    }

    #[test]
    fn parts_of_the_graph_have_an_order_and_a_hash() {
        let hash = |part: &Element| {
            let mut hasher = DefaultHasher::new();
            part.hash_join_key(&mut hasher);
            hasher.finish()
        };
        let [node, edge, walk] = parts();
        assert_eq!(node.cmp_ext(&edge), Some(Ordering::Less));
        assert_eq!(walk.cmp_ext(&walk), Some(Ordering::Equal));
        assert_eq!(hash(&node), hash(&parts()[0]));
        assert_ne!(hash(&node), hash(&edge));
        assert_eq!(Element::of(&Value::Null), None);
    }
}
